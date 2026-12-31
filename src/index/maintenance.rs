//! Maintenance is exposed by explicit local commands.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use serde_json::{Value, json};

use super::{collect, is_compact, reader};
use crate::unit;

/// Resolve the original root and engine without accepting a replacement path.
pub fn owner(database: &Path, label: &str) -> Result<(PathBuf, Option<String>)> {
    Ok(reader(database)?.query_row(
        "SELECT root,engine FROM roots WHERE label=?",
        [label],
        |row| Ok((PathBuf::from(row.get::<_, String>(0)?), row.get(1)?)),
    )?)
}

/// Older databases have no snapshots.
pub fn is_frozen(connection: &Connection, label: &str) -> Result<bool> {
    Ok(connection.table_exists(None, "frozen_labels")?
        && connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM frozen_labels WHERE label=?)",
            [label],
            |row| row.get(0),
        )?)
}

/// Check inside the publishing transaction to prevent races with label replacement.
pub(crate) fn require_live(connection: &Connection, label: &str) -> Result<()> {
    ensure!(!is_frozen(connection, label)?, "frozen label");
    Ok(())
}

/// Clone an index and its engine dependency atomically without reading source files.
pub fn freeze(database: &Path, source: &str, destination: &str) -> Result<Value> {
    ensure!(!destination.trim().is_empty(), "empty label");
    let mut connection = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    super::check_storage(&connection)?;
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction
        .execute_batch("CREATE TABLE IF NOT EXISTS frozen_labels(label TEXT PRIMARY KEY)")?;
    let engine: Option<String> =
        transaction.query_row("SELECT engine FROM roots WHERE label=?", [source], |row| {
            row.get(0)
        })?;
    let dependency = engine.as_ref().map(|_| format!("{destination}@engine"));
    if let (Some(original), Some(snapshot)) = (&engine, &dependency) {
        copy_label(&transaction, original, snapshot, None)?;
    }
    copy_label(&transaction, source, destination, dependency.as_deref())?;
    transaction.commit()?;
    Ok(json!({"label":destination,"frozen":true,"engine":dependency}))
}

/// Remap all file identifiers. Never copy pending analysis reservations.
fn copy_label(
    connection: &Connection,
    source: &str,
    destination: &str,
    engine: Option<&str>,
) -> Result<()> {
    let labels = [destination, source];
    ensure!(
        !connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM roots WHERE label=?)",
            [destination],
            |row| row.get::<_, bool>(0)
        )?,
        "duplicate label"
    );
    ensure!(
        connection.execute(
            "INSERT INTO roots(label,root,engine,build,generation)
        SELECT ?1,root,?3,build,generation FROM roots WHERE label=?2",
            rusqlite::params![destination, source, engine]
        )? == 1,
        "unknown label"
    );
    connection.execute("INSERT INTO frozen_labels VALUES(?)", [destination])?;
    connection.execute(
        "INSERT INTO files(label,path,hash,module,recovered)
        SELECT ?1,path,hash,module,recovered FROM files WHERE label=?2",
        labels,
    )?;
    if is_compact(connection)? {
        connection.execute(
            "INSERT INTO facts(label,file_id,name,kind,data)
            SELECT ?1,new.id,f.name,f.kind,f.data FROM facts f
            JOIN files old ON old.id=f.file_id
            JOIN files new ON new.label=?1 AND new.path=old.path WHERE f.label=?2",
            labels,
        )?;
        if connection.table_exists(None, "call_sites")? {
            connection.execute(
                "INSERT INTO call_sites(file_id,target,offset)
                SELECT new.id,site.target,site.offset FROM files old
                JOIN files new ON new.label=?1 AND new.path=old.path
                JOIN call_sites site ON site.file_id=old.id WHERE old.label=?2",
                labels,
            )?;
        }
    } else {
        connection.execute(
            "INSERT INTO facts(label,path,name,kind,data)
            SELECT ?1,path,name,kind,data FROM facts WHERE label=?2",
            labels,
        )?;
    }
    connection.execute(
        "INSERT INTO units(label,path,config,report,generation)
        SELECT ?1,path,config,json_set(report,'$.label',?1),generation FROM units WHERE label=?2",
        labels,
    )?;
    for table in ["syntax_versions", "refresh_times"] {
        if connection.table_exists(None, table)? {
            let field = if table == "syntax_versions" {
                "revision"
            } else {
                "checked"
            };
            connection.execute(
                &format!(
                    "INSERT INTO {table}(label,{field})
                SELECT ?1,{field} FROM {table} WHERE label=?2"
                ),
                labels,
            )?;
        }
    }
    Ok(())
}

/// Count logical SQLite pages, including committed pages still in the WAL.
pub fn list(database: &Path) -> Result<Value> {
    let connection = reader(database)?;
    let bytes: i64 = connection.query_row(
        "SELECT page_count*page_size FROM pragma_page_count,
        pragma_page_size",
        [],
        |row| row.get(0),
    )?;
    let mut statement = connection.prepare(
        "SELECT label,root,engine,generation,
        (SELECT count(*) FROM files WHERE files.label=roots.label),
        (SELECT count(*) FROM units WHERE units.label=roots.label) FROM roots ORDER BY label",
    )?;
    let mut rows = statement.query([])?;
    let mut labels = Vec::new();
    while let Some(row) = rows.next()? {
        labels.push(
            json!({"label":row.get::<_,String>(0)?,"root":row.get::<_,String>(1)?,
            "engine":row.get::<_,Option<String>>(2)?,"generation":row.get::<_,i64>(3)?,
            "files":row.get::<_,i64>(4)?,"units":row.get::<_,i64>(5)?}),
        );
    }
    for item in &mut labels {
        item["frozen"] = json!(is_frozen(
            &connection,
            item["label"].as_str().unwrap_or_default()
        )?);
    }
    if connection.table_exists(None, "refresh_times")? {
        let mut dates = connection.prepare("SELECT checked FROM refresh_times WHERE label=?")?;
        for item in &mut labels {
            let label = item["label"].as_str().unwrap_or_default();
            let mut matches = dates.query([label])?;
            if let Some(record) = matches.next()? {
                item["checked"] = json!(record.get::<_, i64>(0)?);
            }
        }
    }
    Ok(json!({"labels":labels,"database_bytes":bytes,"compact":is_compact(&connection)?}))
}

/// Preserve file ids and engine references while invalidating in-flight work on either name.
pub fn rename(database: &Path, label: &str, replacement: &str) -> Result<()> {
    ensure!(!replacement.trim().is_empty(), "needLabel");
    let mut connection = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    super::check_storage(&connection)?;
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let exists: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM roots WHERE label=?)",
        [replacement],
        |row| row.get(0),
    )?;
    ensure!(!exists, "duplicate");
    ensure!(
        transaction.execute(
            "UPDATE roots SET label=? WHERE label=?",
            [replacement, label]
        )? == 1,
        "unknown label"
    );
    transaction.execute(
        "UPDATE roots SET engine=? WHERE engine=?",
        [replacement, label],
    )?;
    for table in [
        "files",
        "facts",
        "syntax_versions",
        "units",
        "refresh_times",
        "frozen_labels",
    ] {
        if transaction.table_exists(None, table)? {
            transaction.execute(
                &format!("UPDATE {table} SET label=? WHERE label=?"),
                [replacement, label],
            )?;
        }
    }
    if transaction.table_exists(None, "requests")? {
        transaction.execute(
            "UPDATE requests SET serial=serial+1 WHERE label IN (?,?)",
            [label, replacement],
        )?;
    }
    transaction.commit()?;
    Ok(())
}

/// Remove exactly one label without touching any source files or orphaning projects.
pub fn remove(database: &Path, label: &str) -> Result<Value> {
    let mut connection = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    super::check_storage(&connection)?;
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let dependent: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM roots WHERE engine=?)",
        [label],
        |row| row.get(0),
    )?;
    ensure!(!dependent, "engine still referenced");
    ensure!(
        transaction.execute("DELETE FROM roots WHERE label=?", [label])? == 1,
        "unknown label"
    );
    for table in [
        "facts",
        "files",
        "units",
        "syntax_versions",
        "refresh_times",
        "frozen_labels",
    ] {
        if transaction.table_exists(None, table)? {
            transaction.execute(&format!("DELETE FROM {table} WHERE label=?"), [label])?;
        }
    }
    // Retain serials so a late analysis cannot publish after removal and recreation.
    if transaction.table_exists(None, "requests")? {
        transaction.execute("UPDATE requests SET serial=serial+1 WHERE label=?", [label])?;
    }
    transaction.commit()?;
    Ok(json!({"removed":label}))
}

/// Report missing and added sources independently of saved translation units.
pub fn doctor(database: &Path, label: &str) -> Result<Value> {
    let (root, engine) = owner(database, label)?;
    let mut connection = reader(database)?;
    let snapshot = connection.transaction()?;
    let mut changed = Vec::new();
    let mut known = BTreeSet::new();
    let mut statement =
        snapshot.prepare("SELECT path,hash FROM files WHERE label=? ORDER BY path")?;
    let mut rows = statement.query([label])?;
    while let Some(row) = rows.next()? {
        let path: String = row.get(0)?;
        let hash: String = row.get(1)?;
        if !fs::read(&path).is_ok_and(|bytes| blake3::hash(&bytes).to_hex().as_str() == hash) {
            changed.push(path.clone());
        }
        known.insert(path);
    }
    let scan = collect(&root);
    let added: Vec<_> = scan
        .as_ref()
        .map(|paths| paths.difference(&known).collect())
        .unwrap_or_default();
    let mut analyses = Vec::new();
    let mut units =
        snapshot.prepare("SELECT path,config FROM units WHERE label=? ORDER BY path,config")?;
    let mut cached = units.query([label])?;
    while let Some(row) = cached.next()? {
        let path: String = row.get(0)?;
        let config: String = row.get(1)?;
        let report = unit::read(&snapshot, label, &path, &config)?;
        let unresolved = report["calls"].as_array().map(|calls| {
            calls
                .iter()
                .filter(|call| call["resolution"] == "unresolved")
                .count()
        });
        analyses.push(
            json!({"source":path,"configuration":config,"status":report["status"],
            "unresolved":unresolved,"diagnostic":report["diagnostics"][0]}),
        );
    }
    let fresh = scan.is_ok() && changed.is_empty() && added.is_empty();
    Ok(
        json!({"root":root,"engine":engine,"label":label,"sources_fresh":fresh,
        "scan_error":scan.as_ref().err().map(ToString::to_string),"changed_or_missing":changed,
        "added":added,"analyses":analyses,"fallback":!fresh || analyses.is_empty() ||
        analyses.iter().any(|item|item["status"]!="complete" || item["unresolved"]!=0)}),
    )
}

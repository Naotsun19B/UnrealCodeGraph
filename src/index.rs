//! Transactional source snapshots shared by the CLI and the read-only MCP service.

pub mod maintenance;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use walkdir::WalkDir;

use crate::syntax;

/// Tables separate input ownership from per-file facts and on-demand semantic results.
const SCHEMA: &str = "
PRAGMA journal_mode=WAL;
CREATE TABLE IF NOT EXISTS roots(
 label TEXT PRIMARY KEY, root TEXT NOT NULL, engine TEXT, build TEXT, generation INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS syntax_versions(label TEXT PRIMARY KEY, revision INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS files(
 id INTEGER PRIMARY KEY,label TEXT,path TEXT,hash TEXT,module TEXT,recovered INTEGER,UNIQUE(label,path));
CREATE TABLE IF NOT EXISTS facts(label TEXT,file_id INTEGER,name TEXT,kind TEXT,data TEXT);
CREATE TABLE IF NOT EXISTS units(
 label TEXT,path TEXT,config TEXT,report TEXT,generation INTEGER,PRIMARY KEY(label,path,config));";

/// Each trailing character is one index component, so short names use a prefix too.
const SUFFIX_DEPTH: usize = 6;

/// Refresh old snapshots once when annotation handling or evidence extraction changes.
const SYNTAX_REVISION: i64 = 15;

/// Keep older path-based databases usable without an automatic multi-gigabyte migration.
pub(crate) fn is_compact(connection: &Connection) -> Result<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('facts') WHERE name='file_id')",
        [],
        |row| row.get(0),
    )?)
}

/// SQLite matches expression indexes by spelling. Keep both expressions in sync.
fn suffix_component(position: usize) -> String {
    format!("substr(name,-{position},1)")
}

/// Build after bulk insertion. Existing snapshots remain readable before their first refresh.
fn index_suffixes(connection: &Connection) -> Result<()> {
    let columns = (1..=SUFFIX_DEPTH)
        .map(suffix_component)
        .collect::<Vec<_>>()
        .join(",");
    connection.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS suffixes ON facts(label,{columns});
         DROP INDEX IF EXISTS names;"
    ))?;
    Ok(())
}

/// Return a path with stable Windows spelling for SQLite keys and compiler options.
pub fn canonical(path: &Path) -> Result<String> {
    let path = fs::canonicalize(path)?;
    let path = path.to_str().context("non UTF-8 path")?;
    Ok(path
        .strip_prefix(r"\\?\")
        .unwrap_or(path)
        .replace('\\', "/"))
}

/// Resolve UE engine and project descriptors without executing project files.
fn root_path(input: &Path) -> Result<PathBuf> {
    let root = if input.is_file()
        && input
            .extension()
            .is_some_and(|extension| extension == "uproject" || extension == "uplugin")
    {
        input.parent().context("descriptor without parent")?
    } else {
        input
    };
    let root = if root.join("Engine/Build/Build.version").exists() {
        root.join("Engine")
    } else {
        root.to_owned()
    };
    Ok(PathBuf::from(canonical(&root)?))
}

/// Find a UE module by its rules file or its public/private source layout.
fn module_name(path: &Path) -> String {
    for ancestor in path.ancestors().skip(1) {
        if let Some(name) = ancestor.file_name().and_then(|name| name.to_str())
            && (ancestor.join(format!("{name}.Build.cs")).is_file()
                || ["Public", "Private", "Classes"]
                    .iter()
                    .any(|section| ancestor.join(section).is_dir()))
        {
            return name.to_owned();
        }
    }
    String::new()
}

/// Keep generated build products and VCS metadata out of the syntax scan.
fn collect(root: &Path) -> Result<BTreeSet<String>> {
    let mut paths = BTreeSet::new();
    let walker = WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            entry.depth() == 0
                || !matches!(
                    entry.file_name().to_str(),
                    Some(
                        "Intermediate"
                            | "Binaries"
                            | "Saved"
                            | "DerivedDataCache"
                            | "Content"
                            | ".git"
                            | ".vs"
                            | "ThirdParty"
                    )
                )
        });
    for entry in walker {
        let entry = entry?;
        if entry.file_type().is_file() {
            let path = entry.path();
            if matches!(
                path.extension().and_then(|extension| extension.to_str()),
                Some("h" | "cpp" | "hpp" | "inl" | "cc" | "cxx")
            ) || path.to_string_lossy().ends_with(".Build.cs")
            {
                paths.insert(canonical(path)?);
            }
        }
    }
    ensure!(!paths.is_empty(), "no indexable source files");
    Ok(paths)
}

/// SQLite application marker for UnrealCodeGraph caches.
const APPLICATION_ID: i64 = 0x55434731;

/// Storage contract, separate from the syntax extraction revision.
const STORAGE_VERSION: i64 = 1;

/// Reject foreign files before creating tables or changing journal mode.
pub(crate) fn check_storage(connection: &Connection) -> Result<()> {
    let marker: i64 = connection.query_row("PRAGMA application_id", [], |row| row.get(0))?;
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if marker == APPLICATION_ID && version == STORAGE_VERSION {
        return Ok(());
    }

    ensure!(
        marker == 0 && version == 0,
        "unsupported database identity or version"
    );
    let is_compatible: bool = connection.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name NOT LIKE 'sqlite_%')
         OR ((SELECT count(*) FROM pragma_table_info('files')
              WHERE name IN ('label','path','hash','module','recovered'))=5
         AND (SELECT count(*) FROM pragma_table_info('facts')
              WHERE name IN ('label','name','kind','data'))=4
         AND EXISTS(SELECT 1 FROM pragma_table_info('facts') WHERE name IN ('file_id','path')))",
        [],
        |row| row.get(0),
    )?;
    ensure!(is_compatible, "unrecognized legacy database");
    Ok(())
}

/// Open only existing snapshots when servicing queries.
pub fn reader(database: &Path) -> Result<Connection> {
    let connection = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    check_storage(&connection)?;
    Ok(connection)
}

/// Atomically replace changed files. Labels cannot be rebound to unrelated source trees.
pub fn refresh(database: &Path, label: &str, input: &Path, engine: Option<&str>) -> Result<Value> {
    refresh_with(database, label, input, engine, false, |_, _, _| Ok(()))
}

/// Any progress callback error rolls back the entire in-flight snapshot.
pub fn refresh_with(
    database: &Path,
    label: &str,
    input: &Path,
    engine: Option<&str>,
    force: bool,
    mut report: impl FnMut(&str, usize, usize) -> Result<()>,
) -> Result<Value> {
    report("collect", 0, 0)?;
    ensure!(
        !label.is_empty() && engine != Some(label),
        "invalid index identity"
    );
    let root = root_path(input)?;
    let root_name = root.to_str().context("invalid root")?;
    let mut connection = Connection::open(database)?;
    check_storage(&connection)?;
    connection.execute_batch(SCHEMA)?;
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    maintenance::require_live(&transaction, label)?;
    transaction.pragma_update(None, "application_id", APPLICATION_ID)?;
    transaction.pragma_update(None, "user_version", STORAGE_VERSION)?;
    let compact = is_compact(&transaction)?;
    let delete = if compact {
        transaction.execute_batch("CREATE INDEX IF NOT EXISTS sources ON facts(label,file_id)")?;
        "DELETE FROM facts WHERE label=?1 AND file_id=(SELECT id FROM files WHERE label=?1 AND path=?2)"
    } else {
        "DELETE FROM facts WHERE label=? AND path=?"
    };
    let paths = collect(&root)?;
    let version = root
        .ancestors()
        .map(|directory| directory.join("Build/Build.version"))
        .find(|candidate| candidate.is_file());
    let build = version
        .map(fs::read_to_string)
        .transpose()?
        .unwrap_or_default();
    if !build.is_empty() {
        serde_json::from_str::<Value>(&build)?;
    }
    if let Some(engine_label) = engine {
        ensure!(
            transaction
                .query_row(
                    "SELECT engine IS NULL FROM roots WHERE label=?",
                    [engine_label],
                    |row| row.get::<_, bool>(0)
                )
                .optional()?
                .unwrap_or(false),
            "unknown engine label"
        );
    }

    transaction.execute(
        "INSERT OR IGNORE INTO roots VALUES(?,?,?,'',0)",
        params![label, root_name, engine],
    )?;
    let (owner, previous, old_engine, generation): (String, String, Option<String>, i64) =
        transaction.query_row(
            "SELECT root,build,engine,generation FROM roots WHERE label=?",
            [label],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
    ensure!(
        owner == root_name && old_engine.as_deref() == engine,
        "index belongs to a different input or engine"
    );
    let previous_revision = transaction
        .query_row(
            "SELECT revision FROM syntax_versions WHERE label=?",
            [label],
            |row| row.get::<_, i64>(0),
        )
        .optional()?;
    let mut stored = transaction
        .prepare("SELECT path,hash FROM files WHERE label=?")?
        .query_map([label], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
    let mut parser = syntax::parser()?;
    let mut changed = 0;
    let mut hashes = BTreeMap::new();
    for (position, path) in paths.iter().enumerate() {
        report("index", position, paths.len())?;
        let bytes = fs::read(path)?;
        let hash = blake3::hash(&bytes).to_hex().to_string();
        hashes.insert(path, hash.clone());
        let is_unchanged = stored.remove(path).as_ref() == Some(&hash);
        if !force && is_unchanged && previous_revision == Some(SYNTAX_REVISION) {
            continue;
        }
        let source =
            std::str::from_utf8(&bytes).with_context(|| format!("invalid UTF-8: {path}"))?;
        let (facts, recovered) = if path.ends_with(".Build.cs") {
            (syntax::dependencies(source), false)
        } else {
            syntax::extract(&mut parser, source)?
        };
        transaction.execute(delete, [label, path])?;
        transaction.execute(
            "INSERT OR REPLACE INTO files(label,path,hash,module,recovered) VALUES(?,?,?,?,?)",
            params![label, path, hash, module_name(Path::new(path)), recovered],
        )?;
        let file_id = transaction.last_insert_rowid();
        let key: &dyn rusqlite::ToSql = if compact { &file_id } else { path };
        let mut insert = transaction.prepare_cached("INSERT INTO facts VALUES(?,?,?,?,?)")?;
        for mut fact in facts {
            let name = fact["name"].take();
            let kind = fact["kind"].take();
            let data = fact.as_object_mut().context("invalid fact")?;
            data.remove("name");
            data.remove("kind");
            insert.execute(params![
                label,
                key,
                name.as_str(),
                kind.as_str(),
                fact.to_string()
            ])?;
        }
        changed += 1;
    }
    for path in stored.keys() {
        transaction.execute(delete, [label, path])?;
        transaction.execute("DELETE FROM files WHERE label=? AND path=?", [label, path])?;
    }

    let updated = changed > 0 || !stored.is_empty() || previous != build;
    let next = generation + i64::from(updated);
    if updated {
        ensure!(collect(&root)? == paths, "input set changed while indexing");
        for (position, (path, hash)) in hashes.into_iter().enumerate() {
            report("verify", position, paths.len())?;
            ensure!(
                blake3::hash(&fs::read(path)?).to_hex().as_str() == hash,
                "input changed: {path}"
            );
        }
        transaction.execute(
            "UPDATE roots SET build=?,generation=? WHERE label=?",
            params![build, next, label],
        )?;
        // Invalidate dependents conservatively, including shared engine consumers.
        transaction.execute(
            "DELETE FROM units WHERE label=? OR label IN (SELECT label FROM roots WHERE engine=?)",
            [label, label],
        )?;
    }
    let recovered: i64 = transaction.query_row(
        "SELECT count(*) FROM files WHERE label=? AND recovered=1",
        [label],
        |row| row.get(0),
    )?;
    if previous_revision != Some(SYNTAX_REVISION) {
        transaction.execute(
            "INSERT OR REPLACE INTO syntax_versions VALUES(?,?)",
            params![label, SYNTAX_REVISION],
        )?;
    }
    transaction.execute_batch(
        "CREATE TABLE IF NOT EXISTS refresh_times(label TEXT PRIMARY KEY, checked INTEGER NOT NULL)"
    )?;
    transaction.execute(
        "INSERT OR REPLACE INTO refresh_times VALUES(?,unixepoch())",
        [label],
    )?;
    report("suffixes", paths.len(), paths.len())?;
    index_suffixes(&transaction)?;
    report("commit", paths.len(), paths.len())?;
    transaction.commit()?;
    Ok(
        json!({"label":label,"files":paths.len(),"changed":changed,"deleted":stored.len(),
        "generation":next,"files_with_recovery":recovered}),
    )
}

/// Return evidence for exact names or qualified suffixes. Absence never proves removal.
pub fn lookup(connection: &Connection, label: &str, name: &str) -> Result<Value> {
    lookup_scope(connection, label, name, Scope::All)
}

/// Limit focused results before loading files and computing freshness.
const MATCH_LIMIT: usize = 8;

/// Only the detailed query returns unrestricted mixed evidence.
#[derive(Clone, Copy, PartialEq)]
pub enum Scope {
    /// Reverse relationships and reflected declarations.
    Related,

    /// Complete legacy query.
    All,

    /// Declaration evidence without uses.
    Declarations,

    /// Syntactic call sites, with no claim of type resolution.
    Calls,

    /// Bounded graph sample without a global path sort over common member names.
    GraphCalls,

    /// Preserve the requested qualifier when sampling calls for MCP inspect.
    InspectCalls,

    /// Bound interactive declaration searches before fetching unrelated source files.
    GraphDeclarations,
}

/// Read one scope within the caller's consistent snapshot.
pub fn lookup_scope(
    connection: &Connection,
    label: &str,
    name: &str,
    scope: Scope,
) -> Result<Value> {
    lookup_bounded(connection, label, name, scope, MATCH_LIMIT)
}

/// Allow comparison to cover more neighbors than the interactive preview.
pub(crate) fn lookup_bounded(
    connection: &Connection,
    label: &str,
    name: &str,
    scope: Scope,
    limit: usize,
) -> Result<Value> {
    let metadata = connection
        .query_row(
            "SELECT generation,build,engine FROM roots WHERE label=?",
            [label],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((generation, build, engine)) = metadata else {
        return Ok(
            json!({"label":label,"status":"unverified","reason":"missing index","matches":[]}),
        );
    };
    let (owner, method) = if scope == Scope::InspectCalls {
        name.rsplit_once("::")
            .filter(|(_, method)| !method.is_empty())
            .unwrap_or(("", name))
    } else {
        ("", name)
    };
    let compact = is_compact(connection)?;
    let has_sites = !owner.is_empty()
        && compact
        && connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='call_sites')",
            [],
            |row| row.get::<_, bool>(0),
        )?;
    let mut statement =
        connection.prepare(&lookup_sql(method, scope, compact, has_sites, limit))?;
    let mut rows = if scope == Scope::InspectCalls {
        let class = owner.rsplit("::").next().unwrap_or_default();
        statement.query(params![label, engine, method, name, owner, class])?
    } else {
        statement.query(params![label, engine, name])?
    };
    let mut matches = Vec::new();
    let mut freshness = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let mut fact: Value = serde_json::from_str(&row.get::<_, String>(0)?)?;
        fact["name"] = json!(row.get::<_, String>(6)?);
        fact["kind"] = json!(row.get::<_, String>(7)?);
        let path: String = row.get(1)?;
        let hash: String = row.get(3)?;
        let fresh = freshness.entry(path.clone()).or_insert_with(|| {
            fs::read(&path).is_ok_and(|bytes| blake3::hash(&bytes).to_hex().as_str() == hash)
        });
        fact["path"] = json!(path);
        fact["module"] = json!(row.get::<_, String>(2)?);
        fact["hash"] = json!(hash);
        fact["recovered"] = json!(row.get::<_, bool>(4)?);
        fact["origin"] = json!(row.get::<_, String>(5)?);
        fact["stale"] = json!(!*fresh);
        matches.push(fact);
    }
    let is_truncated = scope != Scope::All && matches.len() > limit;
    if is_truncated && !has_sites {
        matches.truncate(limit);
    }
    // Order the bounded sample locally. Sorting the full join can read thousands of
    // unrelated call-site pages before showing the first declaration of a common name.
    if matches!(scope, Scope::GraphDeclarations | Scope::GraphCalls) {
        matches.sort_by(|left, right| {
            left["origin"]
                .as_str()
                .cmp(&right["origin"].as_str())
                .then_with(|| left["path"].as_str().cmp(&right["path"].as_str()))
                .then_with(|| left["start"].as_u64().cmp(&right["start"].as_u64()))
        });
    }
    crate::unit::evidence::annotate(connection, &mut matches)?;
    if has_sites {
        // The secondary index only suggests candidates. Rank using revalidated evidence.
        matches.sort_by_key(|fact| match fact["clang"]["name"].as_str() {
            Some(target) if target == name && fact["resolution"] == "static" => 0,
            Some(target) if target == name => 1,
            Some(_) if fact["resolution"] == "static" => 3,
            _ => 2,
        });
        matches.truncate(limit);
    }
    let status = if is_truncated {
        "truncated"
    } else if matches.is_empty() {
        "not_found_in_scope"
    } else if matches.iter().any(|fact| fact["stale"] == true) {
        "stale"
    } else if matches.len() > 1 {
        "multiple"
    } else {
        "candidate"
    };
    let build: Value = if build.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&build)?
    };
    Ok(
        json!({"label":label,"generation":generation,"engine":engine,"build":build,
        "status":status,"matches":matches,"compiler":"unverified","link":"unverified"}),
    )
}

/// Filter by an indexed suffix before checking the full spelling and separator boundaries.
fn lookup_sql(name: &str, scope: Scope, compact: bool, has_sites: bool, maximum: usize) -> String {
    let join = if compact {
        "ON facts.file_id=files.id AND facts.label=files.label"
    } else {
        "USING(label,path)"
    };
    let mut filters = String::new();
    for position in 1..=name.chars().take(SUFFIX_DEPTH).count() {
        let component = suffix_component(position);
        filters.push_str(&format!(" AND {component}=substr(?3,-{position},1)"));
    }
    let limit = match scope {
        Scope::All => {
            filters.push_str(" AND facts.kind NOT IN ('derived','registration','event')");
            String::new()
        }
        Scope::Related => {
            filters.push_str(" AND facts.kind IN ('derived','registration','event','type','field','function','dependency')");
            format!(" LIMIT {}", maximum + 1)
        }
        Scope::Declarations
        | Scope::Calls
        | Scope::GraphCalls
        | Scope::GraphDeclarations
        | Scope::InspectCalls => {
            filters.push_str(
                if matches!(
                    scope,
                    Scope::Calls | Scope::GraphCalls | Scope::InspectCalls
                ) {
                    " AND facts.kind='call'"
                } else {
                    " AND facts.kind IN ('type','field','function','macro_member','macro_type')"
                },
            );
            format!(" LIMIT {}", maximum + 1)
        }
    };
    let order = if matches!(scope, Scope::GraphCalls | Scope::GraphDeclarations) {
        ""
    } else {
        "ORDER BY files.label,files.path,facts.rowid"
    };
    let predicate = format!(
        "WHERE (facts.label=?1 OR facts.label=?2) {filters}
         AND (facts.name=?3 OR substr(facts.name,-length(?3)-2)='::'||?3
           OR (facts.kind='call' AND (substr(facts.name,-length(?3)-1)='.'||?3
             OR substr(facts.name,-length(?3)-2)='->'||?3)))"
    );
    let fields = "facts.data,files.path,files.module,files.hash,files.recovered,files.label,
                  facts.name,facts.kind";
    if scope == Scope::InspectCalls {
        // Preserve the ordinary sample even if a header changed after indexing.
        let extra = if has_sites {
            format!(
                "UNION ALL SELECT * FROM (
                SELECT facts.rowid AS id, 4 AS priority, 0 AS occurrence
                FROM facts {predicate}
                AND EXISTS(SELECT 1 FROM call_sites s
                    WHERE s.file_id=facts.file_id AND s.target=?4
                    AND s.offset>=json_extract(facts.data,'$.start')
                    AND s.offset<json_extract(facts.data,'$.start')
                        +length(CAST(facts.name AS BLOB)))
                AND facts.rowid NOT IN (SELECT id FROM sample)
                ORDER BY facts.rowid{limit})"
            )
        } else {
            String::new()
        };
        // Rank before limiting. Keep only identifiers in the sort and defer the file join.
        // Round-robin spellings within each tier so repeated receivers cannot fill the sample.
        return format!(
            "WITH candidates AS (
                SELECT rowid AS id, name, CASE
                    WHEN ?5='' THEN 3
                    WHEN name=?4 OR name='::'||?4 THEN 0
                    WHEN name=?6||'::'||?3 THEN 1
                    WHEN json_extract(data,'$.receiver_type') IN (?5,?6) THEN 2
                    ELSE 3 END AS priority
                FROM facts {predicate}
             ), sample AS (
                SELECT id, priority,
                    row_number() OVER (PARTITION BY priority,name ORDER BY id) AS occurrence
                FROM candidates ORDER BY priority,occurrence,id{limit}
             )
             SELECT {fields} FROM (SELECT * FROM sample {extra}) sample
             JOIN facts ON facts.rowid=sample.id
             JOIN files {join} ORDER BY sample.priority,sample.occurrence,sample.id"
        );
    }
    format!("SELECT {fields} FROM facts JOIN files {join} {predicate} {order}{limit}")
}

/// Report source-level differences without treating an absent match as a removal.
fn differences(first: &Value, second: &Value) -> Value {
    let fields = [
        "return",
        "parameters",
        "qualifiers",
        "attributes",
        "module",
        "access",
        "conditions",
        "definition",
        "api_macro",
        "owner_api_macro",
        "template",
    ];
    json!(
        fields
            .into_iter()
            .filter(|field| first[*field] != second[*field])
            .collect::<Vec<_>>()
    )
}

/// Keep exact overload matches even if another overload cannot be paired.
fn overloads(before: &Value, after: &Value) -> Vec<Value> {
    let mut pairs = Vec::new();
    let (Some(left), Some(right)) = (before["matches"].as_array(), after["matches"].as_array())
    else {
        return pairs;
    };
    for (index, method) in left.iter().enumerate() {
        if method["kind"] != "function" || method["stale"] != false {
            continue;
        }
        let same = |other: &Value| {
            [
                "kind",
                "name",
                "module",
                "parameters",
                "qualifiers",
                "template",
                "conditions",
            ]
            .iter()
            .all(|field| other[*field] == method[*field])
        };
        if left.iter().filter(|other| same(other)).count() != 1 {
            continue;
        }
        let mut candidates = right.iter().enumerate().filter(|(_, other)| same(other));
        if let Some((target, other)) = candidates.next()
            && candidates.next().is_none()
            && other["stale"] == false
        {
            pairs.push(json!({"before_index":index,"after_index":target,
                "changes":differences(method,other)}));
        }
    }
    pairs
}

/// Compare source spellings only when both sides have one unambiguous, fresh match.
pub fn compare(connection: &Connection, left: &str, right: &str, name: &str) -> Result<Value> {
    let before = lookup(connection, left, name)?;
    let after = lookup(connection, right, name)?;
    let mut comparison = compare_evidence(before, after);
    comparison["graph_diff"] = crate::difference::compare(connection, left, right, name)?;
    Ok(comparison)
}

/// Share pairing and ambiguity rules with focused version comparisons.
pub fn compare_evidence(before: Value, after: Value) -> Value {
    let first = &before["matches"][0];
    let second = &after["matches"][0];
    let comparable = before["status"] == "candidate"
        && after["status"] == "candidate"
        && first["name"] == second["name"]
        && first["kind"] == "function"
        && second["kind"] == "function";
    let changes = if comparable {
        differences(first, second)
    } else {
        Value::Null
    };
    let pairs = overloads(&before, &after);
    json!({"before":before,"after":after,"changes":changes,"pairs":pairs,"basis":"syntax"})
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Never upgrade a future or unrelated SQLite database in place.
    #[test]
    fn rejects_foreign_tables_and_newer_storage() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let database = directory.path().join("foreign.db");
        let source = directory.path().join("demo.cpp");
        fs::write(&source, "void test();")?;
        let connection = Connection::open(&database)?;
        connection.execute_batch("CREATE TABLE unrelated(id INTEGER)")?;
        assert!(refresh(&database, "demo", &source, None).is_err());
        assert_eq!(
            connection.query_row("SELECT count(*) FROM sqlite_master", [], |row| row
                .get::<_, i64>(0))?,
            1
        );
        connection.pragma_update(None, "application_id", APPLICATION_ID)?;
        connection.pragma_update(None, "user_version", STORAGE_VERSION + 1)?;
        assert!(reader(&database).is_err());
        assert!(refresh(&database, "demo", &source, None).is_err());
        Ok(())
    }

    /// Cancellation after insertion must not leak new facts on either schema.
    #[test]
    fn cancellation_preserves_both_database_layouts() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("Example.cpp");
        for legacy in [false, true] {
            let database = directory.path().join(format!("{legacy}.db"));
            if legacy {
                Connection::open(&database)?.execute_batch(
                    "CREATE TABLE files(label TEXT,path TEXT,hash TEXT,module TEXT,
                     recovered INTEGER,PRIMARY KEY(label,path));
                     CREATE TABLE facts(label TEXT,path TEXT,name TEXT,kind TEXT,data TEXT);",
                )?;
            }
            fs::write(&source, "void Old();")?;
            refresh(&database, "test", &source, None)?;
            fs::write(&source, "void New();")?;
            let outcome = refresh_with(&database, "test", &source, None, false, |phase, _, _| {
                ensure!(phase != "commit", "cancelled");
                Ok(())
            });
            assert!(outcome.is_err());
            let connection = reader(&database)?;
            assert_eq!(lookup(&connection, "test", "Old")?["status"], "stale");
            refresh(&database, "test", &source, None)?;
            assert_eq!(lookup(&connection, "test", "New")?["status"], "candidate");
            assert_eq!(
                lookup(&connection, "test", "Old")?["status"],
                "not_found_in_scope"
            );
        }
        Ok(())
    }

    /// Legacy snapshots have no revision entry even when their source hashes still match.
    #[test]
    fn upgrades_unchanged_sources_once_per_label() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let database = directory.path().join("test.db");
        let path = directory.path().join("sample.h");
        fs::write(
            &path,
            "struct Entry { GENERATED_USTRUCT_BODY() int value; };",
        )?;
        refresh(&database, "sample", &path, None)?;
        Connection::open(&database)?.execute("DROP TABLE syntax_versions", [])?;
        let result = refresh(&database, "sample", &path, None)?;
        assert_eq!(result["changed"], 1);
        assert_eq!(result["generation"], 2);
        assert_eq!(refresh(&database, "sample", &path, None)?["changed"], 0);
        Ok(())
    }

    /// Check the planner and reject suffix collisions without a valid separator.
    #[test]
    fn suffix_index_preserves_short_unicode_and_member_boundaries() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("test.cpp");
        let database = directory.path().join("test.db");
        fs::write(
            &path,
            "namespace A { void X(); void prefixX(); void 読む(); }
            void run(){ obj.X(); ptr->X(); A::X(); }",
        )?;
        refresh(&database, "test", &path, None)?;
        let connection = reader(&database)?;
        for (name, count) in [("X", 4), ("A::X", 2), ("読む", 1), ("fixX", 0)] {
            let result = lookup(&connection, "test", name)?;
            assert_eq!(result["matches"].as_array().unwrap().len(), count, "{name}");
        }
        let sql = format!(
            "EXPLAIN QUERY PLAN {}",
            lookup_sql("prefixX", Scope::All, true, false, MATCH_LIMIT)
        );
        let mut statement = connection.prepare(&sql)?;
        let plan = statement
            .query_map(params!["test", Option::<String>::None, "prefixX"], |row| {
                row.get::<_, String>(3)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert!(
            plan.iter()
                .any(|step| step.contains("suffixes") && step.contains("<expr>"))
        );
        Ok(())
    }

    #[test]
    fn pairs_reordered_overloads_but_preserves_module_ambiguity() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let database = directory.path().join("test.db");
        for (label, source) in [
            ("old", "void pick(int); void pick(double);"),
            ("new", "void pick(double); int pick(int);"),
        ] {
            let root = directory.path().join(label);
            fs::create_dir_all(root.join("Core/Public"))?;
            fs::write(root.join("Core/Public/Main.h"), source)?;
            refresh(&database, label, &root, None)?;
        }
        let connection = reader(&database)?;
        let result = compare(&connection, "old", "new", "pick")?;
        assert_eq!(result["pairs"][0]["after_index"], 1);
        assert_eq!(result["pairs"][0]["changes"], json!(["return"]));
        assert_eq!(result["pairs"][1]["after_index"], 0);
        let root = directory.path().join("new");
        fs::create_dir_all(root.join("Other/Public"))?;
        fs::write(root.join("Other/Public/Main.h"), "int pick(int);")?;
        refresh(&database, "new", &root, None)?;
        let ambiguous = lookup(&connection, "new", "pick")?;
        assert_eq!(ambiguous["matches"].as_array().unwrap().len(), 3);
        assert_eq!(ambiguous["status"], "multiple");
        Ok(())
    }

    #[test]
    fn updates_atomically_and_reuses_engine_across_projects() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().join("Core/Public");
        fs::create_dir_all(&root)?;
        let path = root.join("Api.h");
        let database = directory.path().join("index.db");
        fs::write(&path, "namespace Test { int read(); }")?;
        assert_eq!(refresh(&database, "engine", &root, None)?["generation"], 1);
        let connection = reader(&database)?;
        for project in ["one", "two"] {
            let folder = directory.path().join(project);
            fs::create_dir(&folder)?;
            fs::write(folder.join("use.cpp"), "void run(){ read(); }")?;
            refresh(&database, project, &folder, Some("engine"))?;
            assert_eq!(
                lookup(&connection, project, "Test::read")?["matches"][0]["origin"],
                "engine"
            );
            assert!(refresh(&database, "engine", &folder, None).is_err());
        }
        assert_eq!(refresh(&database, "engine", &root, None)?["changed"], 0);
        fs::write(&path, "namespace Test { void write(); }")?;
        let extra = root.join("Z.h");
        fs::write(&extra, [255])?;
        assert!(refresh(&database, "engine", &root, None).is_err());
        assert_eq!(
            lookup(&connection, "engine", "Test::read")?["status"],
            "stale"
        );
        fs::write(&extra, "int added();")?;
        assert_eq!(refresh(&database, "engine", &root, None)?["changed"], 2);
        fs::remove_file(extra)?;
        assert_eq!(refresh(&database, "engine", &root, None)?["deleted"], 1);
        assert_eq!(
            lookup(&connection, "one", "Test::write")?["status"],
            "candidate"
        );
        assert_eq!(
            lookup(&connection, "engine", "added")?["status"],
            "not_found_in_scope"
        );
        assert!(compare(&connection, "missing", "engine", "Test::write")?["changes"].is_null());
        Ok(())
    }
}

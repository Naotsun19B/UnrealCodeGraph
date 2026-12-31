//! Join syntax spans to a single current translation unit. Never execute stored flags verbatim.
use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::Connection;
use serde_json::{Value, json};

use crate::semantic;

/// Store compact hints in the same transaction as the report. Older path-based
/// databases retain syntax sampling and still validate individual matches.
pub(super) fn index_sites(connection: &Connection, report: &Value) -> Result<()> {
    if !crate::index::is_compact(connection)? {
        return Ok(());
    }
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS call_sites(
            file_id INTEGER, target TEXT, offset INTEGER,
            PRIMARY KEY(file_id,target,offset)) WITHOUT ROWID;
         CREATE TRIGGER IF NOT EXISTS clear_call_sites AFTER DELETE ON files
         BEGIN DELETE FROM call_sites WHERE file_id=old.id; END;
         CREATE TRIGGER IF NOT EXISTS invalidate_call_sites AFTER DELETE ON units
         BEGIN DELETE FROM call_sites WHERE file_id=(
            SELECT id FROM files WHERE label=old.label AND path=old.path); END;",
    )?;
    let label = report["label"].as_str().context("missing label")?;
    let path = report["source"].as_str().context("missing source")?;
    let file: i64 = connection.query_row(
        "SELECT id FROM files WHERE label=? AND path=?",
        [label, path],
        |row| row.get(0),
    )?;
    connection.execute("DELETE FROM call_sites WHERE file_id=?", [file])?;
    if report["status"] != "complete"
        || connection.query_row(
            "SELECT COUNT(*) FROM units WHERE label=? AND path=?",
            [label, path],
            |row| row.get::<_, i64>(0),
        )? != 1
    {
        return Ok(());
    }

    let mut insert = connection.prepare("INSERT OR IGNORE INTO call_sites VALUES(?,?,?)")?;
    for call in report["calls"].as_array().into_iter().flatten() {
        let site = &call["location"];
        if !site["spelling"].is_null()
            || !site["path"]
                .as_str()
                .is_some_and(|source| source.replace('\\', "/") == path)
        {
            continue;
        }
        let Some(target) = call["dispatch_target"]
            .as_u64()
            .or_else(|| call["target"].as_u64())
        else {
            continue;
        };
        if let Some(name) = report["declarations"][target as usize]["name"].as_str() {
            insert.execute(rusqlite::params![file, name, site["start"].as_i64()])?;
        }
    }
    Ok(())
}

/// Multiple configurations and stale inputs need explicit fallback.
fn unique(connection: &Connection, label: &str, path: &str) -> Result<Option<Value>> {
    let mut statement =
        connection.prepare("SELECT report FROM units WHERE label=? AND path=? LIMIT 2")?;
    let mut rows = statement.query([label, path])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let encoded: String = row.get(0)?;
    if rows.next()?.is_some() {
        return Ok(None);
    }
    let report: Value = serde_json::from_str(&encoded)?;
    Ok((report["status"] == "complete"
        && report["source"] == path
        && (super::is_current(&report)
            || crate::index::maintenance::is_frozen(connection, label)?))
    .then_some(report))
}

/// Recognize the preprocessor subset emitted by the UBT response translator.
fn flags(report: &Value) -> Option<Vec<String>> {
    let mut arguments = report["arguments"].as_array()?.iter();
    let mut output = Vec::new();
    while let Some(value) = arguments.next() {
        let argument = value.as_str()?;
        if argument.starts_with("-resource-dir=") {
            continue;
        }
        if matches!(argument, "-I" | "-isystem" | "-include" | "-Xclang") {
            let is_forced = argument == "-Xclang";
            if is_forced && (arguments.next()? != "-include" || arguments.next()? != "-Xclang") {
                return None;
            }
            let path = arguments.next()?.as_str()?;
            if !Path::new(path).is_absolute() || path.contains('\0') {
                return None;
            }
            if is_forced {
                output.extend(["-Xclang".into(), "-include".into(), "-Xclang".into()]);
            } else {
                output.push(argument.to_owned())
            }
            output.push(path.to_owned());
        } else if argument.starts_with("-D") && argument.len() > 2
            || argument.starts_with("-std=c++")
            || matches!(
                argument,
                "-fms-extensions"
                    | "-fms-compatibility"
                    | "-Wno-ignored-attributes"
                    | "-Wno-unknown-attributes"
                    | "-Wno-error=invalid-constexpr"
            )
        {
            output.push(argument.to_owned());
        } else {
            return None;
        }
    }
    Some(output)
}

/// Expand the selected excerpt with an identifiable configuration or a visibly standalone preview.
pub fn expand(connection: &Connection, fact: &Value, source: &str, line: u32) -> Result<Value> {
    let path = fact["path"].as_str().context("path")?;
    let report = unique(connection, fact["origin"].as_str().context("origin")?, path)?;
    let report = report.filter(super::is_current);
    let options = report.as_ref().and_then(flags);
    let wrapper = options
        .as_ref()
        .and_then(|_| report.as_ref()?["unity"].as_str());
    let primary = wrapper.map(std::fs::read_to_string).transpose()?;
    let mut result = semantic::expand_with(
        wrapper.unwrap_or(path),
        primary.as_deref().unwrap_or(source),
        line.saturating_sub(12),
        line.saturating_add(12),
        options.as_deref().unwrap_or_default(),
        if wrapper.is_some() { path } else { "" },
    )?;
    if options.is_some()
        && let Some(report) = report
    {
        anyhow::ensure!(super::is_current(&report), "changedFile");
        result["configuration"] = report["configuration"].clone();
    }
    Ok(result)
}

/// Match only a unique, non-macro expression inside the callee spelling.
fn target(report: &Value, fact: &Value) -> Option<Value> {
    let start = fact["start"].as_u64()?;
    let spelling = fact["name"].as_str()?;
    let end = start.checked_add(spelling.len() as u64)?;
    let mut calls = report["calls"].as_array()?.iter().filter(|call| {
        let site = &call["location"];
        site["path"]
            .as_str()
            .is_some_and(|path| path.replace('\\', "/") == fact["path"])
            && site["spelling"].is_null()
            && site["start"]
                .as_u64()
                .is_some_and(|at| (start..end).contains(&at))
    });
    let first = calls.next()?;
    let call = if let Some(second) = calls.next() {
        // A smart pointer introduces a second call on the receiver token. Require
        // both token positions and both declaration names before disambiguating.
        let (receiver, member) = spelling.split_once("->")?;
        if calls.next().is_some()
            || member.is_empty()
            || !member
                .chars()
                .all(|character| character.is_alphanumeric() || character == '_')
        {
            return None;
        }
        let (operator, method) = if first["location"]["start"] == start {
            (first, second)
        } else {
            (second, first)
        };
        let declarations = &report["declarations"];
        if operator["location"]["start"] != start
            || method["location"]["start"] != start + receiver.len() as u64 + 2
            || declarations[operator["target"].as_u64()? as usize]["name"]
                .as_str()?
                .rsplit("::")
                .next()
                != Some("operator->")
            || declarations[method["target"].as_u64()? as usize]["name"]
                .as_str()?
                .rsplit("::")
                .next()
                != Some(member)
        {
            return None;
        }
        method
    } else {
        first
    };
    if call["target"].is_null() {
        return Some(Value::Null);
    }
    let id = call["dispatch_target"]
        .as_u64()
        .or_else(|| call["target"].as_u64())?;
    let symbol = report["declarations"].get(id as usize)?;
    let location = symbol.get("definition").unwrap_or(&symbol["location"]);
    Some(json!({"name":symbol["name"],"type":symbol["canonical"],
        "configuration":report["configuration"],"path":location["path"].as_str()?.replace('\\', "/"),
        "start":location["start"],"line":location["line"],"dynamic":call["may_dispatch"]}))
}

/// Revalidate each referenced unit once per lookup, leaving ambiguous calls as candidates.
pub fn annotate(connection: &Connection, facts: &mut [Value]) -> Result<()> {
    let mut reports = HashMap::new();
    for fact in facts {
        let is_function = fact["kind"] == "function";
        if !is_function && fact["kind"] != "call" {
            continue;
        }
        let is_stale = fact["stale"] == true
            && !crate::index::maintenance::is_frozen(
                connection,
                fact["origin"].as_str().context("origin")?,
            )?;
        if !is_function && (is_stale || fact["local_recovery"] == true) {
            fact["resolution"] = json!("unresolved");
            continue;
        }
        let key = (
            fact["origin"].as_str().context("origin")?.to_owned(),
            fact["path"].as_str().context("path")?.to_owned(),
        );
        if !reports.contains_key(&key) {
            reports.insert(key.clone(), unique(connection, &key.0, &key.1)?);
        }
        if is_function {
            if let Some(report) = &reports[&key] {
                let mut declarations = report["declarations"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|symbol| {
                        symbol["name"] == fact["name"]
                            && symbol["usr"]
                                .as_str()
                                .is_some_and(|usr| !usr.is_empty() && usr.starts_with("c:@"))
                            && symbol["canonical"].is_string()
                            && ["location", "definition"].iter().any(|field| {
                                let site = &symbol[*field];
                                site["path"]
                                    .as_str()
                                    .is_some_and(|path| path.replace('\\', "/") == key.1)
                                    && site["start"].as_u64().is_some_and(|offset| {
                                        offset >= fact["start"].as_u64().unwrap_or_default()
                                            && offset <= fact["end"].as_u64().unwrap_or_default()
                                    })
                            })
                    });
                if let Some(symbol) = declarations.next()
                    && declarations.next().is_none()
                {
                    fact["semantic_key"] = json!(
                        blake3::hash(
                            json!([symbol["usr"], symbol["canonical"]])
                                .to_string()
                                .as_bytes()
                        )
                        .to_string()
                    );
                }
            }
            continue;
        }
        if let Some(symbol) = reports[&key]
            .as_ref()
            .and_then(|report| target(report, fact))
        {
            if symbol.is_null() {
                fact["resolution"] = json!("unresolved");
                continue;
            }
            fact["resolution"] = json!(if symbol["dynamic"] == false {
                "static"
            } else {
                "candidate"
            });
            fact["clang"] = symbol;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nested calls cannot be ignored solely because the final member name matches.
    #[test]
    fn refuses_unrelated_receiver_calls_and_misaligned_members() {
        let fact = json!({"path":"demo.cpp","name":"obj->Run","start":0});
        let mut report = json!({
            "calls":[
                {"target":0,"location":{"path":"demo.cpp","start":0}},
                {"target":1,"location":{"path":"demo.cpp","start":5}}
            ],
            "declarations":[{"name":"Box::Get"},{"name":"Job::Run"}]
        });
        assert!(target(&report, &fact).is_none());
        report["declarations"][0]["name"] = json!("Box::operator->");
        report["calls"][1]["location"]["start"] = json!(4);
        assert!(target(&report, &fact).is_none());
    }

    /// Disallow arbitrary tool options, response files and incomplete forced includes.
    #[test]
    fn limits_cached_flags() {
        for arguments in [
            json!(["-Xclang", "-load"]),
            json!(["-include", "@opts"]),
            json!(["-o", "result"]),
        ] {
            assert!(flags(&json!({"arguments":arguments})).is_none());
        }
        assert_eq!(
            flags(&json!({"arguments":["-DVALUE=9"]})).unwrap(),
            ["-DVALUE=9"]
        );
    }
}

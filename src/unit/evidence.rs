//! Join syntax spans to a single current translation unit. Never execute stored flags verbatim.
use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::Connection;
use serde_json::{Value, json};

use crate::semantic;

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
    Ok(
        (report["status"] == "complete" && report["source"] == path && super::is_current(&report))
            .then_some(report),
    )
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
    let end = start.checked_add(fact["name"].as_str()?.len() as u64)?;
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
    let call = calls.next()?;
    if calls.next().is_some() {
        return None;
    }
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
        if fact["kind"] != "call" {
            continue;
        }
        if fact["stale"] == true || fact["local_recovery"] == true {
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

//! Combine complete Clang snapshots within an explicit project boundary.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use anyhow::{Context, Result, ensure};
use rusqlite::Connection;
use serde_json::{Value, json};

use crate::{graph, unit};

/// Translate a local declaration index without trusting the database.
fn remap(ids: &[usize], value: &Value) -> Result<usize> {
    let index = value.as_u64().context("missing symbol")?;
    ids.get(usize::try_from(index)?)
        .copied()
        .context("invalid local symbol")
}

/// Local linkage never crosses files. Retain type differences even for matching USRs.
fn combine(connection: &Connection, label: &str) -> Result<Value> {
    let mut statement = connection.prepare(
        "SELECT path,config,count(*) OVER(PARTITION BY path)
         FROM units WHERE label=? ORDER BY path,config",
    )?;
    let mut rows = statement.query([label])?;
    let mut symbols = Vec::<Value>::new();
    let mut identities = BTreeMap::new();
    let mut calls = Vec::new();
    let mut transfers = Vec::new();
    let mut skipped = Vec::new();
    let mut sources = Vec::new();
    while let Some(row) = rows.next()? {
        let path: String = row.get(0)?;
        let config: String = row.get(1)?;
        if row.get::<_, usize>(2)? != 1 {
            skipped.push(json!({"source":path,"reason":"multiple configurations","config":config}));
            continue;
        }
        let report = unit::read(connection, label, &path, &config)?;
        if report["status"] != "complete" || !report["transfers"].is_array() {
            skipped.push(json!({"source":path,"status":report["status"],"reason":"reanalyze"}));
            continue;
        }
        let mut ids = Vec::new();
        for declaration in report["declarations"]
            .as_array()
            .context("missing declarations")?
        {
            let scope = if declaration["external"] == true {
                ""
            } else {
                &path
            };
            let identity = json!([scope, declaration["usr"], declaration["canonical"]]);
            let key = if declaration["usr"].is_string() {
                identity.to_string()
            } else {
                json!([path, ids.len()]).to_string()
            };
            let id = *identities.entry(key).or_insert_with(|| {
                let mut symbol = declaration.clone();
                symbol["sites"] = json!([]);
                symbol["definitions"] = json!([]);
                symbols.push(symbol);
                symbols.len() - 1
            });
            ids.push(id);
            for (key, field) in [("sites", "location"), ("definitions", "definition")] {
                if let Some(location) = declaration.get(field) {
                    let entries = symbols[id][key].as_array_mut().context("invalid sites")?;
                    if !entries.contains(location) {
                        entries.push(location.clone());
                    }
                }
            }
        }
        for (key, output) in [("calls", &mut calls), ("transfers", &mut transfers)] {
            for entry in report[key].as_array().context("missing edges")? {
                let mut edge = entry.clone();
                for field in ["caller", "target"] {
                    if !entry[field].is_null() {
                        edge[field] = json!(remap(&ids, &entry[field])?);
                    }
                }
                output.push(edge);
            }
        }
        sources.push(json!({"source":path,"configuration":config}));
    }
    Ok(
        json!({"status":"complete","source":sources,"configuration":"per source",
        "declarations":symbols,"calls":calls,"transfers":transfers,"skipped":skipped}),
    )
}

/// Return static paths with per-source provenance and explicit coverage gaps.
pub fn trace(connection: &Connection, label: &str, from: &str, to: &str) -> Result<Value> {
    let report = combine(connection, label)?;
    let mut result = graph::path(&report, from, to)?;
    result["skipped"] = report["skipped"].clone();
    result["scope"] = json!("analyzed units only, build compatibility unverified");
    result["fallback"] = json!(true);
    Ok(result)
}

/// Inspect direct argument dependencies or walk callers transitively, stopping at cycles.
pub fn explore(connection: &Connection, label: &str, mode: &str, name: &str) -> Result<Value> {
    ensure!(
        matches!(mode, "impact" | "flow" | "symbol" | "overrides"),
        "unknown mode"
    );
    let report = combine(connection, label)?;
    let symbols = report["declarations"]
        .as_array()
        .context("missing symbols")?;
    let seeds: Vec<_> = symbols
        .iter()
        .enumerate()
        .filter_map(|(id, symbol)| {
            (symbol["name"] == name
                || format!("#{id}") == name
                || (mode == "overrides"
                    && symbol["overrides"]
                        .as_array()
                        .is_some_and(|bases| bases.iter().any(|base| base == name))))
            .then_some(id)
        })
        .collect();
    let mut seen = BTreeSet::from_iter(seeds.iter().copied());
    let mut queue = VecDeque::from(seeds.clone());
    let mut edges = Vec::new();
    let mut writes = Vec::new();
    let calls = report["calls"].as_array().context("missing calls")?;
    let unresolved = calls.iter().filter(|edge| edge["target"].is_null()).count();
    let is_unique = seeds.len() == 1;
    if is_unique && matches!(mode, "impact" | "flow") {
        while let Some(current) = queue.pop_front() {
            for edge in calls {
                let is_incoming = edge["target"] == current;
                if !is_incoming && !(mode == "flow" && edge["caller"] == current) {
                    continue;
                }
                edges.push(edge);
                for field in ["caller", "target"] {
                    if let Some(id) = edge[field].as_u64()
                        && seen.insert(id as usize)
                        && mode == "impact"
                    {
                        queue.push_back(id as usize);
                    }
                }
            }
        }
        if mode == "flow" {
            for write in report["transfers"]
                .as_array()
                .context("missing transfers")?
            {
                if write["caller"]
                    .as_u64()
                    .is_some_and(|id| seen.contains(&(id as usize)))
                {
                    writes.push(write);
                }
            }
        }
    }
    let selected: Vec<_> = seen
        .iter()
        .map(|&id| json!({"id":id,"symbol":symbols[id]}))
        .collect();
    let status = if seeds.is_empty() {
        "not_found_in_scope"
    } else if !is_unique && mode != "overrides" {
        "ambiguous"
    } else {
        "static"
    };
    Ok(
        json!({"status":status,"seeds":seeds,"symbols":selected,"edges":edges,
        "transfers":writes,"unresolved":unresolved,"skipped":report["skipped"],
        "scope":"analyzed units only, direct dependencies, zero-based parameters",
        "runtime":"unverified","fallback":true}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index;
    use std::fs;

    /// Cross-file paths must disappear when an input changes.
    #[test]
    fn joins_external_calls_but_isolates_static_helpers() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let root = folder.path();
        let database = root.join("graph.db");
        let first = root.join("First.cpp");
        let second = root.join("Second.cpp");
        fs::write(
            &first,
            "int Middle(int); static int Local(){return 1;}
            int Start(int value){return Middle(value);}",
        )?;
        fs::write(
            &second,
            "static int Local(){return 2;} int End(int value){return value;}
            int Middle(int value){return End(value);}
            void Write(int value,int& output){output=value;}
            struct Base { virtual void Run(){} }; struct Child:Base{void Run() override{}};",
        )?;
        index::refresh(&database, "demo", root, None)?;
        for source in [&first, &second] {
            assert_eq!(
                unit::analyze(&database, "demo", source, &[])?["status"],
                "complete"
            );
        }
        let reader = index::reader(&database)?;
        let path = trace(&reader, "demo", "Start", "End")?;
        assert_eq!(path["steps"].as_array().unwrap().len(), 2);
        let impact = explore(&reader, "demo", "impact", "End")?;
        assert_eq!(impact["edges"].as_array().unwrap().len(), 2);
        assert_eq!(
            explore(&reader, "demo", "symbol", "Local")?["status"],
            "ambiguous"
        );
        let flow = explore(&reader, "demo", "flow", "Middle")?;
        assert_eq!(flow["edges"][0]["arguments"][0]["parameter"], 0);
        assert_eq!(
            flow["symbols"][0]["symbol"]["definitions"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let write = explore(&reader, "demo", "flow", "Write")?;
        assert_eq!(write["transfers"][0]["to"], 1);
        assert_eq!(write["transfers"][0]["from"]["parameter"], 0);
        assert_eq!(
            explore(&reader, "demo", "overrides", "Base::Run")?["seeds"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        fs::write(&second, "")?;
        assert_eq!(
            trace(&reader, "demo", "Start", "End")?["status"],
            "unverified"
        );
        Ok(())
    }
}

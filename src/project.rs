//! Combine complete Clang snapshots within an explicit project boundary.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use anyhow::{Context, Result, ensure};
use rusqlite::Connection;
use serde_json::{Value, json};

use crate::{graph, index, unit};

/// Translate a local declaration index without trusting the database.
fn remap(ids: &[usize], value: &Value) -> Result<usize> {
    let index = value.as_u64().context("missing symbol")?;
    ids.get(usize::try_from(index)?)
        .copied()
        .context("invalid local symbol")
}

/// Local linkage never crosses files. Retain type differences even for matching USRs.
fn combine(connection: &Connection, label: &str, configuration: Option<&str>) -> Result<Value> {
    let mut statement = connection.prepare(
        "SELECT path,config,count(*) OVER(PARTITION BY path)
         FROM units WHERE label=?1 AND (?2 IS NULL OR config=?2) ORDER BY path,config",
    )?;
    let mut rows = statement.query(rusqlite::params![label, configuration])?;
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

/// Resolve known derived declarations by USR without selecting a runtime target.
fn dispatch_candidates(symbols: &[Value], root: usize) -> BTreeSet<usize> {
    let mut found = BTreeSet::new();
    let mut queue = VecDeque::from([root]);
    while let Some(current) = queue.pop_front() {
        let Some(identity) = symbols[current]["usr"].as_str() else {
            continue;
        };
        for (id, symbol) in symbols.iter().enumerate() {
            if symbol["base_usrs"]
                .as_array()
                .is_some_and(|bases| bases.iter().any(|base| base == identity))
                && found.insert(id)
            {
                queue.push_back(id);
            }
        }
    }
    found
}

/// Return static paths with per-source provenance and explicit coverage gaps.
pub fn trace(connection: &Connection, label: &str, from: &str, to: &str) -> Result<Value> {
    trace_configured(connection, label, from, to, None)
}

/// Never substitute a different configuration when a fingerprint was supplied.
pub fn trace_configured(
    connection: &Connection,
    label: &str,
    from: &str,
    to: &str,
    configuration: Option<&str>,
) -> Result<Value> {
    let report = combine(connection, label, configuration)?;
    let mut result = graph::path(&report, from, to)?;
    result["configuration_filter"] = json!(configuration);
    result["skipped"] = report["skipped"].clone();
    result["scope"] = json!("analyzed units only, build compatibility unverified");
    result["fallback"] = json!(true);
    Ok(result)
}

/// Compare adjacent labels only. An unavailable version breaks continuity.
fn history(connection: &Connection, labels: &str, name: &str) -> Result<Value> {
    let mut versions = Vec::<Value>::new();
    let mut changes = Vec::new();
    let mut first_seen = None;
    for label in labels.split(',').map(str::trim) {
        ensure!(
            !label.is_empty() && versions.len() < 32,
            "provide 2 to 32 ordered labels"
        );
        let mut current = index::lookup_scope(connection, label, name, index::Scope::Declarations)?;
        if matches!(current["status"].as_str(), Some("candidate" | "multiple")) {
            first_seen.get_or_insert(label);
            current["deprecated"] =
                json!(
                    current["matches"]
                        .as_array()
                        .is_some_and(|facts| facts.iter().any(|fact| fact["attributes"]
                            .as_array()
                            .is_some_and(|list| list.iter().any(|item| item
                                .as_str()
                                .is_some_and(|text| text.starts_with("UE_DEPRECATED"))))))
                );
        }
        if let Some(previous) = versions.last() {
            let comparison = index::compare_evidence(previous.clone(), current.clone());
            changes.push(json!({"from":previous["label"],"to":label,
                "changes":comparison["changes"],"pairs":comparison["pairs"]}));
        }
        versions.push(current);
    }
    ensure!(
        versions.len() > 1,
        "history needs ordered comma-separated labels"
    );
    Ok(
        json!({"versions":versions,"adjacent":changes,"first_observed":first_seen,
        "absence":"unverified","fallback":true}),
    )
}

/// Return module rules with their source hashes and unresolved expressions.
fn dependencies(connection: &Connection, label: &str, name: &str) -> Result<Value> {
    let mut statement = connection.prepare(
        "SELECT path,hash FROM files WHERE
        (label=?1 OR label=(SELECT engine FROM roots WHERE label=?1))
        AND path LIKE '%.Build.cs' ORDER BY path",
    )?;
    let mut rows = statement.query([label])?;
    let mut modules = Vec::new();
    while let Some(row) = rows.next()? {
        let path: String = row.get(0)?;
        if !path.ends_with(&format!("/{name}.Build.cs")) {
            continue;
        }
        let hash: String = row.get(1)?;
        let source = std::fs::read_to_string(&path);
        if let Ok(text) = source
            && blake3::hash(text.as_bytes()).to_hex().as_str() == hash
        {
            let mut rules = crate::syntax::dependencies(&text);
            for rule in &mut rules {
                rule["editor_guard"] = json!(crate::syntax::applies(&rule["conditions"], true));
                rule["game_guard"] = json!(crate::syntax::applies(&rule["conditions"], false));
            }
            modules.push(json!({"path":path,"hash":hash,"rules":rules}));
        } else {
            modules.push(json!({"path":path,"status":"stale"}));
        }
    }
    Ok(
        json!({"modules":modules,"evaluation":"hypothetical Editor/Game guards only; null is unknown",
        "fallback":true}),
    )
}

/// Follow native naming conventions only for declarations carrying reflection attributes.
fn reflection(connection: &Connection, label: &str, name: &str) -> Result<Value> {
    let declarations = index::lookup_scope(connection, label, name, index::Scope::Declarations)?;
    let mut links = Vec::new();
    for fact in declarations["matches"].as_array().into_iter().flatten() {
        if fact["stale"] == true {
            continue;
        }
        for attribute in fact["attributes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !attribute.starts_with("UFUNCTION") && !attribute.starts_with("UPROPERTY") {
                continue;
            }
            let mut native = Vec::new();
            let qualifiers: Vec<_> = attribute.split(['(', ',', ')']).map(str::trim).collect();
            for (suffix, markers) in [
                (
                    "_Implementation",
                    &["BlueprintNativeEvent", "Server", "Client", "NetMulticast"][..],
                ),
                ("_Validate", &["WithValidation"][..]),
            ] {
                if markers.iter().any(|marker| qualifiers.contains(marker)) {
                    let symbol = format!(
                        "{}{suffix}",
                        fact["name"].as_str().context("missing symbol")?
                    );
                    native.push(index::lookup_scope(
                        connection,
                        label,
                        &symbol,
                        index::Scope::Declarations,
                    )?);
                }
            }
            links.push(
                json!({"name":fact["name"],"line":fact["line"],"attribute":attribute,
                "path":fact["path"],"candidates":native}),
            );
        }
    }
    Ok(
        json!({"declarations":declarations,"links":links,"fallback":true,
        "blueprint_assets":"unverified","generated_code":"unverified"}),
    )
}

/// Propagate a directly returned parameter or reference write through matching call sites.
/// Each summary is scoped to one function and the actual argument at that specific site.
fn dependencies_of_parameter(report: &Value, seed: usize) -> Result<Vec<Value>> {
    let mut incoming = BTreeMap::<u64, Vec<&Value>>::new();
    for edge in report["calls"].as_array().context("missing calls")? {
        if let Some(target) = edge["target"].as_u64()
            && edge.get("may_dispatch").unwrap_or(&edge["virtual"]) == false
            && edge["caller"].is_u64()
        {
            incoming.entry(target).or_default().push(edge);
        }
    }
    let mut consumers = BTreeMap::<(u64, String), Vec<&Value>>::new();
    let mut pending = VecDeque::new();
    for transfer in report["transfers"]
        .as_array()
        .context("missing transfers")?
    {
        let caller = transfer["caller"].as_u64().context("missing owner")?;
        if let Some(input) = transfer["from"]["parameter"].as_u64() {
            pending.push_back((
                caller,
                input,
                transfer["to"].clone(),
                vec![transfer["location"].clone()],
            ));
        } else if let Some(call) = transfer["from"].get("call") {
            consumers
                .entry((caller, call.to_string()))
                .or_default()
                .push(transfer);
        }
    }
    let mut seen = BTreeSet::new();
    let mut dependencies = Vec::new();
    while let Some((callee, input, output, locations)) = pending.pop_front() {
        if !seen.insert((callee, input, output.to_string())) {
            continue;
        }
        if callee == seed as u64 {
            dependencies.push(json!({"parameter":input,"to":output,"evidence":locations}));
        }
        for edge in incoming.get(&callee).into_iter().flatten() {
            let owner = edge["caller"].as_u64().context("missing caller")?;
            let Some(source) = edge["arguments"][input as usize]["parameter"].as_u64() else {
                continue;
            };
            let mut evidence = locations.clone();
            evidence.push(edge["location"].clone());
            if let Some(index) = output.as_u64() {
                let argument = &edge["arguments"][index as usize];
                if argument["reference"] == true {
                    pending.push_back((owner, source, argument["parameter"].clone(), evidence));
                }
            } else if output == "return" {
                let key = (owner, edge["location"].to_string());
                for transfer in consumers.get(&key).into_iter().flatten() {
                    let mut chain = evidence.clone();
                    chain.push(transfer["location"].clone());
                    pending.push_back((owner, source, transfer["to"].clone(), chain));
                }
            }
        }
    }
    Ok(dependencies)
}

/// Inspect direct argument dependencies or walk callers transitively, stopping at cycles.
pub fn explore(connection: &Connection, label: &str, mode: &str, name: &str) -> Result<Value> {
    explore_configured(connection, label, mode, name, None)
}

/// Select an exact semantic configuration. Syntax-only queries have no build context.
pub fn explore_configured(
    connection: &Connection,
    label: &str,
    mode: &str,
    name: &str,
    configuration: Option<&str>,
) -> Result<Value> {
    ensure!(
        configuration.is_none()
            || !matches!(mode, "related" | "history" | "dependencies" | "reflection"),
        "configuration only applies to analyzed units"
    );
    if mode == "reflection" {
        return reflection(connection, label, name);
    }
    if mode == "related" {
        let mut candidates = index::lookup_scope(connection, label, name, index::Scope::Related)?;
        candidates["fallback"] = json!(true);
        return Ok(candidates);
    }
    if mode == "history" {
        return history(connection, label, name);
    }
    if mode == "dependencies" {
        return dependencies(connection, label, name);
    }
    ensure!(
        matches!(mode, "impact" | "flow" | "symbol" | "overrides"),
        "unknown mode"
    );
    let report = combine(connection, label, configuration)?;
    let symbols = report["declarations"]
        .as_array()
        .context("missing symbols")?;
    let seeds: Vec<_> = symbols
        .iter()
        .enumerate()
        .filter_map(|(id, symbol)| {
            (symbol["name"] == name || format!("#{id}") == name).then_some(id)
        })
        .collect();
    let mut seen = BTreeSet::from_iter(seeds.iter().copied());
    let mut dispatch = Vec::new();
    if mode == "overrides" {
        for &seed in &seeds {
            let candidates = dispatch_candidates(symbols, seed);
            seen.extend(&candidates);
            dispatch.push(json!({"base":seed,"possible_overrides":candidates}));
        }
    }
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
    let dependencies = if is_unique && mode == "flow" {
        dependencies_of_parameter(&report, seeds[0])?
    } else {
        Vec::new()
    };
    let selected: Vec<_> = seen
        .iter()
        .map(|&id| json!({"id":id,"symbol":symbols[id]}))
        .collect();
    let status = if seeds.is_empty() {
        "not_found_in_scope"
    } else if !is_unique {
        "ambiguous"
    } else {
        "static"
    };
    Ok(json!({"status":status,"configuration_filter":configuration,
        "seeds":seeds,"symbols":selected,"edges":edges,"dispatch":dispatch,
        "transfers":writes,"dependencies":dependencies,
        "unresolved":unresolved,"skipped":report["skipped"],
        "scope":"analyzed units only, direct dependencies, zero-based parameters",
        "runtime":"unverified","fallback":true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index;
    use std::fs;

    /// A Blueprint event is a candidate connection, not proof that a graph implements it.
    #[test]
    fn reflection_keeps_exports_and_unknown_conditions() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let database = directory.path().join("sample.db");
        fs::write(
            directory.path().join("Entry.h"),
            "class SAMPLE_API Entry {public: UFUNCTION(BlueprintNativeEvent) void Run();
             void Run_Implementation();};",
        )?;
        index::refresh(&database, "sample", directory.path(), None)?;
        let result = reflection(&index::reader(&database)?, "sample", "Entry::Run")?;
        assert_eq!(
            result["links"][0]["candidates"][0]["matches"][0]["name"],
            "Entry::Run_Implementation"
        );
        assert_eq!(
            result["declarations"]["matches"][0]["owner_api_macro"],
            "SAMPLE_API"
        );
        assert_eq!(
            crate::syntax::applies(&json!(["if (Target.bBuildEditor)"]), false),
            Some(false)
        );
        assert_eq!(crate::syntax::applies(&json!(["if (Unknown)"]), true), None);
        Ok(())
    }

    /// Mixed builds remain ambiguous unless the caller chooses one exact configuration.
    #[test]
    fn filters_mutually_exclusive_builds() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let source = folder.path().join("Build.cpp");
        let database = folder.path().join("test.db");
        fs::write(
            &source,
            "void End(){} void Start(){\n#if FEATURE\nEnd();\n#endif\n}",
        )?;
        index::refresh(&database, "sample", &source, None)?;
        let enabled = unit::analyze(&database, "sample", &source, &["-DFEATURE=1".into()])?;
        let disabled = unit::analyze(&database, "sample", &source, &["-DFEATURE=0".into()])?;
        let reader = index::reader(&database)?;
        let path = |config| trace_configured(&reader, "sample", "Start", "End", config);
        assert_eq!(path(None)?["skipped"].as_array().unwrap().len(), 2);
        assert_eq!(
            path(enabled["configuration"].as_str())?["status"],
            "static_path"
        );
        assert_eq!(
            path(disabled["configuration"].as_str())?["status"],
            "not_found_in_scope"
        );
        assert_eq!(path(Some("missing"))?["status"], "unverified");
        let impact = explore_configured(
            &reader,
            "sample",
            "impact",
            "End",
            enabled["configuration"].as_str(),
        )?;
        assert_eq!(impact["edges"].as_array().unwrap().len(), 1);
        Ok(())
    }

    /// Do not extrapolate across a missing engine installation.
    #[test]
    fn retains_history_gaps_and_build_rules() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let root = folder.path();
        let database = root.join("index.db");
        std::fs::write(
            root.join("Sample.Build.cs"),
            r#"PublicDependencyModuleNames.Add("Core");"#,
        )?;
        std::fs::write(
            root.join("Sample.h"),
            "struct Child : Base {}; UE_DEPRECATED(5, \"old\") void Run();",
        )?;
        for label in ["early", "late"] {
            index::refresh(&database, label, root, None)?;
        }
        let reader = index::reader(&database)?;
        let report = explore(&reader, "early,gap,late", "history", "Run")?;
        assert_eq!(report["versions"][1]["status"], "unverified");
        assert_eq!(report["versions"][2]["deprecated"], true);
        assert_eq!(report["adjacent"][1]["changes"], Value::Null);
        assert_eq!(
            explore(&reader, "late", "dependencies", "Sample")?["modules"][0]["rules"][0]["name"],
            "Core"
        );
        assert_eq!(
            explore(&reader, "late", "related", "Base")?["matches"][0]["derived"],
            "Child"
        );
        Ok(())
    }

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
            void Write(int,int&); void Forward(int& result,int value){Write(value,result);}
            void Copy(int result,int value){Write(value,result);}
            int Start(int value){return Middle(value);}",
        )?;
        fs::write(
            &second,
            "static int Local(){return 2;} int End(int value){const int copy=value;return copy;}
            int Mutable(int value){int copy=value;copy++;return copy;}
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
        let forwarded = explore(&reader, "demo", "flow", "Forward")?;
        assert_eq!(forwarded["dependencies"][0]["parameter"], 1);
        assert_eq!(forwarded["dependencies"][0]["to"], 0);
        assert_eq!(
            explore(&reader, "demo", "flow", "Copy")?["dependencies"],
            json!([])
        );
        let chain = explore(&reader, "demo", "flow", "Start")?;
        assert_eq!(
            explore(&reader, "demo", "flow", "Mutable")?["dependencies"],
            json!([])
        );
        assert_eq!(chain["dependencies"][0]["to"], "return");
        assert_eq!(
            chain["dependencies"][0]["evidence"]
                .as_array()
                .unwrap()
                .len(),
            5
        );
        assert_eq!(
            explore(&reader, "demo", "overrides", "Base::Run")?["symbols"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(explore(&reader,"demo","overrides","Base::Run")?["dispatch"][0]
            ["possible_overrides"].as_array().unwrap().len(),1);
        fs::write(&second, "")?;
        assert_eq!(
            trace(&reader, "demo", "Start", "End")?["status"],
            "unverified"
        );
        Ok(())
    }
}

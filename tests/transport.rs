//! Exercise the release entry points without a UE installation.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::Result;
use serde_json::{Value, json};

/// Invoke the same binary that is offered to MCP clients.
fn command(database: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ucg"));
    command.arg("--db").arg(database);
    command
}

/// Require a successful process and exactly one JSON document.
fn run(database: &Path, arguments: &[&str]) -> Result<Value> {
    let output = command(database).args(arguments).output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(serde_json::from_slice(&output.stdout)?)
}

/// Compile the wrapper, collect only the selected member, and invalidate on sibling edits.
#[test]
fn unity_keeps_sibling_context_without_importing_sibling_calls() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let database = root.join("index.db");
    let engine = root.join("Engine");
    fs::create_dir_all(engine.join("Build"))?;
    fs::create_dir_all(engine.join("Source"))?;
    fs::write(engine.join("Build/Build.version"), "{}")?;
    let project = root.join("Project");
    let folder = project.join("Intermediate/Build/Win64/Editor");
    fs::create_dir_all(&folder)?;
    fs::write(project.join("Demo.uproject"), "{}")?;
    let selected = project.join("Selected.cpp");
    let other = project.join("Other.cpp");
    fs::write(&selected, "int Start(){return Helper()+OFFSET;}")?;
    fs::write(
        &other,
        "#define OFFSET 17\nint Leaf(){return 1;} int Helper(){return Leaf();}",
    )?;
    for config in ["Debug", "Development"] {
        let build = folder.join(config);
        fs::create_dir_all(&build)?;
        let wrapper = build.join("Module.Demo.cpp");
        // A leftover individual response cannot reproduce the sibling macro.
        fs::write(
            build.join("Selected.cpp.obj.rsp"),
            format!("\"{}\"", selected.display()),
        )?;
        let files = [&other, &selected].map(|file| file.to_string_lossy().replace('\\', "/"));
        fs::write(
            &wrapper,
            format!("#include \"{}\"\n#include \"{}\"\n", files[0], files[1]),
        )?;
        fs::write(
            build.join("Module.Demo.cpp.obj.rsp"),
            format!("\"{}\"", wrapper.display()),
        )?;
    }
    let path = selected.to_str().unwrap();
    run(&database, &["index", "sample", path])?;
    let args = [
        "analyze",
        "sample",
        path,
        "--auto",
        "--target",
        "Editor",
        "--engine-root",
        root.to_str().unwrap(),
    ];
    assert!(!command(&database).args(args).output()?.status.success());
    let analyze = || {
        run(
            &database,
            &[args.as_slice(), &["--build-config", "Development"]].concat(),
        )
    };
    let result = analyze()?;
    assert_eq!(result["status"], "complete", "{result}");
    assert!(
        result["unity"]
            .as_str()
            .unwrap()
            .ends_with("Module.Demo.cpp")
    );
    assert_eq!(result["calls"].as_array().unwrap().len(), 1);
    assert_eq!(result["calls"][0]["location"]["line"], 1);
    assert!(
        result["calls"][0]["location"]["path"]
            .as_str()
            .unwrap()
            .ends_with("Selected.cpp")
    );
    // The runner's temporary path can differ in case from the stored Windows path.
    let unit = [
        "unit",
        "sample",
        result["source"].as_str().expect("analysis source key"),
        result["configuration"]
            .as_str()
            .expect("analysis fingerprint"),
    ];
    assert_eq!(run(&database, &unit)?["status"], "complete");
    let connection = ucg::index::reader(&database)?;
    let fact = &ucg::index::lookup(&connection, "sample", "Start")?["matches"][0];
    let source = fs::read_to_string(&selected)?;
    let preview = ucg::unit::evidence::expand(&connection, fact, &source, 1)?;
    assert_eq!(preview["configuration"], result["configuration"]);
    assert_eq!(preview["lines"].as_array().unwrap().len(), 1);
    assert_eq!(
        preview["lines"][0]["text"],
        "int Start ( ) { return Helper ( ) + 17 ; }"
    );
    fs::write(&other, "int Helper(){return 1;}")?;
    assert_eq!(run(&database, &unit)?["status"], "stale");
    let preview = ucg::unit::evidence::expand(&connection, fact, &source, 1)?;
    assert!(preview["configuration"].is_null());
    assert!(
        preview["lines"][0]["text"]
            .as_str()
            .unwrap()
            .contains("OFFSET")
    );
    fs::write(
        result["unity"].as_str().unwrap(),
        format!("#if 0\n#include \"{}\"\n#endif\n", path.replace('\\', "/")),
    )?;
    assert_eq!(analyze()?["status"], "failed");
    Ok(())
}

/// Exercise the lifecycle from a descriptor without client configuration side effects.
#[test]
fn updates_projects_and_protects_shared_roots() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let database = root.join("index.db");
    let engine = root.join("Engine");
    fs::create_dir_all(engine.join("Build"))?;
    fs::create_dir_all(engine.join("Source"))?;
    fs::write(
        engine.join("Build/Build.version"),
        r#"{"MajorVersion":5,"MinorVersion":9}"#,
    )?;
    fs::write(engine.join("Source/Test.h"), "struct Common {};")?;
    run(&database, &["index", "shared", engine.to_str().unwrap()])?;
    let project = root.join("Example");
    fs::create_dir(&project)?;
    fs::write(
        project.join("Test.uproject"),
        r#"{"EngineAssociation":"5.9"}"#,
    )?;
    let file = project.join("Test.cpp");
    fs::write(&file, "void Run(){}")?;
    let setup = run(
        &database,
        &[
            "setup",
            "test",
            project.to_str().unwrap(),
            "--engine",
            "shared",
        ],
    )?;
    assert_eq!(setup["changed"], 1);
    assert_eq!(
        run(&database, &["list"])?["labels"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let result = run(&database, &["query", "test", "Common"])?;
    assert_eq!(result["matches"][0]["origin"], "shared");
    assert!(
        !command(&database)
            .args(["remove", "shared", "--confirm"])
            .output()?
            .status
            .success()
    );
    fs::write(&file, "void Updated(){}")?;
    assert_eq!(run(&database, &["doctor", "test"])?["sources_fresh"], false);
    assert!(
        !command(&database)
            .args(["rebuild", "test", "--cancel-file"])
            .arg(&file)
            .output()?
            .status
            .success()
    );
    assert_eq!(run(&database, &["watch", "test", "--once"])?["changed"], 1);
    assert_eq!(
        run(&database, &["rebuild", "test", "--progress"])?["generation"],
        3
    );
    assert_eq!(run(&database, &["doctor", "test"])?["sources_fresh"], true);
    let settings = run(&database, &["mcp-config", "--brief"])?;
    assert_eq!(
        settings["claude"]["mcpServers"]["ucg"]["args"][4],
        "--brief"
    );
    assert!(
        settings["codex"]
            .as_str()
            .unwrap()
            .contains("[mcp_servers.ucg]")
    );
    run(&database, &["remove", "test", "--confirm"])?;
    run(&database, &["remove", "shared", "--confirm"])?;
    assert!(file.exists());
    Ok(())
}

#[test]
fn cached_path_has_call_locations_and_expires_after_edit() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let database = directory.path().join("index.db");
    let file = directory.path().join("input.cpp");
    fs::write(
        &file,
        "void finish(){}\nvoid step(){finish();}\nvoid start(){step();}",
    )?;
    let source = file.to_str().unwrap();
    run(&database, &["index", "project", source])?;
    let report = run(&database, &["analyze", "project", source])?;
    let arguments = [
        "path",
        "project",
        report["source"].as_str().unwrap(),
        report["configuration"].as_str().unwrap(),
        "start",
        "finish",
    ];
    let result = run(&database, &arguments)?;
    assert_eq!(
        result["steps"][0]["call"]["location"]["line"], 3,
        "{result}"
    );
    assert_eq!(result["steps"][1]["call"]["location"]["line"], 2);
    fs::write(&file, "void start(){}")?;
    assert_eq!(run(&database, &arguments)?["status"], "stale");
    Ok(())
}

/// Compare the focused CLI and one-tool MCP mode, including stale and incomplete evidence.
#[test]
fn inspect_batches_declarations_versions_and_call_sites() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let database = directory.path().join("batch.db");
    let path = directory.path().join("test.cpp");
    fs::write(
        &path,
        format!("int get(); void run(){{ {} }}", "get();".repeat(10)),
    )?;
    run(&database, &["index", "current", path.to_str().unwrap()])?;
    let other = directory.path().join("other.h");
    fs::write(&other, "float get();")?;
    run(&database, &["index", "next", other.to_str().unwrap()])?;
    let items = [
        json!({"label":"current","name":"get"}),
        json!({"label":"current","name":"get","calls":true}),
        json!({"label":"current","name":"get","against":"next"}),
        json!({"label":"absent","name":"get"}),
    ];
    let arguments = items.each_ref().map(Value::to_string);
    let mut flags = vec!["inspect"];
    flags.extend(arguments.iter().map(String::as_str));
    let expected = run(&database, &flags)?;
    let results = &expected["results"];
    assert_eq!(results[0]["fallback"], false);
    assert_eq!(results[1]["status"], "truncated");
    assert_eq!(results[1]["matches"][0]["caller"], "run");
    assert_eq!(results[1]["fallback"], true);
    assert_eq!(results[2]["changes"], json!(["return"]));
    assert_eq!(results[3]["status"], "unverified");
    assert_eq!(expected["files"].as_array().unwrap().len(), 2);

    let mut child = command(&database)
        .args(["mcp", "--inspect-only"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    for params in [
        json!({"name":"inspect","arguments":{"items":items}}),
        json!({"name":"inspect","arguments":{"items":[]}}),
        json!({"name":"query","arguments":{"label":"current","name":"get"}}),
        json!({"name":"inspect","arguments":{"items":vec![&items[0];13]}}),
    ] {
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":params});
        writeln!(input, "{request}")?;
    }
    drop(input);
    let output = child.wait_with_output()?;
    assert!(output.status.success());
    let replies = String::from_utf8(output.stdout)?
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<serde_json::Result<Vec<_>>>()?;
    assert_eq!(replies.len(), 4);
    assert!(replies[0]["result"].get("structuredContent").is_none());
    let text = replies[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(serde_json::from_str::<Value>(text)?, expected);
    assert!(
        replies[1..]
            .iter()
            .all(|reply| reply["error"]["code"] == -32602)
    );
    fs::write(&path, "int changed();")?;
    assert_eq!(run(&database, &flags)?["results"][0]["status"], "stale");
    Ok(())
}

/// Type-qualified investigations include all possible receivers without claiming a type match.
#[test]
fn qualified_call_search_retains_untyped_member_candidates() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let database = directory.path().join("calls.db");
    let path = directory.path().join("client.cpp");
    fs::write(
        &path,
        concat!(
            "void book(Store& store){store.Reserve(1);}\n",
            "void preview(Preview& other){other.Reserve(2);}\n",
            "void retry(Store* target){target->Reserve(3);}\n",
        ),
    )?;
    run(&database, &["index", "client", path.to_str().unwrap()])?;
    let item = json!({"label":"client","name":"Ledger::Store::Reserve","calls":true});
    let output = run(&database, &["inspect", &item.to_string()])?;
    let result = &output["results"][0];
    assert_eq!(result["matching"], "spelling_only");
    assert_eq!(result["fallback"], true);
    let matches = result["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 3);
    assert_eq!(matches[1]["caller"], "preview");
    assert_eq!(matches[2]["name"], "target->Reserve");
    Ok(())
}

/// A malformed body must not discredit an independent sibling in the same file.
#[test]
fn isolates_local_recovery_without_suppressing_staleness_or_guards() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let database = directory.path().join("recovery.db");
    let path = directory.path().join("recover.cpp");
    fs::write(
        &path,
        concat!(
            "void broken(){ int value = ; }\n",
            "void valid();\n#ifdef PLATFORM\nvoid guarded();\n#endif\n"
        ),
    )?;
    run(&database, &["index", "sample", path.to_str().unwrap()])?;
    for (name, has_error, needs_source) in [
        ("valid", false, false),
        ("broken", true, true),
        ("guarded", false, true),
    ] {
        let result = run(&database, &["query", "sample", name])?;
        let fact = &result["matches"][0];
        assert_eq!(fact["recovered"], true, "{name}");
        assert_eq!(fact["local_recovery"], has_error, "{name}");
        assert_eq!(result["fallback"], needs_source, "{name}");
    }
    fs::write(&path, "void another();")?;
    assert_eq!(
        run(&database, &["query", "sample", "valid"])?["fallback"],
        true
    );
    Ok(())
}

#[test]
fn cli_and_mcp_agree_on_evidence_and_fallback() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let database = directory.path().join("test db.sqlite");
    let header = directory.path().join("sample header.h");
    let path = header.to_str().unwrap();
    assert_eq!(run(&database, &["query", "old", "get"])?["fallback"], true);
    assert!(!database.exists());
    fs::write(&header, "struct Entry { int get() const; };")?;
    run(&database, &["index", "old", path])?;
    let second = directory.path().join("second.h");
    fs::write(&second, "struct Entry { double get() const; };")?;
    run(&database, &["index", "new", second.to_str().unwrap()])?;
    let query = run(&database, &["query", "old", "Entry::get"])?;
    assert_eq!(query["fallback"], false, "{query}");
    let comparison = run(&database, &["compare", "old", "new", "Entry::get"])?;
    assert_eq!(comparison["changes"], json!(["return"]));
    let missing = run(&database, &["compare", "old", "missing", "Entry::get"])?;
    assert_eq!(missing["fallback"], true);
    let mut child = command(&database)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}})
    )?;
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )?;
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})
    )?;
    for (identifier, name, arguments) in [
        (3, "query", json!({"label":"old","name":"Entry::get"})),
        (
            4,
            "compare",
            json!({"left":"old","right":"new","name":"Entry::get"}),
        ),
        (
            5,
            "compare",
            json!({"left":"old","right":"missing","name":"Entry::get"}),
        ),
        (6, "index", json!({"label":"old","source":path})),
    ] {
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":identifier,"method":"tools/call",
            "params":{"name":name,"arguments":arguments}})
        )?;
    }
    drop(input);
    let output = child.wait_with_output()?;
    assert!(output.status.success());
    let responses: Vec<Value> = String::from_utf8(output.stdout)?
        .lines()
        .map(serde_json::from_str)
        .collect::<serde_json::Result<_>>()?;
    assert_eq!(responses.len(), 6);
    assert_eq!(responses[1]["result"]["tools"].as_array().unwrap().len(), 8);
    for (response, expected) in responses[2..5].iter().zip([query, comparison, missing]) {
        assert_eq!(response["result"]["structuredContent"], expected);
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        let summary: Value = serde_json::from_str(text)?;
        assert!(text.len() < expected.to_string().len());
        assert_eq!(summary["fallback"], expected["fallback"]);
        assert_eq!(summary["basis"], "syntax");
        assert_eq!(summary["changes"], expected["changes"]);
        let lookup = summary.get("before").unwrap_or(&summary);
        let evidence = &lookup["matches"][0];
        assert_eq!(evidence["name"], "Entry::get");
        assert_eq!(evidence["line"], 1);
        assert_eq!(evidence["stale"], false);
        assert_eq!(evidence["recovered"], false);
        assert!(evidence.get("hash").is_none());
    }
    assert_eq!(responses[5]["error"]["code"], -32602);
    fs::write(&header, "struct Entry { int get(int); int get(double); };")?;
    assert_eq!(run(&database, &["query", "old", "get"])?["status"], "stale");
    run(&database, &["index", "old", path])?;
    let multiple = run(&database, &["query", "old", "get"])?;
    assert_eq!(multiple["status"], "multiple");
    assert_eq!(multiple["fallback"], true);
    Ok(())
}

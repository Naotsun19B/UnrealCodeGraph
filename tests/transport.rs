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
    assert_eq!(responses[1]["result"]["tools"].as_array().unwrap().len(), 4);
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

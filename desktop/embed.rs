//! One trusted host process owns a fixed database, label and ordered stream of requests.
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use super::{MAX_BYTES, model, page, session::Session};
use ucg::index::maintenance;

/// Embedded HTML is delivered over a pipe and has no direct network transport.
pub(super) const POLICY: &str = concat!(
    r#"<meta http-equiv="Content-Security-Policy" content="default-src 'none'; "#,
    r#"script-src 'unsafe-inline'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'">"#
);

/// Changes to the boot message or channel contract require explicit host negotiation.
const VERSION: u8 = 1;

/// Map indexed evidence to a portable reference, omitting absolute paths and source text.
fn reference(database: &Path, label: &str, fact: &Value) -> Result<Value> {
    let origin = fact["origin"].as_str().context("origin")?;
    let (root, _) = maintenance::owner(database, origin)?;
    let source = Path::new(fact["path"].as_str().context("path")?);
    let relative = if source == root {
        source
            .file_name()
            .context("filename")?
            .to_str()
            .context("encoding")?
    } else {
        source.strip_prefix(&root)?.to_str().context("encoding")?
    };
    let mut symbol = json!({"version":VERSION,"label":label,"origin":origin,
        "path":relative.replace('\\',"/"),"kind":fact["kind"],"name":fact["name"],
        "line":fact["line"],"column":fact["column"],"hash":fact["hash"],
        "resolution":fact["resolution"]});
    for key in [
        "definition",
        "return",
        "parameters",
        "qualifiers",
        "caller",
        "conditions",
        "recovered",
        "local_recovery",
    ] {
        if let Some(value) = fact.get(key) {
            symbol[key] = value.clone();
        }
    }
    if let Some(target) = fact.get("clang") {
        symbol["configuration"] = target["configuration"].clone();
        symbol["target"] = json!({"name":target["name"],"type":target["type"],
            "dynamic":target["dynamic"]});
    }
    Ok(symbol)
}

/// This allowlist is independent of which controls the browser displays.
fn dispatch(session: &mut Session, database: &Path, label: &str, command: &Value) -> Result<Value> {
    let operation = command["op"].as_str().context("operation")?;
    match operation {
        "init" => {
            let list = maintenance::list(database)?;
            let item = list["labels"]
                .as_array()
                .context("labels")?
                .iter()
                .find(|item| item["label"] == label)
                .context("unknown label")?;
            return Ok(json!({"selected":label,"database":label,"labels":[item],
                "bytes":list["database_bytes"],"recent":[],"editor":"",
                "history":session.panel_history}));
        }
        "clear" => {
            session.panel_history = Some(Vec::new());
            return Ok(json!({}));
        }
        "search" | "neighbors" | "check" | "activity" => {
            ensure!(command["label"] == label, "wrongLabel");
            if operation == "search" {
                ensure!(
                    matches!(
                        command["mode"].as_str(),
                        Some("declarations" | "calls" | "related")
                    ),
                    "unsupportedMode"
                );
            }
        }
        "preview" | "pair" => {}
        "reference" => {
            let fact = session.selected(command)?;
            ensure!(fact["kind"].is_string(), "notSymbol");
            model::preview(fact)?;
            return reference(database, label, fact);
        }
        _ => bail!("unsupportedOperation"),
    }
    let mut reply = session.handle(command)?;
    if operation == "preview" && session.selected(command)?["kind"].is_string() {
        reply["reference"] = reference(database, label, session.selected(command)?)?;
    }
    Ok(reply)
}

/// Flush one JSON object per line. A broken pipe ends the panel without native dialogs.
fn send(output: &mut impl Write, message: &Value) -> Result<()> {
    serde_json::to_writer(&mut *output, message)?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(())
}

/// Close on EOF or oversized frames. Never read paths, process options or URLs from a frame.
pub(super) fn serve(database: PathBuf, label: String) -> Result<()> {
    ensure!(
        database.is_absolute() && !label.trim().is_empty() && label == label.trim(),
        "invalid workspace"
    );
    maintenance::owner(&database, &label)?;
    let mut session = Session::new(database.clone(), PathBuf::new());
    session.panel_history = Some(Vec::new());
    let mut output = std::io::stdout().lock();
    // An environment opt-in keeps older executables usable by data-only hosts.
    let mut ready = json!({"type":"ready","version":VERSION,"label":label});
    if std::env::var("UCG_EMBED_DATA_ONLY").as_deref() == Ok("1") {
        ready["dataOnly"] = json!(true);
    } else {
        ready["html"] = json!(page("", "system", true));
    }
    send(&mut output, &ready)?;
    let mut input = std::io::stdin().lock();
    let mut line = String::new();
    loop {
        line.clear();
        let length = input.by_ref().take(MAX_BYTES + 1).read_line(&mut line)?;
        if length == 0 {
            return Ok(());
        }
        ensure!(
            length <= MAX_BYTES as usize && line.ends_with('\n'),
            "invalid frame"
        );
        let frame: Value = serde_json::from_str(&line)?;
        let request = frame["id"].as_u64().context("request id")?;
        let value = dispatch(&mut session, &database, &label, &frame["command"])
            .unwrap_or_else(|error| json!({"error":format!("{error:#}")}));
        send(
            &mut output,
            &json!({"type":"result","id":request,"data":value}),
        )?;
    }
}

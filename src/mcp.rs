//! Read-only MCP over stdio. No tool can select a database or supply compiler switches.

use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::Path;

use anyhow::Result;
use serde_json::{Map, Value, json};

use super::{Request, execute, inspect};

/// Supported initialization protocol.
const PROTOCOL: &str = "2025-06-18";

/// Syntax responses with separate source evidence.
const SIDES: [&str; 2] = ["before", "after"];

/// Source paths may repeat across overloads and calls.
const PATH: &str = "path";

/// Offer a valid retry without reflecting arbitrary input back into the model.
const INSPECT_HINT: &str = concat!(
    r#"Use {"items":[{"label":"game","name":"Type::Method"}]}. "#,
    "Replace both values. Optionally add against or calls, never both."
);

/// Provide an absolute executable and database so client working directories are irrelevant.
pub(super) fn configuration(database: &Path, brief: bool) -> Result<Value> {
    let command = json!(std::env::current_exe()?);
    let mut args = vec![
        json!("--db"),
        json!(std::path::absolute(database)?),
        json!("mcp"),
    ];
    if brief {
        args.extend([json!("--inspect-only"), json!("--brief")]);
    }
    let settings = json!({"mcpServers":{"ucg":{"command":command,"args":args}}});
    let toml = format!(
        "[mcp_servers.ucg]\ncommand = {command}\nargs = {}\n",
        json!(args)
    );
    Ok(json!({"claude":settings,"antigravity":settings,"codex":toml}))
}

/// Keep the full CLI contract in structuredContent. The text view is for model input.
fn compact_lookup(output: &mut Value) {
    let Some(matches) = output["matches"].as_array_mut() else {
        return;
    };

    let mut paths = Vec::new();
    let mut indexes = HashMap::new();
    let has_multiple = matches.len() > 1;
    for evidence in matches {
        let Some(fields) = evidence.as_object_mut() else {
            continue;
        };
        let is_call = fields.get("kind").is_some_and(|kind| kind == "call");
        fields.retain(|key, value| {
            !matches!(key.as_str(), "hash" | "start" | "end")
                && (is_call || key != "resolution")
                && value != ""
                && value.as_array().is_none_or(|items| !items.is_empty())
        });

        if has_multiple && let Some(path) = fields.remove(PATH) {
            let index = indexes.entry(path.clone()).or_insert_with(|| {
                paths.push(path);
                paths.len() - 1
            });
            fields.insert("path_index".into(), json!(index));
        }
    }

    if let Some(fields) = output.as_object_mut() {
        for key in ["build", "generation", "engine", "compiler", "link"] {
            fields.remove(key);
        }
        if has_multiple {
            fields.insert("paths".into(), json!(paths));
        }
    }
}

/// Preserve warnings and ordering, including references from overload pairs into matches.
fn model_text(query: &Request, output: &Value) -> String {
    if !matches!(query, Request::Query { .. } | Request::Compare { .. }) {
        return output.to_string();
    }

    let mut summary = output.clone();
    summary["basis"] = json!("syntax");
    compact_lookup(&mut summary);
    for side in SIDES {
        if let Some(lookup) = summary.get_mut(side) {
            compact_lookup(lookup);
        }
    }
    summary.to_string()
}

/// Build a strict object schema for a string-only query.
fn tool(name: &str, description: &str, keys: &[&str]) -> Value {
    let mut properties: Map<String, Value> = keys
        .iter()
        .map(|key| (key.to_string(), json!({"type":"string","minLength":1})))
        .collect();
    if matches!(name, "trace" | "explore") {
        properties.insert(
            "configuration".into(),
            json!({"type":"string","minLength":1,
            "description":"Optional exact analysis fingerprint for semantic queries only"}),
        );
    }
    json!({"name":name,"description":description,"annotations":{"readOnlyHint":true},
        "inputSchema":{"type":"object","properties":properties,"required":keys,"additionalProperties":false}})
}

/// Format JSON-RPC errors without closing the session.
fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

/// Handle one request. Notifications never produce output.
fn dispatch(database: &Path, request: &Value, inspect_only: bool, brief: bool) -> Option<Value> {
    let id = &request["id"];
    let Some(method) = request["method"]
        .as_str()
        .filter(|_| request["jsonrpc"] == "2.0")
    else {
        return Some(error(&Value::Null, -32600, "Invalid request"));
    };
    request.get("id")?;
    let result = match method {
        "initialize" => json!({"protocolVersion":PROTOCOL,"capabilities":{"tools":{}},
            "serverInfo":{"name":"UnrealCodeGraph","version":env!("CARGO_PKG_VERSION")}}),
        "ping" => json!({}),
        "tools/list" => {
            let mut tools = vec![json!({
                "name":"inspect",
                "description":concat!("Batch declarations by label,name. Add against for diff. ",
                    "Use source=true for short definitions, plus calls=true only where callers ",
                    "are needed. Call matches are candidates. Verify fallback with included ",
                    "source if sufficient. Files: file_root + files[zero-based index]. ",
                    "Use link=true for citations. Accepts ucg://v1/symbol as name with matching label."),
                "annotations":{"readOnlyHint":true},
                "inputSchema":{"type":"object","required":["items"],"additionalProperties":false,
                    "properties":{"items":{"type":"array","minItems":1,"maxItems":inspect::MAX_ITEMS,
                        "items":{"type":"object","required":["label","name"],
                            "additionalProperties":false,"properties":{
                                "label":{"type":"string","minLength":1},
                                "name":{"type":"string","minLength":1},
                                "against":{"type":"string","minLength":1},
                                "source":{"type":"boolean"},
                                "link":{"type":"boolean"},
                                "calls":{"type":"boolean"}
                            }}}}}
            })];
            if !inspect_only {
                tools.extend([
            tool("explore",concat!("Modes: symbol, impact, flow, overrides, related, reflection, dependencies (module), ",
                "history (ordered comma-separated labels)"),&["label","mode","name"]),
            tool("trace","Trace across analyzed sources",&["label","from","to"]),
            tool("query","Find indexed C++ evidence by label and qualified name",&["label","name"]),
            tool("compare","Compare two labels for one qualified method",&["left","right","name"]),
            tool("graph_diff","Compare callers, callees and inheritance across labels",&["left","right","name"]),
            tool("unit","Read an analyzed source using its configuration fingerprint",&["label","source","configuration"]),
            tool("path","Static reachability between qualified names or #IDs in one translation unit",
                &["label","source","configuration","from","to"])
                ]);
            }
            json!({"tools":tools})
        }
        "tools/call" => {
            let parameters = &request["params"];
            let is_inspect = parameters["name"] == "inspect";
            let Some(mut arguments) = parameters["arguments"].as_object().cloned() else {
                return Some(error(
                    id,
                    -32602,
                    if is_inspect {
                        INSPECT_HINT
                    } else {
                        "Missing arguments"
                    },
                ));
            };
            if arguments.contains_key("tool")
                || (inspect_only && !is_inspect)
                || !is_inspect
                    && arguments
                        .values()
                        .any(|value| value.as_str().is_none_or(str::is_empty))
            {
                return Some(error(id, -32602, "Invalid arguments"));
            }
            arguments.insert("tool".into(), parameters["name"].clone());
            let Ok(query) = serde_json::from_value::<Request>(Value::Object(arguments)) else {
                return Some(error(
                    id,
                    -32602,
                    if is_inspect {
                        INSPECT_HINT
                    } else {
                        "Unknown tool or invalid arguments"
                    },
                ));
            };
            if let Request::Inspect { items } = &query
                && !inspect::is_valid(items)
            {
                return Some(error(id, -32602, INSPECT_HINT));
            }
            match execute(database, &query, brief) {
                Ok(output) if is_inspect => {
                    json!({"content":[{"type":"text","text":output.to_string()}]})
                }
                Ok(output) => {
                    let text = model_text(&query, &output);
                    json!({"content":[{"type":"text","text":text}],"structuredContent":output})
                }
                Err(reason) => {
                    json!({"isError":true,"content":[{"type":"text","text":reason.to_string()}]})
                }
            }
        }
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

/// Flush each response immediately so a client can issue the next request.
pub(super) fn serve(database: &Path, inspect_only: bool, brief: bool) -> Result<()> {
    let mut recorder = ucg::activity::Recorder::new(database);
    let mut output = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let request = serde_json::from_str::<Value>(&line?);
        let started = std::time::Instant::now();
        let response = match &request {
            Ok(request) => dispatch(database, request, inspect_only, brief),
            Err(_) => Some(error(&Value::Null, -32700, "Parse error")),
        };
        if let Some(response) = response {
            writeln!(output, "{response}")?;
            output.flush()?;
            if let Ok(request) = request
                && recorder
                    .observe(database, &request, &response, started.elapsed())
                    .is_err()
            {
                eprintln!("UCG activity unavailable");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Missing and misspelled arguments must fail with the same actionable retry contract.
    #[test]
    fn inspect_errors_offer_valid_arguments_without_echoing_input() {
        for arguments in [
            Value::Null,
            json!({}),
            json!({"items":[{"label":"game","symbol":"wrong"}]}),
            json!({"items":[{"label":"game","name":"Run","against":"other","calls":true}]}),
        ] {
            let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"inspect","arguments":arguments}});
            let reply = dispatch(Path::new("missing.db"), &request, true, true).unwrap();
            assert_eq!(reply["error"]["code"], -32602);
            assert_eq!(reply["error"]["message"], INSPECT_HINT);
        }
    }

    /// Preserve distinct overloads, guards and warnings when paths are shared.
    #[test]
    fn compact_evidence_keeps_each_candidate_and_its_path() {
        let mut result = json!({"status":"multiple","fallback":true,"matches":[
            {"path":"one.h","line":3,"conditions":["#if FEATURE"],"stale":true},
            {"path":"one.h","line":6,"attributes":["UFUNCTION()"],"recovered":true},
            {"path":"two.h","line":3,"origin":"engine"}
        ]});
        compact_lookup(&mut result);
        assert_eq!(result["paths"], json!(["one.h", "two.h"]));
        assert_eq!(result["matches"][0]["path_index"], 0);
        assert_eq!(result["matches"][1]["path_index"], 0);
        assert_eq!(result["matches"][2]["path_index"], 1);
        assert_eq!(result["matches"][0]["conditions"][0], "#if FEATURE");
        assert_eq!(result["matches"][0]["stale"], true);
        assert_eq!(result["matches"][1]["attributes"][0], "UFUNCTION()");
        assert_eq!(result["matches"][1]["recovered"], true);
        assert_eq!(result["matches"][2]["origin"], "engine");
        assert_eq!(result["fallback"], true);
    }
}

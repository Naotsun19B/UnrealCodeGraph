//! Read-only MCP over stdio. No tool can select a database or supply compiler switches.

use std::io::{self, BufRead, Write};
use std::path::Path;

use anyhow::Result;
use serde_json::{Map, Value, json};

use super::{Request, execute};

/// Supported initialization protocol.
const PROTOCOL: &str = "2025-06-18";

/// Build a strict object schema for a string-only query.
fn tool(name: &str, description: &str, keys: &[&str]) -> Value {
    let properties: Map<String, Value> = keys
        .iter()
        .map(|key| (key.to_string(), json!({"type":"string","minLength":1})))
        .collect();
    json!({"name":name,"description":description,"annotations":{"readOnlyHint":true},
        "inputSchema":{"type":"object","properties":properties,"required":keys,"additionalProperties":false}})
}

/// Format JSON-RPC errors without closing the session.
fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

/// Handle one request. Notifications never produce output.
fn dispatch(database: &Path, request: &Value) -> Option<Value> {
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
        "tools/list" => json!({"tools":[
            tool("query","Find indexed C++ evidence by label and qualified name",&["label","name"]),
            tool("compare","Compare two labels for one qualified method",&["left","right","name"]),
            tool("unit","Read an analyzed source using its configuration fingerprint",&["label","source","configuration"]),
            tool("path","Static reachability between qualified names or #IDs in one translation unit",
                &["label","source","configuration","from","to"])
        ]}),
        "tools/call" => {
            let parameters = &request["params"];
            let Some(mut arguments) = parameters["arguments"].as_object().cloned() else {
                return Some(error(id, -32602, "Missing arguments"));
            };
            if arguments.contains_key("tool")
                || arguments
                    .values()
                    .any(|value| value.as_str().is_none_or(str::is_empty))
            {
                return Some(error(id, -32602, "Invalid arguments"));
            }
            arguments.insert("tool".into(), parameters["name"].clone());
            let Ok(query) = serde_json::from_value::<Request>(Value::Object(arguments)) else {
                return Some(error(id, -32602, "Unknown tool or invalid arguments"));
            };
            match execute(database, &query) {
                Ok(output) => {
                    json!({"content":[{"type":"text","text":output.to_string()}],"structuredContent":output})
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
pub(super) fn serve(database: &Path) -> Result<()> {
    let mut output = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let response = match serde_json::from_str(&line?) {
            Ok(request) => dispatch(database, &request),
            Err(_) => Some(error(&Value::Null, -32700, "Parse error")),
        };
        if let Some(response) = response {
            writeln!(output, "{response}")?;
            output.flush()?;
        }
    }
    Ok(())
}

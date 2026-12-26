//! Local command line and newline-delimited MCP transport.

mod discovery;
mod inspect;
mod mcp;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use ucg::{index, unit};

/// Index Unreal C++ sources and inspect evidence offline.
#[derive(Parser)]
#[command(version)]
struct Options {
    /// Local SQLite store. Use a separate file per trust boundary.
    #[arg(long, global = true, default_value = "ucg.db")]
    db: PathBuf,

    /// Operation to perform.
    #[command(subcommand)]
    command: Command,
}

/// Mutating commands are intentionally unavailable over MCP.
#[derive(Subcommand)]
enum Command {
    /// List projects, plugins, matching engines and direct UBT translation units.
    Discover {
        /// Project, plugin, engine, directory or source file.
        #[arg(default_value = ".")]
        input: PathBuf,

        /// Override engine discovery.
        #[arg(long)]
        engine_root: Option<PathBuf>,

        /// UBT target directory, for example UnrealEditor.
        #[arg(long)]
        target: Option<String>,
    },

    /// Refresh a labeled source directory, descriptor or individual file.
    Index {
        /// Persistent name for this exact source root.
        label: String,

        /// Directory, .uproject, .uplugin or source file.
        source: PathBuf,

        /// Existing engine index shared with this project.
        #[arg(long)]
        engine: Option<String>,
    },

    /// Analyze one indexed translation unit with trusted Clang flags after --.
    Analyze {
        /// Index containing the file.
        label: String,

        /// Main translation unit.
        source: PathBuf,

        /// Trusted UBT .cpp.obj.rsp with MSVC switches.
        #[arg(long, requires = "engine_root", conflicts_with = "auto")]
        response: Option<PathBuf>,

        /// Engine installation containing Engine/Source.
        #[arg(long)]
        engine_root: Option<PathBuf>,

        /// Discover a unique trusted response file for this exact source.
        #[arg(long)]
        auto: bool,

        /// Filter automatic discovery by UBT target.
        #[arg(long, requires = "auto")]
        target: Option<String>,

        /// Additional ordered Clang flags.
        #[arg(last = true)]
        arguments: Vec<String>,
    },

    /// Start a read-only stdio MCP server.
    Mcp {
        /// Advertise only the compact batch tool for investigation sessions.
        #[arg(long)]
        inspect_only: bool,

        /// Send compact declaration spellings with hash-checked overload evidence.
        #[arg(long)]
        brief: bool,
    },

    /// Run a read-only query.
    #[command(flatten)]
    Read(Request),
}

/// A shared request shape keeps CLI and MCP results identical.
#[derive(Subcommand, Deserialize, Serialize)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    /// Inspect analyzed symbols, impact, flow or overrides.
    Explore {
        /// Project label.
        label: String,

        /// Investigation mode.
        mode: String,

        /// Qualified symbol.
        name: String,
    },

    /// Find a path across analyzed translation units.
    Trace {
        /// Project label.
        label: String,

        /// Starting function.
        from: String,

        /// Destination function.
        to: String,
    },

    /// Inspect declarations, call sites or version changes. Pass one JSON object per item.
    Inspect {
        /// Each object takes label, name and optionally against or calls.
        #[arg(required = true)]
        items: Vec<inspect::Item>,
    },

    /// Find declarations, calls and dependencies by name.
    Query {
        /// Engine or project label.
        label: String,

        /// C++ name, optionally qualified.
        name: String,
    },

    /// Compare two indexed versions, retaining both sets of evidence.
    Compare {
        /// Earlier index label.
        left: String,

        /// Later index label.
        right: String,

        /// Qualified method name.
        name: String,
    },

    /// Read cached call edges by source and configuration from analyze.
    Unit {
        /// Index label.
        label: String,

        /// Source path returned by analyze.
        source: String,

        /// Configuration fingerprint returned by analyze.
        configuration: String,
    },

    /// Find a static call path inside one cached translation unit.
    Path {
        /// Index label.
        label: String,

        /// Source returned by analyze.
        source: String,

        /// Configuration returned by analyze.
        configuration: String,

        /// Qualified caller or #ID.
        from: String,

        /// Qualified destination or #ID.
        to: String,
    },
}

/// Return explicit fallback reasons even when the index is absent.
fn execute(database: &Path, query: &Request, brief: bool) -> Result<Value> {
    if !database.try_exists()? {
        return Ok(json!({"status":"unverified","fallback":true,"reason":"missing database"}));
    }

    let mut connection = index::reader(database)?;
    let snapshot = connection.transaction()?;
    let mut result = match query {
        Request::Explore { label, mode, name } => {
            ucg::project::explore(&snapshot, label, mode, name)?
        }
        Request::Trace { label, from, to } => ucg::project::trace(&snapshot, label, from, to)?,
        Request::Inspect { items } => inspect::batch(&snapshot, items, brief)?,
        Request::Path {
            label,
            source,
            configuration,
            from,
            to,
        } => {
            let report = unit::read(&snapshot, label, source, configuration)?;
            return ucg::graph::path(&report, from, to);
        }
        Request::Query { label, name } => index::lookup(&snapshot, label, name)?,
        Request::Compare { left, right, name } => index::compare(&snapshot, left, right, name)?,
        Request::Unit {
            label,
            source,
            configuration,
        } => unit::read(&snapshot, label, source, configuration)?,
    };
    snapshot.commit()?;
    let fallback = match query {
        Request::Inspect { .. } | Request::Trace { .. } | Request::Explore { .. } => {
            return Ok(result);
        }
        Request::Query { .. } => needs_source(&result),
        Request::Compare { .. } => {
            result["changes"].is_null()
                || needs_source(&result["before"])
                || needs_source(&result["after"])
        }
        Request::Unit { .. } | Request::Path { .. } => {
            result["status"] != "complete"
                || result["calls"].as_array().is_some_and(|calls| {
                    calls.iter().any(|call| call["resolution"] == "unresolved")
                })
        }
    };
    result["fallback"] = json!(fallback);
    Ok(result)
}

/// Only one fresh, unconditional declaration is sufficient for a syntax lookup.
fn needs_source(result: &Value) -> bool {
    let fact = &result["matches"][0];
    result["status"] != "candidate"
        || fact["local_recovery"]
            .as_bool()
            .unwrap_or(fact["recovered"] == true)
        || matches!(
            fact["kind"].as_str(),
            Some("call" | "dependency" | "macro_member" | "macro_type" | "macro_unresolved")
        )
        || fact["conditions"]
            .as_array()
            .is_some_and(|guard| !guard.is_empty())
}

/// Keep stdout machine-readable, including when Clang reports diagnostics.
fn main() -> Result<()> {
    let options = Options::parse();
    let database = &options.db;
    let result = match options.command {
        Command::Discover {
            input,
            engine_root,
            target,
        } => discovery::discover(&input, engine_root.as_deref(), target.as_deref())?,
        Command::Index {
            label,
            source,
            engine,
        } => index::refresh(database, &label, &source, engine.as_deref())?,
        Command::Analyze {
            label,
            source,
            response,
            engine_root,
            auto,
            target,
            arguments,
        } => {
            let mut flags = if auto {
                let report =
                    discovery::discover(&source, engine_root.as_deref(), target.as_deref())?;
                unit::arguments(
                    &discovery::unique(&report, "responses")?,
                    &discovery::unique(&report, "engines")?,
                )?
            } else if let Some(response) = response {
                unit::arguments(&response, &engine_root.context("missing engine root")?)?
            } else {
                anyhow::ensure!(
                    engine_root.is_none(),
                    "use --response or --auto with --engine-root"
                );
                Vec::new()
            };
            flags.extend(arguments);
            unit::analyze(database, &label, &source, &flags)?
        }
        Command::Mcp {
            inspect_only,
            brief,
        } => return mcp::serve(database, inspect_only, brief),
        Command::Read(query) => execute(database, &query, false)?,
    };
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}

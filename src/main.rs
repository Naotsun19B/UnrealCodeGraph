//! Local command line and newline-delimited MCP transport.

mod artifacts;
mod batch;
mod discovery;
mod inspect;
mod mcp;

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use ucg::index::maintenance;
use ucg::{index, unit};

/// Index Unreal C++ sources and inspect evidence offline.
#[derive(Parser)]
#[command(version)]
struct Options {
    /// Local SQLite store. Use a separate file per trust boundary.
    #[arg(long, global = true, default_value = "ucg.db")]
    db: PathBuf,

    /// Write indexing progress to stderr.
    #[arg(long, global = true)]
    progress: bool,

    /// Abort before committing if this file exists.
    #[arg(long, global = true)]
    cancel_file: Option<PathBuf>,

    /// Operation to perform.
    #[command(subcommand)]
    command: Command,
}

/// Mutating commands are intentionally unavailable over MCP.
#[derive(Subcommand)]
enum Command {
    /// Detect one project or plugin and index it.
    Setup {
        /// Persistent local label.
        label: String,

        /// Directory, project descriptor or plugin.
        #[arg(default_value = ".")]
        input: PathBuf,

        /// Attach an already indexed engine.
        #[arg(long)]
        engine: Option<String>,
    },

    /// Inspect serialized call nodes in a trusted uncooked UE5 asset.
    Blueprint {
        /// Local .uasset package.
        asset: PathBuf,
    },

    /// Check generated UHT and optional Blueprint text evidence for a reflected function.
    CheckReflection {
        /// Source snapshot.
        label: String,

        /// Qualified class and function.
        name: String,

        /// Corresponding generated .gen.cpp file.
        generated: PathBuf,

        /// Optional exported Blueprint node text in UTF-8.
        #[arg(long)]
        blueprint_text: Option<PathBuf>,
    },

    /// Compare named Windows imports with a trusted DLL without loading it.
    CheckImports {
        /// Built DLL or EXE which references the provider.
        consumer: PathBuf,

        /// Candidate DLL with its original filename.
        provider: PathBuf,
    },

    /// Report stored roots, shared indexes and disk usage.
    List,

    /// Copy a label into an immutable snapshot.
    Freeze {
        /// Existing label.
        label: String,

        /// New label.
        destination: String,
    },

    /// Check source freshness, analysis coverage and local environment.
    Doctor {
        /// Stored source root.
        label: String,
    },

    /// Force a complete refresh with the original ownership.
    Rebuild {
        /// Stored source root.
        label: String,
    },

    /// Delete one local snapshot with explicit confirmation.
    Remove {
        /// Label to remove.
        label: String,

        /// Confirm removing cached data.
        #[arg(long, required = true)]
        confirm: bool,
    },

    /// Analyze trusted build inputs for an indexed project.
    AnalyzeProject {
        /// Stored source root.
        label: String,

        /// Response selection and compiler arguments.
        #[command(flatten)]
        build: batch::Build,
    },

    /// Poll a stored source tree until stopped. Run in a separate process.
    Watch {
        /// Stored source root.
        label: String,

        /// Seconds to wait between refreshes.
        #[arg(long,default_value_t=30,value_parser=clap::value_parser!(u64).range(1..))]
        interval: u64,

        /// Exit after one pass.
        #[arg(long)]
        once: bool,

        /// Analyze trusted build inputs after each refresh.
        #[arg(long)]
        analyze: bool,

        /// Response selection and compiler arguments.
        #[command(flatten)]
        build: batch::Build,
    },

    /// Print portable client settings without editing client files.
    McpConfig {
        /// Restrict the server to short batch investigations.
        #[arg(long)]
        brief: bool,
    },

    /// List projects, plugins, matching engines and direct or unity build inputs.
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

        /// UBT configuration directory, for example Development.
        #[arg(long)]
        build_config: Option<String>,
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
        #[arg(long)]
        response: Option<PathBuf>,

        /// Engine installation containing Engine/Source.
        #[arg(long)]
        engine_root: Option<PathBuf>,

        /// Discover a trusted direct or unity response, optionally selecting it with --response.
        #[arg(long)]
        auto: bool,

        /// Filter automatic discovery by UBT target.
        #[arg(long, requires = "auto")]
        target: Option<String>,

        /// Filter automatic discovery by UBT build configuration.
        #[arg(long, requires = "auto")]
        build_config: Option<String>,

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
    /// Inspect symbol, impact, flow, overrides, related, dependencies or history.
    Explore {
        /// Project label.
        label: String,

        /// Investigation mode.
        mode: String,

        /// Qualified symbol.
        name: String,

        /// Exact analysis fingerprint for semantic queries.
        #[arg(long)]
        configuration: Option<String>,
    },

    /// Find a path across analyzed translation units.
    Trace {
        /// Project label.
        label: String,

        /// Starting function.
        from: String,

        /// Destination function.
        to: String,

        /// Exact analysis fingerprint shared by the selected sources.
        #[arg(long)]
        configuration: Option<String>,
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

    /// Compare indexed graph neighborhoods.
    GraphDiff {
        /// Baseline label.
        left: String,

        /// Current label.
        right: String,

        /// Qualified symbol spelling.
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
        Request::Explore {
            label,
            mode,
            name,
            configuration,
        } => ucg::project::explore_configured(
            &snapshot,
            label,
            mode,
            name,
            configuration.as_deref(),
        )?,
        Request::Trace {
            label,
            from,
            to,
            configuration,
        } => ucg::project::trace_configured(&snapshot, label, from, to, configuration.as_deref())?,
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
        Request::GraphDiff { left, right, name } => {
            ucg::difference::compare(&snapshot, left, right, name)?
        }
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
        Request::GraphDiff { .. } => return Ok(result),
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
            Some(
                "call"
                    | "dependency"
                    | "macro_member"
                    | "macro_type"
                    | "macro_unresolved"
                    | "macro_annotation"
            )
        )
        || fact["conditions"]
            .as_array()
            .is_some_and(|guard| !guard.is_empty())
}

/// Keep stdout machine-readable, including when Clang reports diagnostics.
fn main() -> Result<()> {
    let options = Options::parse();
    let database = &options.db;
    let refresh = |label: &str, source: &Path, engine: Option<&str>, force: bool| {
        let mut timer = std::time::Instant::now();
        index::refresh_with(
            database,
            label,
            source,
            engine,
            force,
            |phase, done, total| {
                if let Some(path) = &options.cancel_file {
                    anyhow::ensure!(!path.try_exists()?, "indexing cancelled");
                }
                if options.progress
                    && (done == 0 || done == total || timer.elapsed() >= Duration::from_secs(1))
                {
                    eprintln!("{}", json!({"phase":phase,"done":done,"total":total}));
                    timer = std::time::Instant::now();
                }
                Ok(())
            },
        )
    };
    let result = match options.command {
        Command::Freeze { label, destination } => {
            maintenance::freeze(database, &label, &destination)?
        }
        Command::List => maintenance::list(database)?,
        Command::Blueprint { asset } => ucg::blueprint::inspect(&asset)?,
        Command::CheckReflection {
            label,
            name,
            generated,
            blueprint_text,
        } => artifacts::check(
            database,
            &label,
            &name,
            &generated,
            blueprint_text.as_deref(),
        )?,
        Command::CheckImports { consumer, provider } => {
            ucg::semantic::check_imports(&consumer, &provider)?
        }
        Command::Remove { label, confirm } => {
            anyhow::ensure!(confirm, "confirmation required");
            maintenance::remove(database, &label)?
        }
        Command::Rebuild { label } => {
            let (source, engine) = maintenance::owner(database, &label)?;
            refresh(&label, &source, engine.as_deref(), true)?
        }
        Command::AnalyzeProject { label, build } => {
            build.run(database, &label, options.cancel_file.as_deref())?
        }
        Command::Watch {
            label,
            interval,
            once,
            analyze,
            build,
        } => {
            let (source, engine) = maintenance::owner(database, &label)?;
            loop {
                let mut result = refresh(&label, &source, engine.as_deref(), false)?;
                if analyze {
                    result["analysis"] =
                        build.run(database, &label, options.cancel_file.as_deref())?;
                }
                if once {
                    break result;
                }
                println!("{result}");
                for _ in 0..interval {
                    std::thread::sleep(Duration::from_secs(1));
                    if let Some(path) = &options.cancel_file
                        && path.try_exists()?
                    {
                        return Ok(());
                    }
                }
                anyhow::ensure!(
                    maintenance::owner(database, &label)? == (source.clone(), engine.clone()),
                    "watch ownership changed"
                );
            }
        }
        Command::Doctor { label } => {
            let mut result = maintenance::doctor(database, &label)?;
            let root = Path::new(result["root"].as_str().context("missing root")?);
            let discovery = discovery::discover(root, None, None);
            result["environment"] =
                discovery.unwrap_or_else(|error| json!({"error":error.to_string()}));
            if let Some(engine) = result["engine"].as_str() {
                let shared = maintenance::doctor(database, engine)?;
                if shared["sources_fresh"] != true {
                    result["fallback"] = json!(true);
                }
                result["shared"] = shared;
            }
            result
        }
        Command::Setup {
            label,
            input,
            engine,
        } => {
            let report = discovery::discover(&input, None, None)?;
            let source = if input.is_file() && input.extension().is_some_and(|ext| ext == "uplugin")
            {
                input
            } else if report["projects"].as_array().is_some_and(Vec::is_empty) {
                discovery::unique(&report, "plugins")?
            } else {
                discovery::unique(&report, "projects")?
            };
            if let Some(shared) = &engine {
                let (root, _) = maintenance::owner(database, shared)?;
                let build = root.join("Build/Build.version");
                let version: Value = serde_json::from_str(&std::fs::read_to_string(build)?)?;
                let association = report["association"].as_str().unwrap_or_default();
                anyhow::ensure!(
                    association.is_empty()
                        || association
                            == format!("{}.{}", version["MajorVersion"], version["MinorVersion"]),
                    "engine association mismatch, inspect before using index"
                );
            }
            refresh(&label, &source, engine.as_deref(), false)?
        }
        Command::McpConfig { brief } => mcp::configuration(database, brief)?,
        Command::Discover {
            input,
            engine_root,
            target,
            build_config,
        } => discovery::configured(
            &input,
            engine_root.as_deref(),
            target.as_deref(),
            build_config.as_deref(),
        )?,
        Command::Index {
            label,
            source,
            engine,
        } => refresh(&label, &source, engine.as_deref(), false)?,
        Command::Analyze {
            label,
            source,
            response,
            engine_root,
            auto,
            target,
            build_config,
            arguments,
        } => {
            let mut wrapper = None;
            let mut flags = if auto {
                let report = discovery::configured(
                    &source,
                    engine_root.as_deref(),
                    target.as_deref(),
                    build_config.as_deref(),
                )?;
                let selected = discovery::select_response(&report, response.as_deref())?;
                wrapper = report["unity"][selected.to_str().context("non UTF-8 build path")?]
                    .as_str()
                    .map(PathBuf::from);
                unit::automatic_arguments(&selected, &discovery::unique(&report, "engines")?)?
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
            unit::analyze_member(database, &label, &source, &flags, wrapper.as_deref())?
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

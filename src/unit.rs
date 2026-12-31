//! Publish per-configuration translation units only while all recorded inputs still match.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{index::canonical, semantic};

pub mod evidence;
mod prefix;
pub use prefix::SharedHeaders;

/// Rebuild older cached reports in place without creating a second configuration.
const REPORT_REVISION: u64 = 2;

/// A newer request for the same configuration supersedes any in-flight compilation.
const REQUESTS: &str = "CREATE TABLE IF NOT EXISTS requests(
 label TEXT,path TEXT,config TEXT,serial INTEGER,PRIMARY KEY(label,path,config))";

/// Translate a trusted UBT MSVC response without forwarding output or plugin switches.
pub fn arguments(response: &Path, engine: &Path) -> Result<Vec<String>> {
    translate(response, engine, false)
}

/// Preserve generated forced includes, bypassing the driver's MSVC PCH detection.
pub fn automatic_arguments(response: &Path, engine: &Path) -> Result<Vec<String>> {
    translate(response, engine, true)
}

/// Manual translation retains the original lightweight header policy.
fn translate(response: &Path, engine: &Path, include_shared: bool) -> Result<Vec<String>> {
    let root = engine.join("Engine/Source");
    ensure!(
        root.is_dir(),
        "expected an engine installation with Engine/Source"
    );
    let mut options = vec![
        "-fms-extensions".into(),
        "-fms-compatibility".into(),
        "-Wno-ignored-attributes".into(),
        "-Wno-unknown-attributes".into(),
    ];
    // UE 5.9's MSVC headers contain casts rejected by Clang 20 in constexpr functions.
    // Keep the diagnostic visible and let explicit trailing arguments restore strict mode.
    if let Some(version) = fs::read_to_string(engine.join("Engine/Build/Build.version"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).ok())
        && version["MajorVersion"] == 5
        && version["MinorVersion"] == 9
    {
        options.push("-Wno-error=invalid-constexpr".into());
    }
    append_options(
        response,
        &root,
        &mut BTreeSet::new(),
        &mut options,
        include_shared,
    )?;
    Ok(options)
}

/// Preserve inline expansion order and reject recursive response files.
fn append_options(
    response: &Path,
    root: &Path,
    active: &mut BTreeSet<PathBuf>,
    options: &mut Vec<String>,
    include_shared: bool,
) -> Result<()> {
    let response = fs::canonicalize(response)?;
    ensure!(
        active.len() < 16 && active.insert(response.clone()),
        "recursive response file"
    );
    let contents = fs::read_to_string(&response)?;
    for line in contents
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
    {
        let resolve = |value: &str| root.join(value.trim().trim_matches('"'));
        if let Some(value) = line.strip_prefix('@') {
            append_options(&resolve(value), root, active, options, include_shared)?;
        } else if let Some(value) = line.strip_prefix("/D") {
            options.push(format!(
                "-D{}",
                value.trim().trim_matches('"').replace("\\\"", "\"")
            ));
        } else if let Some(value) = line.strip_prefix("/std:") {
            options.push(format!(
                "-std={}",
                if value == "c++latest" { "c++23" } else { value }
            ));
        } else {
            for (prefix, option) in [
                ("/external:I", "-isystem"),
                ("/I", "-I"),
                ("/FI", "-include"),
            ] {
                if let Some(value) = line.strip_prefix(prefix) {
                    if prefix == "/FI" && include_shared {
                        options.extend([
                            "-Xclang".into(),
                            "-include".into(),
                            "-Xclang".into(),
                            resolve(value).to_string_lossy().into_owned(),
                        ]);
                        break;
                    }

                    // Clang auto-loads an adjacent MSVC .pch even for a textual -include.
                    if prefix == "/FI"
                        && resolve(value)
                            .file_name()
                            .is_some_and(|name| name.to_string_lossy().starts_with("SharedPCH."))
                    {
                        continue;
                    }
                    options.push(option.into());
                    options.push(resolve(value).to_string_lossy().into_owned());
                    break;
                }
            }
        }
    }
    active.remove(&response);
    Ok(())
}

/// Pending analysis with the exact snapshot and configuration it was started against.
struct Request {
    /// Stable label within one database.
    label: String,

    /// Canonical primary source path.
    path: String,

    /// Ordered flags and working directory fingerprint.
    config: String,

    /// Submission order for the same source and configuration.
    serial: i64,

    /// Local and shared engine revisions.
    revisions: (i64, i64),
}

impl Request {
    /// Reserve a serial without holding a database lock during Clang execution.
    fn begin(
        connection: &mut Connection,
        label: &str,
        path: &Path,
        options: &[String],
        wrapper: Option<&str>,
    ) -> Result<Self> {
        let path = canonical(path)?;
        let directory = std::env::current_dir()?;
        // Invalidate pre-dispatch reports even when the original inputs are unchanged.
        let fingerprint = serde_json::to_vec(&("dispatch-v3", directory, options, wrapper))?;
        let config = blake3::hash(&fingerprint).to_string();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        crate::index::maintenance::require_live(&transaction, label)?;
        transaction.execute_batch(REQUESTS)?;
        let revisions = revisions(&transaction, label)?;
        let hash: String = transaction
            .query_row(
                "SELECT hash FROM files WHERE label=? AND path=?",
                params![label, path],
                |row| row.get(0),
            )
            .context("index this source first")?;
        ensure!(
            blake3::hash(&fs::read(&path)?).to_hex().as_str() == hash,
            "refresh modified source first"
        );
        let serial = transaction.query_row(
            "INSERT INTO requests VALUES(?,?,?,1)
            ON CONFLICT(label,path,config) DO UPDATE SET serial=serial+1 RETURNING serial",
            params![label, path, config],
            |row| row.get(0),
        )?;
        transaction.commit()?;
        Ok(Self {
            label: label.to_owned(),
            path,
            config,
            serial,
            revisions,
        })
    }

    /// A stale completion must never displace a more recent result.
    fn publish(&self, connection: &mut Connection, report: &Value) -> Result<()> {
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        crate::index::maintenance::require_live(&transaction, &self.label)?;
        let current: i64 = transaction.query_row(
            "SELECT serial FROM requests WHERE label=? AND path=? AND config=?",
            params![self.label, self.path, self.config],
            |row| row.get(0),
        )?;
        ensure!(
            self.serial == current && self.revisions == revisions(&transaction, &self.label)?,
            "superseded analysis request"
        );
        ensure!(is_current(report), "source changed during analysis");
        transaction.execute(
            "INSERT OR REPLACE INTO units VALUES(?,?,?,?,?)",
            params![
                self.label,
                self.path,
                self.config,
                report.to_string(),
                self.revisions.0
            ],
        )?;
        evidence::index_sites(&transaction, report)?;
        transaction.commit()?;
        Ok(())
    }
}

/// A project request depends on both the project and the shared engine.
fn revisions(connection: &Connection, label: &str) -> Result<(i64, i64)> {
    Ok(connection.query_row(
        "SELECT local.generation, coalesce(shared.generation,0)
        FROM roots local LEFT JOIN roots shared ON shared.label=local.engine WHERE local.label=?",
        [label],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

/// Recheck included files against the exact buffers read by Clang.
fn is_current(report: &Value) -> bool {
    let Some(files) = report["files"].as_array() else {
        return false;
    };
    let Some(directory) = report["directory"].as_str() else {
        return false;
    };
    !files.is_empty()
        && files.iter().all(|file| {
            let Some(path) = file["path"].as_str() else {
                return false;
            };
            fs::read(Path::new(directory).join(path))
                .is_ok_and(|bytes| format!("{:X}", Sha256::digest(bytes)) == file["sha256"])
        })
}

/// Run a trusted translation unit. The MCP interface never launches a compiler.
pub fn analyze(database: &Path, label: &str, path: &Path, options: &[String]) -> Result<Value> {
    analyze_member(database, label, path, options, None)
}

/// Cache by member and wrapper while recording every header and sibling read by Clang.
pub fn analyze_member(
    database: &Path,
    label: &str,
    path: &Path,
    options: &[String],
    wrapper: Option<&Path>,
) -> Result<Value> {
    run_member(database, label, path, options, wrapper, false, None)
}

/// Reuse complete analyses only when every recorded input still matches.
pub fn run_member(
    database: &Path,
    label: &str,
    path: &Path,
    options: &[String],
    wrapper: Option<&Path>,
    can_reuse: bool,
    headers: Option<&mut SharedHeaders>,
) -> Result<Value> {
    let mut connection =
        Connection::open_with_flags(database, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    crate::index::check_storage(&connection)?;
    let wrapper = wrapper.map(canonical).transpose()?;
    let request = Request::begin(&mut connection, label, path, options, wrapper.as_deref())?;
    if can_reuse {
        let mut cached = read(&connection, label, &request.path, &request.config)?;
        if cached["status"] == "complete" && cached["report_revision"] == REPORT_REVISION {
            cached["cached"] = json!(true);
            return Ok(cached);
        }
    }

    let primary = Path::new(wrapper.as_deref().unwrap_or(&request.path));
    let focus = if wrapper.is_some() {
        request.path.as_str()
    } else {
        ""
    };
    let mut report = match headers {
        Some(cache) => cache.analyze(primary, options, focus)?,
        None => semantic::focused(primary, options, focus)?,
    };
    if let Some(primary) = wrapper {
        report["unity"] = json!(primary);
    }
    // Return the exact SQLite key even if Windows normalized separators for Clang.
    report["source"] = json!(request.path);
    report["request"] = json!(request.serial);
    report["configuration"] = json!(request.config);
    report["label"] = json!(label);
    report["report_revision"] = json!(REPORT_REVISION);
    report["revisions"] = json!(request.revisions);
    if report["status"] != "failed" {
        request.publish(&mut connection, &report)?;
    }
    Ok(report)
}

/// Retrieve a specific cached analysis by identity without disclosing its compiler arguments.
pub fn read(connection: &Connection, label: &str, path: &str, config: &str) -> Result<Value> {
    let encoded: Option<String> = connection
        .query_row(
            "SELECT report FROM units WHERE label=? AND path=? AND config=?",
            params![label, path.replace('\\', "/"), config],
            |row| row.get(0),
        )
        .optional()?;
    let Some(encoded) = encoded else {
        return Ok(json!({"status":"unverified","reason":"missing analysis"}));
    };
    let mut report: Value = serde_json::from_str(&encoded)?;
    if !is_current(&report) {
        return Ok(json!({"status":"stale","reason":"analysis inputs changed"}));
    }
    report
        .as_object_mut()
        .context("invalid report")?
        .remove("arguments");
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_keeps_definitions_but_skips_msvc_precompiled_headers() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().join("Engine/Source");
        fs::create_dir_all(&root)?;
        fs::write(
            root.join("common.rsp"),
            "/I \"Runtime/Core/Public\"\n/DTEST=1",
        )?;
        let response = root.join("source.rsp");
        fs::write(
            &response,
            concat!(
                "@\"common.rsp\"\n/FI\"SharedPCH.Core.h\"\n/FI\"Definitions.Module.h\"\n",
                "/Yu\"SharedPCH.Core.h\"\n/Fo\"out.obj\"\n"
            ),
        )?;
        let flags = arguments(&response, directory.path())?;
        assert!(
            flags
                .iter()
                .any(|flag| flag.ends_with("Definitions.Module.h"))
        );
        assert!(flags.iter().any(|flag| flag == "-DTEST=1"));
        let automatic = automatic_arguments(&response, directory.path())?;
        let headers: Vec<_> = automatic
            .windows(4)
            .filter(|window| window[..3] == ["-Xclang", "-include", "-Xclang"])
            .map(|window| &window[3])
            .collect();
        assert_eq!(headers.len(), 2);
        assert!(headers[0].ends_with("SharedPCH.Core.h"));
        assert!(headers[1].ends_with("Definitions.Module.h"));
        assert!(
            !flags
                .iter()
                .any(|flag| flag.contains("SharedPCH") || flag.contains("out.obj"))
        );
        Ok(())
    }

    /// The compatibility flag is scoped to known engine versions.
    #[test]
    fn keeps_constexpr_diagnostics_specific_to_ue59() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        fs::create_dir_all(root.join("Engine/Source"))?;
        fs::create_dir_all(root.join("Engine/Build"))?;
        let response = root.join("Example.cpp.obj.rsp");
        fs::write(&response, "Example.cpp")?;
        for minor in [8, 9, 10] {
            fs::write(
                root.join("Engine/Build/Build.version"),
                json!({"MajorVersion":5,"MinorVersion":minor}).to_string(),
            )?;
            for flags in [
                arguments(&response, root)?,
                automatic_arguments(&response, root)?,
            ] {
                assert_eq!(
                    flags
                        .iter()
                        .any(|flag| flag == "-Wno-error=invalid-constexpr"),
                    minor == 9
                );
            }
        }
        Ok(())
    }

    #[test]
    fn late_response_cannot_replace_a_newer_result() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let database = directory.path().join("index.db");
        let path = directory.path().join("test.cpp");
        let header = directory.path().join("api.h");
        fs::write(&path, "#include \"api.h\"\nint run(){ return api(); }")?;
        fs::write(&header, "int api();")?;
        crate::index::refresh(&database, "test", directory.path(), None)?;
        let mut connection = Connection::open(&database)?;
        let old = Request::begin(&mut connection, "test", &path, &[], None)?;
        let report = semantic::analyze(&path, &[])?;
        fs::write(&header, "long api();")?;
        let new = analyze(&database, "test", &path, &[])?;
        assert!(old.publish(&mut connection, &report).is_err());
        let cached = read(&connection, "test", &old.path, &old.config)?;
        assert_eq!(cached["request"], new["request"]);
        assert_eq!(cached["status"], "complete");
        fs::write(&header, "float api();")?;
        assert_eq!(
            read(&connection, "test", &old.path, &old.config)?["status"],
            "stale"
        );
        Ok(())
    }
}

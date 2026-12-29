//! Optional, per-user MCP activity summaries kept outside the source index.
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};

/// Bound the retained working set and the embedded response independently.
const DISPLAY_LIMIT: usize = 200;
/// Maximum number of stored matches per query.
const HIT_LIMIT: usize = 8;
/// Cap display metadata from clients.
const TEXT_LIMIT: usize = 120;
/// Default event count per project.
const DEFAULT_LIMIT: i64 = 1000;
/// Default retention period in days.
const DEFAULT_DAYS: i64 = 14;

/// Resolve the per-user ledger without changing the shared index.
fn storage(database: &Path) -> Result<PathBuf> {
    let profile = std::env::var_os("USERPROFILE").context("USERPROFILE")?;
    let path = crate::index::canonical(database)?;
    let hash = blake3::hash(path.as_bytes());
    Ok(PathBuf::from(profile)
        .join(".unrealcodegraph")
        .join(format!("{hash}.activity.db")))
}

/// Reusing a label for another root must not carry an existing grant across projects.
fn scope(database: &Path, label: &str) -> Result<(String, i64)> {
    let (root, generation) = crate::index::reader(database)?.query_row(
        "SELECT root,generation FROM roots WHERE label=?",
        [label],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
    )?;
    Ok((
        format!("{}:{label}", blake3::hash(root.as_bytes())),
        generation,
    ))
}

/// Configure logging only from the trusted standalone interface.
pub fn configure(database: &Path, label: &str, command: &Value) -> Result<Value> {
    let (project, _) = scope(database, label)?;
    let path = storage(database)?;
    std::fs::create_dir_all(path.parent().context("activity directory")?)?;
    let mut connection = Connection::open(&path)?;
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS settings(label TEXT PRIMARY KEY, enabled INTEGER,
            readers INTEGER, days INTEGER, capacity INTEGER);
         CREATE TABLE IF NOT EXISTS events(id INTEGER PRIMARY KEY AUTOINCREMENT,
            label TEXT, recorded INTEGER, payload TEXT);
         CREATE INDEX IF NOT EXISTS timeline ON events(label,id);",
    )?;
    let transaction = connection.transaction()?;
    if command["clear"] == true {
        transaction.execute("DELETE FROM events WHERE label=?", [&project])?;
    } else {
        let enabled = command["enabled"].as_bool().context("enabled")?;
        let readers = command["readers"] == true;
        let days = command["days"].as_i64().unwrap_or(DEFAULT_DAYS);
        let capacity = command["capacity"].as_i64().unwrap_or(DEFAULT_LIMIT);
        ensure!(
            (1..=90).contains(&days) && (10..=5000).contains(&capacity),
            "activity limits"
        );
        transaction.execute(
            "INSERT OR REPLACE INTO settings VALUES(?,?,?,?,?)",
            params![project, enabled, readers, days, capacity],
        )?;
        prune(&transaction, &project, days, capacity)?;
    }
    transaction.commit()?;
    read(database, label, false)
}

/// Enforce both retention bounds in the write transaction.
fn prune(connection: &Connection, label: &str, days: i64, capacity: i64) -> Result<()> {
    connection.execute(
        "DELETE FROM events WHERE label=?1 AND
        (recorded < unixepoch()-?2*86400 OR id <=
        (SELECT id FROM events WHERE label=?1 ORDER BY id DESC LIMIT 1 OFFSET ?3))",
        params![label, days, capacity],
    )?;
    Ok(())
}

/// Embedded readers require a second, explicit grant for the selected label.
pub fn read(database: &Path, label: &str, embedded: bool) -> Result<Value> {
    let path = storage(database)?;
    let empty = json!({"enabled":false,"readers":false,"days":DEFAULT_DAYS,
        "capacity":DEFAULT_LIMIT,"events":[]});
    if !path.is_file() {
        return Ok(empty);
    }
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let (project, _) = scope(database, label)?;
    let Some((enabled, readers, days, capacity)) = connection
        .query_row(
            "SELECT enabled,readers,days,capacity FROM settings WHERE label=?",
            [&project],
            |row| {
                Ok((
                    row.get::<_, bool>(0)?,
                    row.get::<_, bool>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(empty);
    };
    if embedded && !readers {
        return Ok(empty);
    }
    let mut statement = connection.prepare(
        "SELECT id,payload FROM events WHERE label=? AND recorded>=unixepoch()-?*86400
         ORDER BY id DESC LIMIT ?",
    )?;
    let mut rows = statement.query(params![project, days, DISPLAY_LIMIT])?;
    let mut events = Vec::new();
    while let Some(row) = rows.next()? {
        let mut event: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
        event["id"] = json!(row.get::<_, i64>(0)?);
        events.push(event);
    }
    Ok(json!({"enabled":enabled,"readers":readers,"days":days,"capacity":capacity,"events":events}))
}

/// A connection is the only safe grouping key when a host provides no session identifier.
pub struct Recorder {
    /// Missing profiles disable recording.
    path: Option<PathBuf>,

    /// Host session key or a connection-specific fallback.
    session: String,

    /// Optional chat destination hint.
    agent: String,

    /// Human-readable host session name.
    title: String,

    /// Display name supplied at initialization.
    client: String,

    /// Monotonic request counter for the current connection.
    serial: u64,

    /// Unique prefix shared by all batches in this process.
    connection: String,
}

/// Remove control characters before storing bounded metadata.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_control())
        .take(TEXT_LIMIT)
        .collect()
}

/// Never copy source, error text, raw arguments or filesystem paths into the ledger.
fn symbol(value: &Value) -> String {
    let text = value.as_str().unwrap_or_default();
    if text.contains(['/', '\\', '\n', '\r', '{', '}', '"', ';']) {
        return String::new();
    }
    clean(text)
}

impl Recorder {
    /// Host-supplied identifiers are display metadata, never authority.
    pub fn new(database: &Path) -> Self {
        let connection = format!(
            "{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let variable = |name| clean(&std::env::var(name).unwrap_or_default());
        let agent = variable("PASEO_AGENT_ID");
        let session = [
            variable("UCG_SESSION_ID"),
            agent.clone(),
            variable("CODEX_THREAD_ID"),
            variable("CLAUDE_CODE_SESSION_ID"),
        ]
        .into_iter()
        .find(|id| !id.is_empty())
        .unwrap_or_else(|| format!("connection-{connection}"));
        Self {
            // Logging is optional even when the profile is unavailable.
            path: storage(database).ok(),
            session,
            agent,
            title: variable("UCG_SESSION_NAME"),
            client: String::new(),
            serial: 0,
            connection,
        }
    }

    /// Called after stdout is flushed. A locked or missing log must never block MCP.
    pub fn observe(
        &mut self,
        database: &Path,
        request: &Value,
        response: &Value,
        elapsed: Duration,
    ) -> Result<()> {
        if request["method"] == "initialize" {
            self.client = clean(
                request["params"]["clientInfo"]["name"]
                    .as_str()
                    .unwrap_or_default(),
            );
            return Ok(());
        }
        if request["method"] != "tools/call" || response["error"].is_object() {
            return Ok(());
        }
        let Some(path) = self.path.as_ref().filter(|path| path.is_file()) else {
            return Ok(());
        };
        let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        connection.busy_timeout(Duration::ZERO)?;
        if !connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM settings WHERE enabled=1)",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            return Ok(());
        }
        let parameters = &request["params"];
        let tool = parameters["name"].as_str().context("tool")?;
        let arguments = &parameters["arguments"];
        let result = &response["result"];
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        let parsed;
        let output = if tool == "inspect" && result["isError"] != true {
            parsed = serde_json::from_str::<Value>(text)?;
            &parsed
        } else {
            &result["structuredContent"]
        };
        self.serial += 1;
        let batch = format!("{}-{}", self.connection, self.serial);
        let items = arguments["items"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(arguments));
        for (position, item) in items.iter().enumerate() {
            let Some(label) = item["label"].as_str().or_else(|| item["left"].as_str()) else {
                continue;
            };
            let Ok((project, generation)) = scope(database, label) else {
                // Unknown labels do not have a recording grant.
                continue;
            };
            let Some((days, capacity)) = connection
                .query_row(
                    "SELECT days,capacity FROM settings WHERE label=? AND enabled=1",
                    [&project],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
                )
                .optional()?
            else {
                continue;
            };
            let data = if tool == "inspect" {
                &output["results"][position]
            } else {
                output
            };
            let matches = data["matches"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            let hits=matches.iter().take(HIT_LIMIT).map(|row|json!({
                "name":symbol(&row["name"]),"line":row["line"].as_u64(),
                "target":symbol(&row["clang"]["name"]),"resolution":symbol(&row["resolution"]),
                "stale":row["stale"]==true,"definition":row["definition"].as_bool()
            })).collect::<Vec<_>>();
            let link = item["name"]
                .as_str()
                .filter(|name| name.starts_with("ucg:"))
                .map(|name| crate::links::parse(label, name))
                .transpose()?;
            let name = if let Some(reference) = &link {
                symbol(&Value::String(reference.name.clone()))
            } else if item["name"].is_string() {
                symbol(&item["name"])
            } else {
                symbol(&item["from"])
            };
            let status = if result["isError"] == true {
                "error".to_owned()
            } else {
                symbol(&data["status"])
            };
            let payload = json!({"session":self.session,"client":self.client,"title":self.title,
                "agent":self.agent,"tool":tool,"batch":batch,"ms":elapsed.as_millis() as u64,
                "bytes":text.len(),"time":SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64,
                "name":name,"to":symbol(&item["to"]),"mode":symbol(&item["mode"]),
                "calls":item["calls"]==true || link.is_some_and(|reference|reference.is_call_search),
                "status":status,"fallback":data["fallback"]==true,
                "generation":generation,"count":matches.len(),"hits":hits,
                "steps":data["steps"].as_array().map(Vec::len)});
            let transaction = connection.unchecked_transaction()?;
            transaction.execute(
                "INSERT INTO events(label,recorded,payload)
                SELECT ?1,unixepoch(),?2 WHERE EXISTS(
                SELECT 1 FROM settings WHERE label=?1 AND enabled=1)",
                params![project, payload.to_string()],
            )?;
            prune(&transaction, &project, days, capacity)?;
            transaction.commit()?;
        }
        Ok(())
    }
}

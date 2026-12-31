//! Workspace state shared by browser requests within a single process.
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use super::{
    model::{self, Action, Update},
    native,
};
use ucg::index::{self, Scope};

/// Search history is per database and never stored in the shared index.
const HISTORY_LIMIT: usize = 30;

/// Only the last few locally opened databases may be reopened by index.
const RECENT_FILE: &str = "recent.json";

/// The editor choice, like language, is independent of the random port.
const EDITOR_FILE: &str = "editor";

/// Browser ports change at every startup, so store this outside browser storage.
const LANGUAGE_FILE: &str = "ui-language";

/// Desktop color preference across workspaces.
const THEME_FILE: &str = "ui-theme";

/// Browser setting key and operation.
const THEME: &str = "theme";

/// Preferences safe to embed directly in the page.
const THEMES: [&str; 3] = ["system", "dark", "light"];

/// Only results from the current query can be opened in another application.
pub(super) struct Session {
    /// Current local index.
    database: PathBuf,

    /// Private history location.
    directory: PathBuf,

    /// Embedded views keep query history in memory, isolated from desktop settings.
    pub(super) panel_history: Option<Vec<Value>>,

    /// Most recent query and graph evidence.
    facts: Vec<Value>,

    /// Reject late preview commands from older searches.
    generation: u64,

    /// Cancellation checked at index transaction checkpoints.
    cancel: Arc<AtomicBool>,

    /// Indexing progress channel.
    worker: Option<Receiver<Update>>,

    /// Most recent checkpoint.
    progress: Value,

    /// Last authenticated activity.
    pub(super) last: Instant,

    /// Explicit shutdown requested by the user.
    closed: bool,
}

impl Session {
    /// Start with no authority to launch an editor until a search returns evidence.
    pub(super) fn new(database: PathBuf, directory: PathBuf) -> Self {
        Self {
            database,
            directory,
            panel_history: None,
            facts: Vec::new(),
            generation: 0,
            cancel: Arc::default(),
            worker: None,
            progress: Value::Null,
            last: Instant::now(),
            closed: false,
        }
    }

    /// Only return known locale codes to the embedded HTML.
    pub(super) fn language(&self) -> &'static str {
        match std::fs::read_to_string(self.directory.join(LANGUAGE_FILE)).as_deref() {
            Ok("ja") => "ja",
            Ok("en") => "en",
            _ => "",
        }
    }

    /// Only embed allowlisted values in the initial document, even after manual edits.
    pub(super) fn theme(&self) -> &'static str {
        let saved_theme = std::fs::read_to_string(self.directory.join(THEME_FILE));
        THEMES
            .iter()
            .copied()
            .find(|theme| saved_theme.as_deref().ok() == Some(*theme))
            .unwrap_or(THEMES[0])
    }

    /// Do not abandon a transaction while a background job is running.
    pub(super) fn active(&self, idle: Option<Duration>) -> bool {
        !self.closed
            && idle.is_none_or(|limit| {
                self.last.elapsed() < limit
                    || (self.worker.is_some() && self.last.elapsed() < limit * 4)
            })
    }

    /// Let the indexer reach a cancellation checkpoint before the native host exits.
    pub(super) fn stop_worker(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(receiver) = self.worker.take() {
            for update in receiver {
                if !matches!(update, Update::Progress(_)) {
                    break;
                }
            }
        }
    }

    /// Derive a private history file from the workspace path.
    fn history_path(&self) -> PathBuf {
        let key = blake3::hash(self.database.to_string_lossy().as_bytes());
        self.directory
            .join(format!("history-{}.json", key.to_hex()))
    }

    /// Missing history is normal for new databases.
    fn history(&self) -> Result<Vec<Value>> {
        if let Some(entries) = &self.panel_history {
            return Ok(entries.clone());
        }
        let path = self.history_path();
        if !path.try_exists()? {
            return Ok(Vec::new());
        }
        Ok(serde_json::from_slice(&std::fs::read(path)?)?)
    }

    /// Save distinct queries with their original comparison target.
    fn remember(&mut self, item: Value) -> Result<Vec<Value>> {
        let mut entries = self.history()?;
        entries.retain(|entry| entry != &item);
        entries.insert(0, item);
        entries.truncate(HISTORY_LIMIT);
        if self.panel_history.is_some() {
            self.panel_history = Some(entries.clone());
        } else {
            std::fs::write(self.history_path(), serde_json::to_vec(&entries)?)?;
        }
        Ok(entries)
    }

    /// Resolve a short-lived selection against this panel only.
    pub(super) fn selected(&self, command: &Value) -> Result<&Value> {
        ensure!(command["generation"] == self.generation, "changedResults");
        self.facts
            .get(command["id"].as_u64().context("id")? as usize)
            .context("result")
    }

    /// Run short read operations synchronously on the loopback thread.
    fn execute(&self, action: Action) -> Result<Update> {
        let (sender, _receiver) = mpsc::channel();
        model::run(&self.database, action, &self.cancel, &sender)
    }

    /// Never use a browser-supplied filesystem path to reopen an index.
    fn recent(&self) -> Vec<PathBuf> {
        std::fs::read(self.directory.join(RECENT_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// List available labels and return the workspace identity.
    fn roots(&self, selected: &str) -> Result<Value> {
        let list = if self.database.try_exists()? {
            index::maintenance::list(&self.database)?
        } else {
            json!({"labels":[],"database_bytes":0})
        };
        let mut recent = self.recent();
        if self.database.is_file() && recent.first() != Some(&self.database) {
            recent.retain(|path| path != &self.database);
            recent.insert(0, self.database.clone());
            recent.truncate(8);
            std::fs::write(
                self.directory.join(RECENT_FILE),
                serde_json::to_vec(&recent)?,
            )?;
        }
        let editor = std::fs::read_to_string(self.directory.join(EDITOR_FILE)).unwrap_or_default();
        Ok(
            json!({"labels":list["labels"],"bytes":list["database_bytes"],"selected":selected,
            "database":self.database,"history":self.history()?,"recent":recent,"editor":editor}),
        )
    }

    /// Drain checkpoints without blocking the next cancellation request.
    fn poll(&mut self) -> Result<Value> {
        let Some(receiver) = &self.worker else {
            return Ok(json!({}));
        };
        loop {
            match receiver.try_recv() {
                Ok(Update::Progress(message)) => self.progress = message,
                Err(TryRecvError::Empty) => return Ok(json!({"progress":self.progress})),
                Ok(Update::Roots(selected)) => {
                    self.worker = None;
                    return self.roots(&selected);
                }
                Ok(Update::Error(message)) => {
                    self.worker = None;
                    bail!("{message}");
                }
                _ => {
                    self.worker = None;
                    bail!("workerStopped");
                }
            }
        }
    }

    /// Dispatch a validated session command.
    pub(super) fn handle(&mut self, command: &Value) -> Result<Value> {
        let text = |key: &str| command[key].as_str().unwrap_or_default().trim();
        let operation = text("op");
        if operation == "activity" {
            return ucg::activity::read(
                &self.database,
                text("label"),
                self.panel_history.is_some(),
            );
        }
        if operation == "activitySettings" && self.panel_history.is_none() {
            return ucg::activity::configure(&self.database, text("label"), command);
        }

        if operation == "startup" {
            super::window::save(&self.directory, text("mode"))?;
            return Ok(json!({}));
        }
        if operation == THEME {
            let theme = text(THEME);
            ensure!(THEMES.contains(&theme), "preference");
            std::fs::write(self.directory.join(THEME_FILE), theme).context("preference")?;
            return Ok(json!({}));
        }

        if operation == "preference" {
            let editor = text("editor");
            ensure!(matches!(editor, "code" | "visual" | "rider"), "preference");
            std::fs::write(self.directory.join(EDITOR_FILE), editor).context("preference")?;
            return Ok(json!({}));
        }
        if operation == "language" {
            let language = text("language");
            ensure!(matches!(language, "en" | "ja"), "preference");
            std::fs::write(self.directory.join(LANGUAGE_FILE), language).context("preference")?;
            return Ok(json!({}));
        }
        if operation == "poll" {
            return self.poll();
        }
        if operation == "cancel" {
            self.cancel.store(true, Ordering::Relaxed);
            return self.poll();
        }
        if operation == "init" && self.worker.is_some() {
            return self.poll();
        }
        ensure!(self.worker.is_none(), "busy");
        let label = text("label");
        match operation {
            "init" => {
                let mut data = self.roots("")?;
                data["startup"] = json!(super::window::saved(&self.directory));
                Ok(data)
            }
            "sample" => {
                let executable = std::env::current_exe()?;
                let sample = executable
                    .parent()
                    .and_then(Path::parent)
                    .map(|root| root.join("examples/Movement.cpp"))
                    .filter(|path| path.is_file());
                Ok(json!({"path":sample}))
            }
            "close" => {
                self.closed = true;
                Ok(json!({}))
            }
            "clear" => {
                std::fs::write(self.history_path(), "[]")?;
                Ok(json!({}))
            }
            "source" | "asset" => Ok(json!({"path":native::pick(operation,text("locale"))})),
            "blueprint" => {
                let path = Path::new(text("path"));
                ensure!(
                    path.extension()
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("uasset")),
                    "needAsset"
                );
                ucg::blueprint::inspect(path)
            }
            "recent" => {
                let path = self
                    .recent()
                    .into_iter()
                    .find(|path| path.to_str() == Some(text("database")))
                    .context("unknown database")?;
                index::maintenance::list(&path)?;
                self.database = path;
                self.facts.clear();
                self.roots("")
            }
            "freeze" => {
                ensure!(
                    command["database"] == json!(self.database),
                    "changedResults"
                );
                let destination = text("replacement");
                index::maintenance::freeze(&self.database, label, destination)?;
                self.facts.clear();
                self.roots(destination)
            }
            "rename" | "remove" => {
                ensure!(
                    command["database"] == json!(self.database),
                    "changedResults"
                );
                let replacement = text("replacement");
                let mut history = self.history()?;
                if operation == "rename" {
                    index::maintenance::rename(&self.database, label, replacement)?;
                    for entry in &mut history {
                        for key in ["label", "other"] {
                            if entry[key] == label {
                                entry[key] = json!(replacement);
                            }
                        }
                    }
                } else {
                    ensure!(text("confirm") == label && !label.is_empty(), "needLabel");
                    index::maintenance::remove(&self.database, label)?;
                    history.retain(|item| item["label"] != label && item["other"] != label);
                }
                self.facts.clear();
                std::fs::write(self.history_path(), serde_json::to_vec(&history)?)?;
                self.roots(replacement)
            }
            "check" => {
                let report = index::maintenance::doctor(&self.database, label)?;
                Ok(json!({"fresh":report["sources_fresh"]}))
            }
            "database" => {
                if let Some(path) = native::pick(operation, text("locale")) {
                    index::maintenance::list(&path)?;
                    self.database = path;
                    self.facts.clear();
                }
                self.roots("")
            }
            "index" | "refresh" => {
                let (source, engine) = if operation == "refresh" {
                    index::maintenance::owner(&self.database, label)?
                } else {
                    ensure!(!text("path").is_empty() && !label.is_empty(), "needPath");
                    ensure!(
                        !self.database.exists()
                            || !self.roots("")?["labels"]
                                .as_array()
                                .context("labels")?
                                .iter()
                                .any(|row| row["label"] == label),
                        "duplicate"
                    );
                    (PathBuf::from(text("path")), None)
                };
                self.facts.clear();
                let action = Action::Index(label.to_owned(), source, engine);
                let database = self.database.clone();
                self.cancel = Arc::default();
                let cancel = self.cancel.clone();
                let (sender, receiver) = mpsc::channel();
                std::thread::spawn(move || {
                    let result = model::run(&database, action, &cancel, &sender)
                        .unwrap_or_else(|error| Update::Error(format!("{error:#}")));
                    if sender.send(result).is_err() {
                        eprintln!("index session closed");
                    }
                });
                self.worker = Some(receiver);
                self.progress = json!({"phase":"checking"});
                self.poll()
            }
            "search" => {
                let name = text("name");
                let mode = text("mode");
                let other = if mode == "compare" { text("other") } else { "" };
                ensure!(!name.is_empty() && !label.is_empty(), "needSymbol");
                let scope = match mode {
                    "calls" => Scope::Calls,
                    "related" => Scope::Related,
                    _ => Scope::Declarations,
                };
                let action = if mode == "compare" {
                    Action::Compare(label.into(), other.into(), name.into())
                } else {
                    Action::Search(label.into(), name.into(), scope)
                };
                let Update::Matches(status, mut rows) = self.execute(action)? else {
                    bail!("missing results")
                };
                let count = rows.len();
                let mut status = status;
                if matches!(mode, "calls" | "declarations") {
                    if !text("link").is_empty() {
                        let reference = ucg::links::parse(label, text("link"))?;
                        ensure!(
                            reference.name == name && reference.is_call_search == (mode == "calls"),
                            "badLink"
                        );
                        status["reference"] =
                            ucg::links::resolve(&reference, &rows, status["kind"] == "truncated");
                    }
                    for row in &mut rows {
                        if let Some(link) = ucg::links::format(label, name, mode == "calls", row) {
                            row["link"] = json!(link);
                        }
                    }
                }
                let graph =
                    if mode == "declarations" && rows.iter().any(|row| row["kind"] == "function") {
                        connections(&self.database, label, name, &mut rows)?
                    } else {
                        Value::Null
                    };
                self.generation += 1;
                self.facts = rows;
                let history =
                    self.remember(json!({"label":label,"mode":mode,"name":name,"other":other}))?;
                Ok(
                    json!({"generation":self.generation,"status":status,"rows":self.facts,"count":count,"graph":graph,"history":history}),
                )
            }
            "neighbors" => {
                ensure!(command["generation"] == self.generation, "changedResults");
                let name = text("name");
                ensure!(!name.is_empty(), "needSymbol");
                let Update::Matches(status, mut rows) = self.execute(Action::Search(
                    label.to_owned(),
                    name.to_owned(),
                    Scope::Declarations,
                ))?
                else {
                    bail!("missing results")
                };
                let count = rows.len();
                let graph = if rows.iter().any(|row| row["kind"] == "function") {
                    connections(&self.database, label, name, &mut rows)?
                } else {
                    Value::Null
                };
                Ok(json!({"rows":rows,"graph":graph,"count":count,"status":status}))
            }
            "pair" => {
                ensure!(command["generation"] == self.generation, "changedResults");
                let fact = self
                    .facts
                    .get(command["id"].as_u64().context("id")? as usize)
                    .context("result")?;
                let path = fact["path"].as_str().context("path")?;
                let stem = Path::new(path)
                    .file_stem()
                    .context("stem")?
                    .to_string_lossy();
                let connection = index::reader(&self.database)?;
                let mut statement = connection.prepare(
                    "SELECT path,hash FROM files WHERE label=?1 AND lower(path) LIKE '%'||lower(?2)||'.%'"
                )?;
                let mut rows =
                    statement.query([fact["origin"].as_str().context("origin")?, &stem])?;
                let mut candidates = Vec::new();
                let header =
                    |file: &str| matches!(file.rsplit('.').next(), Some("h" | "hpp" | "inl"));
                while let Some(row) = rows.next()? {
                    let candidate: String = row.get(0)?;
                    if header(&candidate) == header(path)
                        || Path::new(&candidate).file_stem() != Path::new(path).file_stem()
                    {
                        continue;
                    }
                    candidates.push(json!({"path":candidate,"hash":row.get::<_,String>(1)?,
                        "line":1,"name":fact["name"],"origin":fact["origin"]}));
                }
                ensure!(candidates.len() == 1, "noPair");
                let id = self.facts.len();
                self.facts.extend(candidates);
                Ok(json!({"id":id,"row":self.facts[id]}))
            }
            "expand" => {
                ensure!(command["generation"] == self.generation, "changedResults");
                let fact = self
                    .facts
                    .get(command["id"].as_u64().context("id")? as usize)
                    .context("result")?;
                let path = fact["path"].as_str().context("path")?;
                let source = std::fs::read_to_string(path)?;
                ensure!(
                    fact["hash"] == blake3::hash(source.as_bytes()).to_hex().as_str(),
                    "changedFile"
                );
                let line = fact["line"].as_u64().context("line")? as u32;
                ucg::unit::evidence::expand(&index::reader(&self.database)?, fact, &source, line)
            }
            "preview" | "editor" => {
                ensure!(command["generation"] == self.generation, "changedResults");
                let fact = self
                    .facts
                    .get(command["id"].as_u64().context("id")? as usize)
                    .context("result")?;
                let source = if let Some(context) = command["context"].as_u64() {
                    model::excerpt(fact, context as usize)?
                } else {
                    model::preview(fact)?
                };
                if operation == "editor" {
                    open_editor(
                        text("editor"),
                        fact["path"].as_str().context("path")?,
                        fact["line"].as_u64().context("line")?,
                    )?;
                }
                Ok(json!({"source":source}))
            }
            _ => bail!("unknown operation"),
        }
    }
}

/// Resolve incoming spelling matches and outgoing calls only in known definition files.
fn connections(database: &Path, label: &str, name: &str, rows: &mut Vec<Value>) -> Result<Value> {
    let connection = index::reader(database)?;
    let snapshot = connection.unchecked_transaction()?;
    let symbol = name.rsplit("::").next().unwrap_or(name);
    let lookup = index::lookup_scope(&snapshot, label, symbol, Scope::GraphCalls)?;
    let mut incoming = Vec::new();
    let mut by_definition = json!({});
    let mut limited = lookup["status"] == "truncated";
    let definitions = rows.clone();
    for fact in lookup["matches"].as_array().context("call sites")? {
        if fact["caller"]
            .as_str()
            .is_some_and(|owner| !owner.is_empty())
        {
            incoming.push(rows.len());
            rows.push(fact.clone());
        }
    }
    let compact: bool = snapshot.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('facts') WHERE name='file_id')",
        [],
        |row| row.get(0),
    )?;
    let key = if compact {
        "file_id=(SELECT id FROM files WHERE label=?1 AND path=?2)"
    } else {
        "path=?2"
    };
    // A caller name alone cannot separate overloads. The next definition in the same
    // file bounds this one even when that definition fell outside the result limit.
    let mut statement = snapshot.prepare(&format!(
        "SELECT name,data FROM facts WHERE label=?1 AND {key} AND kind='call'
         AND json_extract(data,'$.caller')=?3 AND json_extract(data,'$.start')>=?4
         AND json_extract(data,'$.start') < COALESCE((
             SELECT min(json_extract(data,'$.start')) FROM facts
             WHERE label=?1 AND {key} AND kind='function' AND name=?3
             AND json_extract(data,'$.definition')=1 AND json_extract(data,'$.start')>?4
         ),9223372036854775807) ORDER BY rowid LIMIT 9"
    ))?;
    let focus = definitions
        .iter()
        .position(|row| row["definition"] == true)
        .or_else(|| definitions.iter().position(|row| row["kind"] == "function"))
        .context("function")?;
    for (position, definition) in definitions.iter().enumerate() {
        if definition["definition"] != true || definition["stale"] == true {
            continue;
        }
        let field = |key: &str| definition[key].as_str().unwrap_or_default();
        let mut calls = statement.query(rusqlite::params![
            field("origin"),
            field("path"),
            field("name"),
            definition["start"].as_i64()
        ])?;
        let mut outgoing = Vec::new();
        while let Some(call) = calls.next()? {
            if outgoing.len() == 8 {
                limited = true;
                break;
            }
            let mut fact: Value = serde_json::from_str(&call.get::<_, String>(1)?)?;
            fact["name"] = json!(call.get::<_, String>(0)?);
            fact["kind"] = json!("call");
            for key in ["origin", "path", "hash", "stale", "module"] {
                fact[key] = definition[key].clone();
            }
            outgoing.push(rows.len());
            rows.push(fact);
        }
        by_definition[position.to_string()] = json!(outgoing);
    }
    ucg::unit::evidence::annotate(&snapshot, &mut rows[definitions.len() + incoming.len()..])?;
    let outgoing = by_definition[focus.to_string()]
        .as_array()
        .cloned()
        .unwrap_or_default();
    Ok(
        json!({"name":definitions[focus]["name"],"focus":focus,"incoming":incoming,
        "outgoing":outgoing,"byDefinition":by_definition,"limited":limited}),
    )
}

/// Locate only known installations. Never run a program specified by the page or the index.
fn installed_editor(editor: &str) -> Option<PathBuf> {
    let programs = PathBuf::from(std::env::var_os("ProgramFiles")?);
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Programs");
    let mut candidates = Vec::new();
    match editor {
        "code" => {
            for root in [local, programs] {
                candidates.push(root.join("Microsoft VS Code/Code.exe"));
            }
        }
        "rider" => {
            for root in [local, programs.join("JetBrains")] {
                if let Ok(items) = root.read_dir() {
                    for item in items.flatten() {
                        if item.file_name().to_string_lossy().starts_with("Rider") {
                            candidates.push(item.path().join("bin/rider64.exe"));
                        }
                    }
                }
            }
        }
        "visual" => {
            for version in ["18", "2022", "2019"] {
                for edition in ["Community", "Professional", "Enterprise"] {
                    candidates.push(programs.join(format!(
                        "Microsoft Visual Studio/{version}/{edition}/Common7/IDE/devenv.exe"
                    )));
                }
            }
        }
        _ => return None,
    }
    candidates
        .into_iter()
        .find(|path| path.is_absolute() && path.is_file())
}

/// Use distinct arguments so spaces, Unicode, and punctuation remain literal.
fn editor_arguments(editor: &str, path: &str, line: u64) -> Result<Vec<String>> {
    ensure!(
        path.as_bytes().get(1) == Some(&b':') && path.as_bytes().get(2) == Some(&b'/') && line > 0,
        "needLocal"
    );
    match editor {
        "code" => Ok(vec!["--goto".into(), format!("{path}:{line}")]),
        "rider" => Ok(vec!["--line".into(), line.to_string(), path.into()]),
        "visual" => Ok(vec![
            "/Edit".into(),
            path.into(),
            "/Command".into(),
            format!("Edit.Goto {line}"),
        ]),
        _ => bail!("missingEditor"),
    }
}

/// Fall back to a registered editor URL when no standard installation was found.
fn open_editor(editor: &str, path: &str, line: u64) -> Result<()> {
    let arguments = editor_arguments(editor, path, line)?;
    if let Some(program) = installed_editor(editor) {
        let mut child = std::process::Command::new(&program)
            .args(arguments)
            .current_dir(program.parent().context("editor directory")?)
            .spawn()?;
        std::thread::spawn(move || {
            if let Err(error) = child.wait() {
                eprintln!("editor: {error}");
            }
        });
        return Ok(());
    }
    native::open(&editor_url(editor, path, line)?)
}

/// Percent-encode all URL delimiters except normalized file path separators.
fn editor_url(editor: &str, path: &str, line: u64) -> Result<String> {
    ensure!(
        path.as_bytes().get(1) == Some(&b':') && path.as_bytes().get(2) == Some(&b'/'),
        "needLocal"
    );
    let mut encoded = String::new();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/:._-".contains(&byte) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    match editor {
        "code" => Ok(format!("vscode://file/{encoded}:{line}")),
        "rider" => Ok(format!(
            "jetbrains://rider/navigate/reference?path={encoded}:{line}"
        )),
        _ => bail!("missingEditor"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A missing or invalid setting follows the OS. Rejected commands preserve the last choice.
    #[test]
    fn persists_valid_themes() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let session = || Session::new(directory.path().join("game.db"), directory.path().into());
        assert_eq!(session().theme(), "system");
        for theme in ["dark", "system", "light"] {
            session().handle(&json!({"op":"theme","theme":theme}))?;
            assert_eq!(session().theme(), theme);
        }
        assert!(
            session()
                .handle(&json!({"op":"theme","theme":"bad"}))
                .is_err()
        );
        assert_eq!(session().theme(), "light");
        std::fs::write(directory.path().join(THEME_FILE), "<invalid>")?;
        assert_eq!(session().theme(), "system");
        Ok(())
    }

    /// A new port or workspace should preserve the explicit language, independent of history.
    #[test]
    fn stores_only_supported_languages() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let session = || Session::new(directory.path().join("game.db"), directory.path().into());
        assert_eq!(session().language(), "");
        for language in ["ja", "en"] {
            session().handle(&json!({"op":"language","language":language}))?;
            session().handle(&json!({"op":"clear"}))?;
            assert_eq!(session().language(), language);
        }
        assert!(
            session()
                .handle(&json!({"op":"language","language":"invalid"}))
                .is_err()
        );
        assert_eq!(session().language(), "en");
        Ok(())
    }

    /// Same-line definitions must not share outgoing calls.
    #[test]
    fn separates_overloaded_bodies() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("actions.cpp");
        std::fs::write(
            &source,
            "void Run(int){First();} void Run(float){Second();}",
        )?;
        let mut session = Session::new(directory.path().join("game.db"), directory.path().into());
        session.execute(Action::Index("demo".into(), source, None))?;
        let result = session.handle(&json!({
            "op":"search","name":"Run","label":"demo","mode":"declarations"
        }))?;
        assert_eq!(result["count"], 2);
        for position in 0..2 {
            let links = &result["graph"]["byDefinition"][position.to_string()];
            assert_eq!(links.as_array().context("links")?.len(), 1);
            let target = links[0].as_u64().context("target")? as usize;
            let expected = if result["rows"][position]["parameters"] == "(int)" {
                "First"
            } else {
                "Second"
            };
            assert_eq!(result["rows"][target]["name"], expected);
        }
        Ok(())
    }

    /// Preserve exact overload offsets and refuse to choose between build settings.
    #[test]
    fn joins_current_calls_and_expands_configured_tokens() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("dispatch.cpp");
        let database = directory.path().join("graph.db");
        std::fs::write(
            &source,
            concat!(
                "void Run(int){} void Run(float){}\n",
                "void Test(){Run(1); Run(2.f);}\nint value=VALUE;\n"
            ),
        )?;
        let mut session = Session::new(database.clone(), directory.path().into());
        session.execute(Action::Index("demo".into(), source.clone(), None))?;
        let search = json!({"op":"search","name":"Run","label":"demo","mode":"declarations"});
        for value in [42, 43] {
            let report =
                ucg::unit::analyze(&database, "demo", &source, &[format!("-DVALUE={value}")])?;
            assert_eq!(report["status"], "complete");
            let result = session.handle(&search)?;
            let calls = result["graph"]["incoming"].as_array().context("calls")?;
            assert_eq!(calls.len(), 2);
            let first = &result["rows"][calls[0].as_u64().unwrap() as usize];
            let second = &result["rows"][calls[1].as_u64().unwrap() as usize];
            let expansion = session.handle(&json!({
                "op":"expand","generation":result["generation"],"id":0
            }))?;
            if value == 42 {
                assert_eq!(first["resolution"], "static", "{first} {}", report["calls"]);
                assert_ne!(first["clang"]["start"], second["clang"]["start"]);
                assert!(expansion["lines"].to_string().contains("42"));
            } else {
                assert!(first["clang"].is_null());
                assert!(expansion["configuration"].is_null());
                assert!(expansion["lines"].to_string().contains("VALUE"));
            }
        }
        Ok(())
    }

    /// Use the bundled preprocessor and distinguish unexpanded source from emitted tokens.
    #[test]
    fn expands_local_macros() -> Result<()> {
        let result = ucg::semantic::expand_lines(
            "example.cpp",
            "#define STEP(x) x + 1\nint x=STEP(3);",
            2,
            2,
        )?;
        assert_eq!(result["success"], true);
        assert_eq!(result["lines"][0]["text"], "int x = 3 + 1 ;");
        Ok(())
    }

    /// Renaming and removal affect only the index, never project files.
    #[test]
    fn manages_labels_and_source_pairs() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let database = root.join("test.db");
        let source = root.join("Test.cpp");
        std::fs::write(&source, "void Example(){}")?;
        std::fs::write(root.join("Test.h"), "// header")?;
        let mut session = Session::new(database.clone(), root.into());
        session.execute(Action::Index("before".into(), root.into(), None))?;
        let renamed = session.handle(&json!({"op":"rename","database":database,
            "label":"before","replacement":"after"}))?;
        assert!(renamed["labels"][0]["checked"].is_number());
        let search = session.handle(&json!({"op":"search","mode":"declarations",
            "label":"after","name":"Example"}))?;
        let pair =
            session.handle(&json!({"op":"pair","generation":search["generation"],"id":0}))?;
        assert!(
            pair["row"]["path"]
                .as_str()
                .context("path")?
                .ends_with("Test.h")
        );
        let mut removal = json!({"op":"remove","label":"after","database":database});
        assert!(session.handle(&removal).is_err());
        removal["confirm"] = json!("after");
        assert_eq!(session.handle(&removal)?["labels"], json!([]));
        assert!(source.exists());
        Ok(())
    }

    /// Verify both directions and persistent history on an actual index.
    #[test]
    fn navigates_and_remembers_without_reusing_old_handles() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let directory = temporary.path();
        let source = directory.join("Graph.cpp");
        std::fs::write(
            &source,
            "struct Widget{int Text;};\nvoid Leaf(){}\nvoid Middle(){Leaf();}\nvoid Start(){Middle();}",
        )?;
        let database = directory.join("graph.db");
        let mut session = Session::new(database.clone(), directory.into());
        session.execute(Action::Index("demo".into(), source, None))?;
        let query = json!({"op":"search","name":"Middle","label":"demo","mode":"declarations"});
        let result = session.handle(&query)?;
        assert_eq!(result["graph"]["incoming"], json!([1]), "{result}");
        assert_eq!(result["graph"]["outgoing"], json!([2]), "{result}");
        assert_eq!(result["rows"][2]["name"], "Leaf");
        session.handle(&query)?;
        assert!(
            session
                .handle(&json!({"op":"preview","generation":1,"id":0}))
                .is_err()
        );
        let mut next = Session::new(database, directory.into());
        assert_eq!(next.history()?.len(), 1);
        next.handle(&json!({"op":"clear"}))?;
        assert!(next.history()?.is_empty());
        let field = next.handle(
            &json!({"op":"search","name":"Widget::Text","label":"demo","mode":"declarations"}),
        )?;
        assert_eq!(field["count"], 1);
        assert!(field["graph"].is_null());
        assert_eq!(
            editor_url("code", "C:/My #/A.cpp", 9)?,
            "vscode://file/C:/My%20%23/A.cpp:9"
        );
        assert!(editor_url("cmd", "C:/x", 1).is_err());
        assert_eq!(
            editor_arguments("rider", "C:/My #/A.cpp", 9)?,
            ["--line", "9", "C:/My #/A.cpp"]
        );
        assert_eq!(
            editor_arguments("code", "C:/My #/A.cpp", 9)?,
            ["--goto", "C:/My #/A.cpp:9"]
        );
        assert_eq!(
            editor_arguments("visual", "C:/My #/A.cpp", 9)?[3],
            "Edit.Goto 9"
        );
        assert!(editor_arguments("cmd", "C:/A.cpp", 9).is_err());
        Ok(())
    }
}

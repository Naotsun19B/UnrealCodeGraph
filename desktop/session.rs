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
    pub(super) fn active(&self, idle: Duration) -> bool {
        !self.closed
            && (self.last.elapsed() < idle
                || self
                    .worker
                    .as_ref()
                    .is_some_and(|_| self.last.elapsed() < idle * 4))
    }

    /// Derive a private history file from the workspace path.
    fn history_path(&self) -> PathBuf {
        let key = blake3::hash(self.database.to_string_lossy().as_bytes());
        self.directory
            .join(format!("history-{}.json", key.to_hex()))
    }

    /// Missing history is normal for new databases.
    fn history(&self) -> Result<Vec<Value>> {
        let path = self.history_path();
        if !path.try_exists()? {
            return Ok(Vec::new());
        }
        Ok(serde_json::from_slice(&std::fs::read(path)?)?)
    }

    /// Save distinct queries with their original comparison target.
    fn remember(&self, item: Value) -> Result<Vec<Value>> {
        let mut entries = self.history()?;
        entries.retain(|entry| entry != &item);
        entries.insert(0, item);
        entries.truncate(HISTORY_LIMIT);
        std::fs::write(self.history_path(), serde_json::to_vec(&entries)?)?;
        Ok(entries)
    }

    /// Run short read operations synchronously on the loopback thread.
    fn execute(&self, action: Action) -> Result<Update> {
        let (sender, _receiver) = mpsc::channel();
        model::run(&self.database, action, &self.cancel, &sender)
    }

    /// List available labels and return the workspace identity.
    fn roots(&self, selected: &str) -> Result<Value> {
        let Update::Roots(labels, _) = self.execute(Action::Open)? else {
            bail!("missing roots")
        };
        Ok(
            json!({"labels":labels,"selected":selected,"database":self.database,"history":self.history()?}),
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
                Ok(Update::Roots(_, selected)) => {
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

        if operation == THEME {
            let theme = text(THEME);
            ensure!(THEMES.contains(&theme), "preference");
            std::fs::write(self.directory.join(THEME_FILE), theme).context("preference")?;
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
            "init" => self.roots(""),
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
            "preview" | "editor" => {
                ensure!(command["generation"] == self.generation, "changedResults");
                let fact = self
                    .facts
                    .get(command["id"].as_u64().context("id")? as usize)
                    .context("result")?;
                let source = model::preview(fact)?;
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

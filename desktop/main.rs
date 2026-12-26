//! Windows desktop browser for trusted UnrealCodeGraph indexes.
#![windows_subsystem = "windows"]

mod model;
mod native;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use anyhow::{Context, Result, ensure};
use clap::Parser;
use serde_json::Value;
use windows_sys::Win32::UI::WindowsAndMessaging as wm;

use ucg::index::Scope;

use model::{Action, Update};
use native::{Event, Surface, Window};

/// Native dialog commands. Reserve IDs 1 and 2 for standard dialog navigation.
#[derive(Clone, Copy)]
enum Id {
    /// Product heading.
    Title = 100,
    /// Current database path.
    Database,
    /// Open an existing database.
    Open,
    /// Workspace label.
    ScopeTitle,
    /// Primary snapshot.
    Label,
    /// Update the selected snapshot.
    Refresh,
    /// Source path to add.
    Input,
    /// Choose a source.
    Browse,
    /// New label name.
    NewLabel,
    /// Start indexing.
    Add,
    /// Qualified suffix.
    Query,
    /// Search or comparison mode.
    Mode,
    /// Comparison label.
    Against,
    /// Run a query.
    Search,
    /// Result count.
    ResultTitle,
    /// Matched declarations.
    Results,
    /// Current source location.
    SourceTitle,
    /// Selectable path.
    Location,
    /// Numbered source excerpt.
    Source,
    /// Status and errors.
    Status,
    /// Cancel an in-flight refresh.
    Cancel,
    /// Current root description.
    Details,
    /// New root heading.
    AddTitle,
    /// Explain path entry.
    InputTitle,

    /// Explain label entry.
    LabelTitle,

    /// Copy the selected location.
    Copy,

    /// Scrollable workspace path.
    RootPath,

    /// Exit the message loop.
    Close,
}

/// Launch with an optional CLI-compatible database path.
#[derive(Parser)]
struct Options {
    /// SQLite database shared with ucg.
    #[arg(long)]
    db: Option<PathBuf>,
}

/// The UI thread owns all controls and applies complete worker results in order.
struct Browser {
    /// Current workspace database.
    database: PathBuf,

    /// Native controls and fonts.
    surface: Surface,

    /// Known labels for the active database.
    roots: Vec<Value>,

    /// Matches displayed in list order.
    results: Vec<Value>,

    /// One command may be outstanding at a time.
    pending: Option<Receiver<Update>>,

    /// Abort the transaction at the next indexing checkpoint.
    cancel: Arc<AtomicBool>,

    /// Keep the message loop alive until cancellation has completed.
    is_closing: bool,
}

impl Browser {
    /// Initialize native controls before displaying the window.
    fn new(database: PathBuf) -> Result<Self> {
        let surface = Surface::new()?;
        for (id, text) in [
            (Id::Title, "UnrealCodeGraph"),
            (Id::Database, ""),
            (Id::ScopeTitle, "検索対象"),
            (Id::AddTitle, "索引を追加"),
            (Id::InputTitle, "プロジェクト・ソース・フォルダー"),
            (Id::LabelTitle, "ラベル"),
            (Id::Details, ""),
            (Id::ResultTitle, "検索結果"),
            (Id::SourceTitle, "ソース"),
            (Id::Status, ""),
        ] {
            surface.add(id, "STATIC", text, 0)?;
        }

        let edit = wm::ES_AUTOHSCROLL as u32 | wm::WS_BORDER;
        let dropdown = wm::CBS_DROPDOWNLIST as u32 | wm::WS_VSCROLL;
        surface.add(Id::Open, "BUTTON", "DB を開く", 0)?;
        surface.add(Id::Label, "COMBOBOX", "", dropdown)?;
        surface.add(Id::RootPath, "EDIT", "", edit | wm::ES_READONLY as u32)?;
        surface.add(Id::Refresh, "BUTTON", "索引を更新", 0)?;
        surface.add(Id::Input, "EDIT", "", edit)?;
        surface.add(Id::Browse, "BUTTON", "参照…", 0)?;
        surface.add(Id::NewLabel, "EDIT", "", edit)?;
        surface.add(Id::Add, "BUTTON", "追加", 0)?;
        surface.add(Id::Query, "EDIT", "", edit)?;
        surface.add(Id::Mode, "COMBOBOX", "", dropdown)?;
        surface.add(Id::Against, "COMBOBOX", "", dropdown)?;
        surface.add(Id::Search, "BUTTON", "検索", 0)?;
        surface.add(
            Id::Results,
            "LISTBOX",
            "",
            wm::WS_VSCROLL | wm::WS_HSCROLL | (wm::LBS_NOTIFY | wm::LBS_NOINTEGRALHEIGHT) as u32,
        )?;
        surface.add(Id::Location, "EDIT", "", edit | wm::ES_READONLY as u32)?;
        surface.add(
            Id::Source,
            "EDIT",
            "",
            wm::WS_VSCROLL
                | wm::WS_HSCROLL
                | (wm::ES_READONLY | wm::ES_MULTILINE | wm::ES_AUTOHSCROLL | wm::ES_AUTOVSCROLL)
                    as u32,
        )?;
        surface.add(Id::Copy, "BUTTON", "パスをコピー", 0)?;
        surface.add(Id::Cancel, "BUTTON", "中止", 0)?;
        let mode = surface.root.child(Id::Mode);
        for name in ["宣言", "呼び出し", "関連箇所", "比較"] {
            mode.append(name, true);
        }
        mode.list(wm::CB_SETCURSEL, 0);
        surface
            .root
            .child(Id::Results)
            .list(wm::LB_SETHORIZONTALEXTENT, 2400);
        let mut browser = Self {
            surface,
            database,
            roots: Vec::new(),
            results: Vec::new(),
            pending: None,
            cancel: Arc::default(),
            is_closing: false,
        };
        let (width, height) = browser.surface.size();
        browser.layout(width, height);
        browser.open();
        Ok(browser)
    }

    /// Return the widget associated with a stable command ID.
    fn control(&self, id: Id) -> Window {
        self.surface.root.child(id)
    }

    /// Leave the source pane the remaining space as the window grows.
    fn layout(&self, width: i32, height: i32) {
        let split = (width / 3).clamp(304, 460);
        let panel = split - 40;
        let body = width - split - 22;
        let place = |id, left, top, wide, high| self.surface.place(id, left, top, wide, high);
        place(Id::Title, 20, 12, 258, 40);
        place(Id::Database, 280, 20, width - 450, 26);
        place(Id::Open, width - 152, 14, 130, 33);
        place(Id::ScopeTitle, 20, 73, panel, 24);
        place(Id::Label, 20, 102, panel, 280);
        place(Id::Details, 20, 145, panel, 45);
        place(Id::RootPath, 20, 192, panel, 29);
        place(Id::Refresh, 20, 233, panel, 34);
        place(Id::AddTitle, 20, 300, panel, 26);
        place(Id::InputTitle, 20, 334, panel, 24);
        place(Id::Input, 20, 362, panel - 82, 29);
        place(Id::Browse, split - 94, 361, 74, 31);
        place(Id::LabelTitle, 20, 405, panel, 24);
        place(Id::NewLabel, 20, 432, panel - 82, 29);
        place(Id::Add, split - 94, 431, 74, 31);
        place(Id::Query, split, 70, body - 348, 32);
        place(Id::Mode, width - 360, 70, 111, 230);
        place(Id::Against, width - 239, 70, 128, 240);
        place(Id::Search, width - 102, 69, 80, 33);
        place(Id::ResultTitle, split, 119, body, 25);
        let result_height = (height / 4).clamp(108, 280);
        place(Id::Results, split, 149, body, result_height);
        let middle = 163 + result_height;
        place(Id::SourceTitle, split, middle, body, 24);
        place(Id::Location, split, middle + 28, body - 125, 27);
        place(Id::Copy, width - 138, middle + 27, 116, 29);
        place(Id::Source, split, middle + 63, body, height - middle - 123);
        place(Id::Status, 20, height - 41, width - 140, 33);
        place(Id::Cancel, width - 106, height - 46, 84, 32);
    }

    /// Do not show results belonging to a different label or query.
    fn clear(&mut self) {
        self.results.clear();
        self.control(Id::Results).list(wm::LB_RESETCONTENT, 0);
        self.control(Id::ResultTitle).set("検索結果");
        self.control(Id::SourceTitle).set("ソース");
        self.control(Id::Location).set("");
        self.control(Id::Copy).enable(false);
        self.control(Id::Source).set("");
    }

    /// Switching databases also clears labels from the previous workspace.
    fn open(&mut self) {
        self.clear();
        self.roots.clear();
        for id in [Id::Label, Id::Against] {
            self.control(id).list(wm::CB_RESETCONTENT, 0);
        }
        self.control(Id::Database)
            .set(&self.database.display().to_string());
        self.control(Id::Details).set("");
        self.control(Id::RootPath).set("");
        self.start(Action::Open);
    }

    /// Keep cancellation available while blocking conflicting operations.
    fn controls(&self) {
        let ready = self.pending.is_none();
        for id in [Id::Open, Id::Input, Id::Browse, Id::Add, Id::NewLabel] {
            self.control(id).enable(ready);
        }
        let searchable = ready && !self.roots.is_empty();
        for id in [Id::Query, Id::Refresh, Id::Search, Id::Label, Id::Mode] {
            self.control(id).enable(searchable);
        }
        self.control(Id::Against)
            .enable(searchable && self.control(Id::Mode).list(wm::CB_GETCURSEL, 0) == 3);
        self.control(Id::Cancel).enable(false);
    }

    /// Never block the UI on database reads or a full engine refresh.
    fn start(&mut self, action: Action) {
        if self.pending.is_some() {
            return;
        }
        let database = self.database.clone();
        self.cancel = Arc::default();
        let cancel = self.cancel.clone();
        let (sender, receiver) = mpsc::channel();
        self.pending = Some(receiver);
        self.controls();
        self.control(Id::Cancel)
            .enable(matches!(action, Action::Index(..)));
        self.control(Id::Status).set("処理中…");
        std::thread::spawn(move || {
            let result = model::run(&database, action, &cancel, &sender)
                .unwrap_or_else(|error| Update::Error(format!("{error:#}")));
            // If the UI has closed there is no remaining recipient.
            let _ = sender.send(result);
        });
    }

    /// Describe the selected snapshot and show the current root.
    fn selected(&self) -> Option<&Value> {
        self.roots
            .get(self.control(Id::Label).list(wm::CB_GETCURSEL, 0))
    }

    /// Show a starting point even for a new, empty workspace.
    fn describe(&self) {
        if let Some(root) = self.selected() {
            self.control(Id::Details).set(&format!(
                "{} ファイル   ·   Clang 解析 {} 件",
                root["files"], root["units"]
            ));
            self.control(Id::RootPath).set(field(root, "root"));
            self.control(Id::Status)
                .set("シンボル名または Type::Method を入力し、Enter で検索");
            self.control(Id::Query).focus();
        } else {
            self.control(Id::Details)
                .set("プロジェクトまたはプラグインを追加してください。");
            self.control(Id::Status)
                .set("参照から .uproject や .uplugin を選択するか、フォルダーのパスとラベルを入力");
        }
    }

    /// Apply progress and completion events in submission order.
    fn receive(&mut self) {
        while let Some(channel) = &self.pending {
            let update = match channel.try_recv() {
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Update::Error("処理が中断されました".into()),
                Ok(Update::Progress(text)) => {
                    self.control(Id::Status).set(&text);
                    continue;
                }
                Ok(update) => update,
            };
            self.pending = None;
            match update {
                Update::Roots(roots, selected) => {
                    let preferred = if selected.is_empty() {
                        self.control(Id::Label).text()
                    } else {
                        selected
                    };
                    self.clear();
                    self.roots = roots;
                    for id in [Id::Label, Id::Against] {
                        let combo = self.control(id);
                        combo.list(wm::CB_RESETCONTENT, 0);
                        for root in &self.roots {
                            combo.append(field(root, "label"), true);
                        }
                        let position = self
                            .roots
                            .iter()
                            .position(|root| root["label"] == preferred)
                            .unwrap_or(0);
                        let index = if matches!(id, Id::Against) && self.roots.len() > 1 {
                            (position + 1) % self.roots.len()
                        } else {
                            position
                        };
                        combo.list(wm::CB_SETCURSEL, index);
                    }
                    self.controls();
                    self.describe();
                }
                Update::Matches(status, results) => {
                    self.clear();
                    self.results = results;
                    let list = self.control(Id::Results);
                    for fact in &self.results {
                        let path = std::path::Path::new(field(fact, "path"));
                        let file = path.file_name().unwrap_or_default().to_string_lossy();
                        let warning = if fact["stale"] == true {
                            "[変更あり] "
                        } else {
                            ""
                        };
                        list.append(
                            &format!(
                                "{warning}{}    {}    {}    {}  L{}",
                                field(fact, "origin"),
                                field(fact, "name"),
                                field(fact, "kind"),
                                file,
                                fact["line"]
                            ),
                            false,
                        );
                    }
                    self.control(Id::ResultTitle)
                        .set(&format!("検索結果    {} 件", self.results.len()));
                    self.control(Id::Status).set(&status);
                    if !self.results.is_empty() {
                        list.list(wm::LB_SETCURSEL, 0);
                        self.preview();
                    }
                    self.controls();
                    self.control(Id::Query).focus();
                }
                Update::Error(message) => {
                    self.controls();
                    self.control(Id::Status).set(&message);
                    self.control(Id::Source).set(&message);
                }
                Update::Progress(_) => {}
            }
        }
    }

    /// Render the selected candidate with recovery and line information.
    fn preview(&self) {
        let selected = self.control(Id::Results).list(wm::LB_GETCURSEL, 0);
        if let Some(fact) = self.results.get(selected) {
            let recovered = if fact["local_recovery"] == true || fact["recovered"] == true {
                "  ·  構文回復あり"
            } else {
                ""
            };
            self.control(Id::SourceTitle).set(&format!(
                "{}   ·   L{}   {}   {}{recovered}",
                field(fact, "name"),
                fact["line"],
                field(fact, "access"),
                field(fact, "module")
            ));
            self.control(Id::Location).set(field(fact, "path"));
            self.control(Id::Copy).enable(true);
            self.control(Id::Source)
                .show_excerpt(&model::preview(fact).unwrap_or_else(|error| format!("{error:#}")));
        }
    }

    /// Convert user input to a bounded query or comparison.
    fn search(&mut self) -> Result<()> {
        let name = self.control(Id::Query).text().trim().to_owned();
        let label = self.control(Id::Label).text();
        ensure!(
            !label.is_empty() && !name.is_empty(),
            "検索対象とシンボル名を指定してください"
        );
        let mode = self.control(Id::Mode).list(wm::CB_GETCURSEL, 0);
        let action = match mode {
            3 => Action::Compare(label, self.control(Id::Against).text(), name),
            2 => Action::Search(label, name, Scope::Related),
            1 => Action::Search(label, name, Scope::Calls),
            _ => Action::Search(label, name, Scope::Declarations),
        };
        self.clear();
        self.start(action);
        Ok(())
    }

    /// Process explicit user commands. Never index a path just by opening a database.
    fn command(&mut self, id: usize, code: u32) -> Result<()> {
        if id == Id::Close as usize || id == Id::Cancel as usize {
            self.is_closing |= id == Id::Close as usize;
            self.cancel.store(true, Ordering::Relaxed);
            self.control(Id::Status).set("処理の終了を待っています…");
            return Ok(());
        }

        if self.pending.is_some() {
            return Ok(());
        }
        let root = self.surface.root;
        if id == Id::Open as usize {
            if let Some(path) = root.pick("SQLite\0*.db;*.sqlite;*.sqlite3\0All\0*.*\0") {
                self.database = path;
                self.open();
            }
        } else if id == Id::Browse as usize {
            if let Some(path) =
                root.pick("Unreal / C++\0*.uproject;*.uplugin;*.cpp;*.hpp;*.h\0All\0*.*\0")
            {
                self.control(Id::Input).set(&path.display().to_string());
                self.control(Id::NewLabel)
                    .set(&path.file_stem().unwrap_or_default().to_string_lossy());
            }
        } else if id == Id::Add as usize {
            let input = self.control(Id::Input).text();
            let label = self.control(Id::NewLabel).text().trim().to_owned();
            let path = PathBuf::from(input.trim().trim_matches('"'));
            ensure!(path.exists(), "ファイルまたはフォルダーを指定してください");
            ensure!(
                !self.roots.iter().any(|root| root["label"] == label),
                "使用中のラベルです"
            );
            self.start(Action::Index(label, path, None));
        } else if id == Id::Refresh as usize {
            let selected = self.selected().context("索引を選択してください")?;
            self.start(Action::Index(
                field(selected, "label").into(),
                field(selected, "root").into(),
                selected["engine"].as_str().map(str::to_owned),
            ));
        } else if id == Id::Copy as usize {
            self.control(Id::Location).copy_text();
            self.control(Id::Status).set("ソースのパスをコピーしました");
        } else if id == Id::Search as usize {
            self.search()?;
        } else if id == Id::Results as usize && code == wm::LBN_SELCHANGE {
            self.preview();
        } else if [Id::Label, Id::Mode, Id::Against]
            .iter()
            .any(|entry| *entry as usize == id)
            && code == wm::CBN_SELCHANGE
        {
            self.clear();
            self.controls();
            self.describe();
        }
        Ok(())
    }

    /// Finish background transactions before closing the native window.
    fn run(&mut self) {
        self.surface.root.show();
        loop {
            let result = match self.surface.next() {
                Event::Control(id, code) => self.command(id, code),
                Event::Resize(width, height) => {
                    self.layout(width, height);
                    Ok(())
                }
                Event::Search => self.search(),
                Event::Tick => {
                    self.receive();
                    Ok(())
                }
                Event::Close => break,
            };
            if let Err(error) = result {
                self.control(Id::Status).set(&error.to_string());
            }
            if self.is_closing && self.pending.is_none() {
                break;
            }
        }
    }
}

/// A missing optional display field occupies no space in a row.
fn field<'a>(fact: &'a Value, key: &str) -> &'a str {
    fact[key].as_str().unwrap_or_default()
}

/// Place the default user database outside the portable installation.
fn launch() -> Result<()> {
    let database = match Options::try_parse()?.db {
        Some(path) => path,
        None => {
            let directory = PathBuf::from(std::env::var_os("USERPROFILE").context("USERPROFILE")?)
                .join(".unrealcodegraph");
            std::fs::create_dir_all(&directory)?;
            directory.join("workspace.db")
        }
    };
    Browser::new(database)?.run();
    Ok(())
}

/// Report startup failures in the desktop session.
fn main() {
    if let Err(message) = launch() {
        native::error(&format!("{message:#}"));
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    /// Bound the wait in case a worker fails to notify its window.
    fn finish(browser: &mut Browser) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while browser.pending.is_some() {
            assert!(Instant::now() < deadline);
            browser.receive();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Exercise native controls without showing a window on the developer's desktop.
    #[test]
    fn indexes_and_browses_an_existing_workspace() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("表示テスト.cpp");
        std::fs::write(&path, "void Render();\nvoid Draw(){Render();}")?;
        let mut browser = Browser::new(directory.path().join("demo.db"))?;
        assert!(browser.control(Id::Source).has_layout());
        let pane = browser.control(Id::Source);
        pane.show_excerpt(&format!(
            "{}> target\r\n{}",
            " before\r\n".repeat(12),
            " after\r\n".repeat(50)
        ));
        assert_eq!(pane.first_line(), 9);
        pane.show_excerpt("> start");
        assert_eq!(pane.first_line(), 0);
        finish(&mut browser);
        browser.control(Id::Input).set(path.to_str().unwrap());
        browser.control(Id::NewLabel).set("sample");
        browser.command(Id::Add as usize, 0)?;
        finish(&mut browser);
        assert_eq!(browser.control(Id::Label).text(), "sample");
        browser.control(Id::Query).set("Render");
        browser.search()?;
        finish(&mut browser);
        assert!(
            browser
                .control(Id::Location)
                .text()
                .ends_with("表示テスト.cpp")
        );
        assert!(browser.control(Id::Source).text().contains(">     1"));
        browser.control(Id::Mode).list(wm::CB_SETCURSEL, 1);
        browser.search()?;
        finish(&mut browser);
        assert!(browser.control(Id::Source).text().contains(">     2"));
        Ok(())
    }
}

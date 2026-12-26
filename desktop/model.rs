//! Workspace commands independent of the browser transport.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use anyhow::{Context, Result, ensure};
use serde_json::Value;

use ucg::index::{self, Scope, maintenance};

/// Context lines on each side of a match.
const CONTEXT: usize = 12;

/// UI operations never accept compiler options or execute project code.
pub(super) enum Action {
    /// Load known roots.
    Open,

    /// Index a new source or refresh its existing label.
    Index(String, PathBuf, Option<String>),

    /// Look up a qualified suffix in one scope.
    Search(String, String, Scope),

    /// Compare declarations across two snapshots.
    Compare(String, String, String),
}

/// Messages cross the worker boundary without passing window handles.
pub(super) enum Update {
    /// Current indexing checkpoint.
    Progress(String),

    /// Available roots and optional selection.
    Roots(Vec<Value>, String),

    /// Search summary with original evidence.
    Matches(String, Vec<Value>),

    /// Operation could not be completed.
    Error(String),
}

/// Run work on a background thread and retain cancellation at transaction checkpoints.
pub(super) fn run(
    database: &Path,
    action: Action,
    cancel: &AtomicBool,
    updates: &Sender<Update>,
) -> Result<Update> {
    let selected = match action {
        Action::Open if !database.exists() => return Ok(Update::Roots(Vec::new(), String::new())),
        Action::Open => String::new(),
        Action::Index(label, source, engine) => {
            ensure!(!label.is_empty(), "ラベルを入力してください");
            index::refresh_with(
                database,
                &label,
                &source,
                engine.as_deref(),
                false,
                |phase, done, total| {
                    ensure!(!cancel.load(Ordering::Relaxed), "索引の更新を中止しました");
                    if done % 100 == 0 || done == total {
                        updates.send(Update::Progress(format!("{phase}    {done} / {total}")))?;
                    }
                    Ok(())
                },
            )?;
            label
        }
        Action::Search(label, name, scope) => {
            let connection = index::reader(database)?;
            let snapshot = connection.unchecked_transaction()?;
            let symbol = if scope == Scope::Calls {
                name.rsplit("::").next().unwrap_or(&name)
            } else {
                &name
            };
            let interactive = match scope {
                Scope::Calls => Scope::GraphCalls,
                Scope::Declarations => Scope::GraphDeclarations,
                other => other,
            };
            let lookup = index::lookup_scope(&snapshot, &label, symbol, interactive)?;
            let mut status = match lookup["status"].as_str() {
                Some("truncated") => "先頭 8 件を表示中。修飾名で絞り込めます",
                Some("stale") => "変更されたファイルがあります。索引を更新してください",
                Some("multiple") => "複数の候補があります",
                Some("candidate") => "構文上の候補",
                _ => "この範囲で一致する候補がありません",
            }
            .to_owned();
            if scope == Scope::Calls {
                status.push_str("  ·  呼び出しは名前のみで照合");
            }
            return Ok(Update::Matches(status, rows(&lookup)?));
        }
        Action::Compare(left, right, name) => {
            ensure!(
                !right.is_empty() && left != right,
                "異なる比較先を選んでください"
            );
            let connection = index::reader(database)?;
            let snapshot = connection.unchecked_transaction()?;
            let comparison = index::compare_evidence(
                index::lookup_scope(&snapshot, &left, &name, Scope::Declarations)?,
                index::lookup_scope(&snapshot, &right, &name, Scope::Declarations)?,
            );
            let mut matches = rows(&comparison["before"])?;
            matches.extend(rows(&comparison["after"])?);
            let changes = comparison["changes"].as_array().map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            });
            let status = match changes {
                Some(fields) if fields.is_empty() => "比較対象の宣言項目に差分なし".to_owned(),
                Some(fields) => format!("変更項目    {fields}"),
                None => "比較未確定。両方の原文を確認してください".to_owned(),
            };
            return Ok(Update::Matches(status, matches));
        }
    };
    let list = maintenance::list(database)?;
    Ok(Update::Roots(
        list["labels"]
            .as_array()
            .context("invalid label list")?
            .clone(),
        selected,
    ))
}

/// Extract the bounded match list without treating missing data as a negative result.
fn rows(lookup: &Value) -> Result<Vec<Value>> {
    Ok(lookup["matches"]
        .as_array()
        .context("missing search results")?
        .clone())
}

/// Show only the exact indexed file version and keep original line numbers.
pub(super) fn preview(fact: &Value) -> Result<String> {
    let path = fact["path"].as_str().context("missing path")?;
    let line = fact["line"].as_u64().context("missing line")? as usize;
    let source = std::fs::read_to_string(path)?;
    ensure!(
        fact["hash"] == blake3::hash(source.as_bytes()).to_hex().as_str(),
        "索引作成後に内容が変わりました。索引を更新してください。"
    );
    let start = line.saturating_sub(CONTEXT + 1);
    let mut display = String::new();
    for (offset, text) in source
        .lines()
        .enumerate()
        .skip(start)
        .take(line + CONTEXT - start)
    {
        let marker = if offset + 1 == line { ">" } else { " " };
        display.push_str(&format!("{marker} {:5}  {text}\r\n", offset + 1));
    }
    Ok(display)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    /// The GUI must keep overloads, spelling-only calls and stale sources distinct.
    #[test]
    fn searches_compares_and_refuses_changed_source() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let database = temporary.path().join("code.db");
        let (sender, _receiver) = channel();
        let cancel = AtomicBool::new(false);
        let execute = |action| run(&database, action, &cancel, &sender);
        for (label, parameter) in [("old", "int"), ("next", "double")] {
            let file = temporary.path().join(format!("{label}.cpp"));
            std::fs::write(
                &file,
                format!("void Send({parameter});\nvoid Run(){{Send(1);}}"),
            )?;
            execute(Action::Index(label.into(), file, None))?;
        }
        let Update::Matches(status, facts) =
            execute(Action::Compare("old".into(), "next".into(), "Send".into()))?
        else {
            panic!("expected comparison")
        };
        assert_eq!(facts.len(), 2);
        assert!(status.contains("parameters"));
        assert!(preview(&facts[0])?.contains("Send(int)"));
        let Update::Matches(status, calls) = execute(Action::Search(
            "old".into(),
            "Type::Send".into(),
            Scope::Calls,
        ))?
        else {
            panic!("expected calls")
        };
        assert!(status.contains("名前のみ"));
        assert_eq!(calls[0]["line"], 2);
        std::fs::write(temporary.path().join("old.cpp"), "void Other();")?;
        assert!(preview(&facts[0]).is_err());
        Ok(())
    }
}

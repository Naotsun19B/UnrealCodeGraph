//! Small, ordered investigation batches spanning several labels in one SQLite snapshot.

use std::str::FromStr;

use anyhow::{Result, ensure};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use ucg::index::{self, Scope};

/// Bound both the schema and the cost of one investigation.
pub(super) const MAX_ITEMS: usize = 12;

/// The detailed query retains complete spellings for exceptionally long declarations.
const MAX_CHARS: usize = 512;

/// One symbol investigation, with mutually exclusive comparison and caller modes.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Item {
    /// Primary source label.
    label: String,

    /// Exact name or qualified suffix.
    name: String,

    /// Optional second source label for comparison.
    against: Option<String>,

    /// Search for syntactic call sites instead of declarations.
    #[serde(default, rename = "calls")]
    is_call_search: bool,
}

impl FromStr for Item {
    type Err = serde_json::Error;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        serde_json::from_str(input)
    }
}

/// Reject malformed batches before any lookup.
pub(super) fn is_valid(items: &[Item]) -> bool {
    (1..=MAX_ITEMS).contains(&items.len())
        && items.iter().all(|item| {
            !item.label.trim().is_empty()
                && !item.name.trim().is_empty()
                && item
                    .against
                    .as_ref()
                    .is_none_or(|label| !item.is_call_search && !label.trim().is_empty())
        })
}

/// Preserve coordinates, ambiguity and verification flags while sharing paths across items.
fn summarize(lookup: &Value, files: &mut Vec<String>) -> Value {
    let mut evidence = Vec::new();
    let mut fallback = super::needs_source(lookup);
    for fact in lookup["matches"].as_array().into_iter().flatten() {
        let path = fact["path"].as_str().unwrap_or_default();
        let file = files
            .iter()
            .position(|entry| entry == path)
            .unwrap_or_else(|| {
                files.push(path.to_owned());
                files.len() - 1
            });
        let mut row = json!({"file":file,"line":fact["line"],"kind":fact["kind"]});
        for key in [
            "macro",
            "name",
            "access",
            "return",
            "parameters",
            "qualifiers",
            "attributes",
            "conditions",
            "caller",
            "template",
            "bases",
            "module",
            "stale",
            "recovered",
            "local_recovery",
        ] {
            let value = &fact[key];
            if value.is_null()
                || value == ""
                || (value == false && key != "local_recovery")
                || value.as_array().is_some_and(Vec::is_empty)
            {
                continue;
            }
            if value.to_string().chars().count() > MAX_CHARS {
                row[key] = json!({"truncated":true});
                fallback = true;
            } else {
                row[key] = value.clone();
            }
        }
        if fact["origin"] != lookup["label"] {
            row["origin"] = fact["origin"].clone();
        }
        evidence.push(row);
    }
    json!({"label":lookup["label"],"status":lookup["status"],"fallback":fallback,
        "matches":evidence})
}

/// A missing label or inconclusive result remains visible alongside successful siblings.
pub(super) fn batch(connection: &Connection, items: &[Item]) -> Result<Value> {
    ensure!(is_valid(items), "invalid inspection items");
    let mut files = Vec::new();
    let mut results = Vec::new();
    for item in items {
        let scope = if item.is_call_search {
            Scope::Calls
        } else {
            Scope::Declarations
        };
        // Member calls are stored as written, often without a type qualifier.
        let name = if item.is_call_search {
            item.name
                .rsplit("::")
                .next()
                .filter(|part| !part.is_empty())
                .unwrap_or(&item.name)
        } else {
            &item.name
        };
        let before = index::lookup_scope(connection, &item.label, name, scope)?;
        let Some(label) = &item.against else {
            let mut summary = summarize(&before, &mut files);
            if item.is_call_search {
                summary["matching"] = json!("spelling_only");
                summary["fallback"] = json!(true);
            }
            results.push(summary);
            continue;
        };
        let after = index::lookup_scope(connection, label, &item.name, scope)?;
        let comparison = index::compare_evidence(before, after);
        let left = summarize(&comparison["before"], &mut files);
        let right = summarize(&comparison["after"], &mut files);
        let needs_source = left["fallback"] == true
            || right["fallback"] == true
            || comparison["changes"].is_null();
        results.push(
            json!({"before":left,"after":right,"changes":comparison["changes"],
            "fallback":needs_source}),
        );
    }
    let needs_source = results.iter().any(|result| result["fallback"] == true);
    Ok(json!({"basis":"syntax","files":files,"results":results,"fallback":needs_source}))
}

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

    /// Request bounded, verified original call or definition spans.
    #[serde(default, rename = "source")]
    wants_source: bool,

    /// Emit portable citations only on explicit request.
    #[serde(default, rename = "link")]
    wants_link: bool,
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
                && (!item.name.starts_with("ucg:")
                    || (item.against.is_none()
                        && !item.is_call_search
                        && ucg::links::parse(&item.label, &item.name).is_ok()))
                && !(item.wants_link && item.against.is_some())
                && item
                    .against
                    .as_ref()
                    .is_none_or(|label| !item.is_call_search && !label.trim().is_empty())
        })
}

/// Return the requested original span. Never use stale or unbounded file content.
fn verified_span(fact: &Value, wants_source: bool) -> Option<String> {
    if fact["stale"] != false
        || !(fact["kind"] == "function" || wants_source && fact["kind"] == "call")
    {
        return None;
    }
    let start = usize::try_from(fact["start"].as_u64()?).ok()?;
    let field = if wants_source && fact["definition"] == true {
        "body_end"
    } else {
        "end"
    };
    let end = usize::try_from(fact[field].as_u64()?).ok()?;
    if end.checked_sub(start)? > MAX_CHARS {
        return None;
    }
    let source = std::fs::read_to_string(fact["path"].as_str()?).ok()?;
    if blake3::hash(source.as_bytes()).to_hex().as_str() != fact["hash"].as_str()? {
        return None;
    }

    let spelling = source.get(start..end)?;
    (!spelling.is_empty() && spelling.len() <= MAX_CHARS).then(|| spelling.to_owned())
}

/// Avoid sending the same signature twice while retaining explicit names and warnings.
fn compact_signature(row: &mut Value, fact: &Value, is_multiple: bool) {
    let Some(fields) = row.as_object_mut() else {
        return;
    };
    if fact["kind"] != "function" {
        return;
    }
    if is_multiple {
        let Some(source) = verified_span(fact, false) else {
            return;
        };
        fields.insert("source".into(), json!(source));
    } else {
        let (Some(result), Some(parameters), Some(qualifiers), Some(name)) = (
            fact["return"].as_str(),
            fact["parameters"].as_str(),
            fact["qualifiers"].as_str(),
            fact["name"].as_str(),
        ) else {
            return;
        };
        let signature = format!("{result} {name}{parameters} {qualifiers}");
        if signature.len() > MAX_CHARS {
            return;
        }
        fields.insert("signature".into(), json!(signature.trim()));
        fields.remove("name");
    }
    for key in ["return", "parameters", "qualifiers"] {
        fields.remove(key);
    }
}

/// Preserve coordinates, ambiguity and verification flags while sharing paths across items.
fn summarize(lookup: &Value, files: &mut Vec<String>, brief: bool, wants_source: bool) -> Value {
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
            "deprecated_setter",
            "api_macro",
            "owner_api_macro",
            "name",
            "access",
            "return",
            "parameters",
            "qualifiers",
            "attributes",
            "conditions",
            "caller",
            "receiver_type",
            "clang",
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
        if fact["kind"] == "function" {
            row["definition"] = fact["definition"].clone();
        }
        if fact["kind"] == "call" {
            row["resolution"] = fact["resolution"].clone();
            fallback |= fact["resolution"] != "static";
        }
        if fact["origin"] != lookup["label"] {
            row["origin"] = fact["origin"].clone();
        }
        if wants_source && let Some(source) = verified_span(fact, true) {
            row["source"] = json!(source);
            if brief && let Some(fields) = row.as_object_mut() {
                for key in ["return", "parameters", "qualifiers"] {
                    fields.remove(key);
                }
            }
        } else if brief {
            compact_signature(&mut row, fact, lookup["status"] == "multiple");
        }
        evidence.push(row);
    }
    json!({"label":lookup["label"],"status":lookup["status"],"fallback":fallback,
        "matches":evidence})
}

/// A missing label or inconclusive result remains visible alongside successful siblings.
pub(super) fn batch(connection: &Connection, items: &[Item], brief: bool) -> Result<Value> {
    ensure!(is_valid(items), "invalid inspection items");
    let mut files = Vec::new();
    let mut results = Vec::new();
    for item in items {
        let reference = item
            .name
            .starts_with("ucg:")
            .then(|| ucg::links::parse(&item.label, &item.name))
            .transpose()?;
        let name = reference
            .as_ref()
            .map_or(item.name.as_str(), |link| link.name.as_str());
        let is_call_search =
            item.is_call_search || reference.as_ref().is_some_and(|link| link.is_call_search);
        let scope = if is_call_search {
            Scope::InspectCalls
        } else {
            Scope::GraphDeclarations
        };
        let before = index::lookup_scope(connection, &item.label, name, scope)?;
        let Some(label) = &item.against else {
            let facts = before["matches"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            let mut position = None;
            if let Some((hash, line, column)) =
                reference.as_ref().and_then(|link| link.pin.as_ref())
            {
                let mut matches = facts.iter().enumerate().filter(|(_, fact)| {
                    fact["hash"] == hash.as_str()
                        && fact["line"] == *line
                        && fact["column"] == *column
                        && fact["stale"] == false
                });
                position = matches.next().map(|(index, _)| index);
                if position.is_none() || matches.next().is_some() {
                    results.push(json!({"label":item.label,"status":"missing_reference",
                        "fallback":true,"matches":[]}));
                    continue;
                }
            }
            let mut summary = summarize(&before, &mut files, brief, item.wants_source);
            if let Some(index) = position {
                summary["linked_match"] = json!(index);
            }
            if item.wants_link {
                for (index, fact) in facts.iter().enumerate() {
                    if let Some(link) = ucg::links::format(&item.label, name, is_call_search, fact)
                    {
                        summary["matches"][index]["link"] = json!(link);
                    }
                }
            }
            if is_call_search {
                // A spelling search cannot establish that these sites call this definition.
                // Supply a separate, bounded candidate only when the request opts into source.
                if item.wants_source {
                    let declarations = index::lookup_scope(
                        connection,
                        &item.label,
                        name,
                        Scope::GraphDeclarations,
                    )?;
                    let candidate = &declarations["matches"][0];
                    if declarations["status"] == "candidate"
                        && candidate["definition"] == true
                        && candidate["local_recovery"] != true
                    {
                        let mut evidence = summarize(&declarations, &mut files, brief, true);
                        if evidence["matches"][0]["source"].is_string() {
                            summary["definition_candidate"] = evidence["matches"][0].take();
                        }
                    }
                }
                if summary["matches"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|row| row["clang"].is_object())
                {
                    summary["matching"] = json!("spelling_with_clang");
                } else {
                    summary["matching"] = json!("spelling_only");
                }
                summary["fallback"] = json!(true);
            }
            results.push(summary);
            continue;
        };
        let after = index::lookup_scope(connection, label, &item.name, scope)?;
        let comparison = index::compare_evidence(before, after);
        let left = summarize(&comparison["before"], &mut files, brief, item.wants_source);
        let right = summarize(&comparison["after"], &mut files, brief, item.wants_source);
        let needs_source = left["fallback"] == true
            || right["fallback"] == true
            || comparison["changes"].is_null();
        results.push(
            json!({"before":left,"after":right,"changes":comparison["changes"],
            "fallback":needs_source}),
        );
    }
    let needs_source = results.iter().any(|result| result["fallback"] == true);
    let mut reply = json!({"basis":"syntax","results":results,"fallback":needs_source});
    if brief && let Some(root) = common_root(&files) {
        reply["file_root"] = json!(root);
        reply["files"] = json!(
            files
                .iter()
                .map(|file| &file[root.len()..])
                .collect::<Vec<_>>()
        );
    } else {
        reply["files"] = json!(files);
    }
    Ok(reply)
}

/// Share a directory only when the saved bytes exceed the extra JSON field.
fn common_root(files: &[String]) -> Option<&str> {
    let first = files.first()?;
    first
        .rmatch_indices('/')
        .map(|(offset, _)| &first[..=offset])
        .find(|root| {
            root.len() * files.len().saturating_sub(1) > 16
                && files.iter().all(|file| file.starts_with(root))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A late smart-pointer call must outrank repeated calls on a different class.
    #[test]
    fn revalidates_semantic_matches_outside_the_syntax_sample() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("sample.cpp");
        let header = directory.path().join("demo.h");
        let database = directory.path().join("test.db");
        std::fs::write(&header, "struct Job { void Run(); };")?;
        let noise = "pointer->Run();".repeat(24);
        std::fs::write(
            &path,
            format!(
                "#include \"demo.h\"\nstruct Other {{ void Run(); }};
             struct Pointer {{ Job* operator->(); }};
             void Noise(Other* pointer) {{ {noise} }}
             void Test(Pointer pointer) {{ pointer->Run(); }}"
            ),
        )?;
        index::refresh(&database, "demo", &path, None)?;
        let connection = index::reader(&database)?;
        let query = || index::lookup_scope(&connection, "demo", "Job::Run", Scope::InspectCalls);
        assert!(
            query()?["matches"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["caller"] == "Noise")
        );
        let report = ucg::unit::analyze(&database, "demo", &path, &[])?;
        assert_eq!(report["status"], "complete");
        let result = query()?;
        assert_eq!(result["status"], "truncated");
        assert_eq!(result["matches"][0]["clang"]["name"], "Job::Run");
        assert_eq!(result["matches"][0]["resolution"], "static");
        assert_eq!(result["matches"][0]["caller"], "Test");
        std::fs::write(header, "struct Job { virtual void Run(); };")?;
        assert!(
            query()?["matches"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["clang"].is_null())
        );
        Ok(())
    }

    /// Repetition of an unrelated spelling must not hide an explicit qualifier.
    #[test]
    fn prioritizes_qualified_calls_without_claiming_resolution() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("sample.cpp");
        let database = directory.path().join("test.db");
        let noise = "other.Run();".repeat(30);
        std::fs::write(
            &path,
            format!(
                "namespace Lab {{ struct Job {{ static void Run(); }}; }}
             using Lab::Job;
             struct Other {{ void Run(); }};
             void Test(Other other, Other* task) {{
                 {noise} Lab::Job::Run(); Job::Run(); task->Run(); Job worker; worker.Run();
             }}"
            ),
        )?;
        index::refresh(&database, "demo", &path, None)?;
        let connection = index::reader(&database)?;
        let item = Item {
            name: "Lab::Job::Run".into(),
            label: "demo".into(),
            against: None,
            is_call_search: true,
            wants_source: false,
            wants_link: false,
        };
        let output = batch(&connection, &[item], true)?;
        let result = &output["results"][0];
        assert_eq!(result["status"], "truncated");
        assert_eq!(result["fallback"], true);
        assert_eq!(result["matching"], "spelling_only");
        let rows = result["matches"].as_array().unwrap();
        assert_eq!(rows.len(), 8);
        assert_eq!(rows[0]["name"], "Lab::Job::Run");
        assert_eq!(rows[1]["name"], "Job::Run");
        assert_eq!(rows[2]["name"], "worker.Run");
        assert_eq!(rows[2]["receiver_type"], "Job");
        assert!(rows.iter().any(|row| row["name"] == "task->Run"));
        assert!(rows.iter().any(|row| row["name"] == "other.Run"));
        assert!(rows.iter().all(|row| row["resolution"] != "static"));
        Ok(())
    }

    /// Paths with similar directory names must round trip exactly.
    #[test]
    fn shares_only_complete_directory_components() {
        let files = [
            "D:/projects/shared/a/input.h",
            "D:/projects/shared/ab/input.h",
        ]
        .map(String::from);
        assert_eq!(common_root(&files), Some("D:/projects/shared/"));
        assert_eq!(common_root(&files[..1]), None);
    }

    /// A request for original text must never include a neighbor or an edited body.
    #[test]
    fn includes_only_verified_requested_source() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("check.cpp");
        let database = directory.path().join("test.db");
        let body = "int Result(){return 42;}";
        std::fs::write(&path, format!("{body} int Caller(){{return Result();}}"))?;
        index::refresh(&database, "demo", &path, None)?;
        let connection = index::reader(&database)?;
        let items = [false, true].map(|is_call_search| Item {
            label: "demo".into(),
            name: "Result".into(),
            against: None,
            is_call_search,
            wants_source: true,
            wants_link: false,
        });
        let result = batch(&connection, &items, true)?;
        assert_eq!(result["results"][0]["matches"][0]["source"], body);
        assert_eq!(result["results"][1]["matches"][0]["source"], "Result()");
        assert_eq!(result["results"][1]["definition_candidate"]["source"], body);
        assert_eq!(result["results"][1]["fallback"], true);
        std::fs::write(&path, "int Result(){return 10;}")?;
        let stale = batch(&connection, &items, true)?;
        assert_eq!(stale["fallback"], true);
        assert!(stale["results"][0]["matches"][0].get("source").is_none());
        assert!(stale["results"][1].get("definition_candidate").is_none());
        Ok(())
    }

    /// Limit broad matches without mistaking a sample for complete coverage.
    #[test]
    fn bounds_declarations_and_calls_without_losing_truncation() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("common.cpp");
        let database = directory.path().join("test.db");
        let source = (0..12)
            .map(|index| {
                format!("namespace Part{index} {{ void Run(); void Test(){{ Run(); }} }}\n")
            })
            .collect::<String>();
        std::fs::write(&path, source)?;
        index::refresh(&database, "demo", &path, None)?;
        let connection = index::reader(&database)?;
        let items = [false, true].map(|is_call_search| Item {
            name: "Run".into(),
            label: "demo".into(),
            against: None,
            is_call_search,
            wants_source: false,
            wants_link: false,
        });
        let output = batch(&connection, &items, true)?;
        for position in 0..2 {
            let result = &output["results"][position];
            assert_eq!(result["status"], "truncated");
            assert_eq!(result["fallback"], true);
            assert_eq!(result["matches"].as_array().unwrap().len(), 8);
        }
        Ok(())
    }

    /// Compact evidence must keep both overloads and never read changed source into replies.
    #[test]
    fn brief_overloads_retain_the_original_spelling_and_warning() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("input.h");
        let database = directory.path().join("test.db");
        std::fs::write(&path, "int send(int); int send(double); void run();")?;
        index::refresh(&database, "sample", &path, None)?;
        let connection = index::reader(&database)?;
        let items = ["send", "run"].map(|name| Item {
            name: name.to_owned(),
            label: "sample".to_owned(),
            against: None,
            is_call_search: false,
            wants_source: false,
            wants_link: false,
        });
        let output = batch(&connection, &items, true)?;
        let results = &output["results"];
        assert_eq!(results[0]["fallback"], true);
        assert_eq!(results[0]["matches"][1]["source"], "int send(double)");
        assert_eq!(results[1]["matches"][0]["signature"], "void run()");
        std::fs::write(&path, "void changed();")?;
        let stale = batch(&connection, &items, true)?;
        assert_eq!(stale["results"][0]["status"], "stale");
        assert!(stale["results"][0]["matches"][0].get("source").is_none());
        Ok(())
    }
}

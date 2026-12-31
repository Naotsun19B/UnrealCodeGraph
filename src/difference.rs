//! Compare direct indexed neighbors without depending on the current source text.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::identity::{self, Relation};
use crate::index::{self, Scope};

/// Endpoints grouped by spelling to keep unmatched overloads out of definite changes.
type Groups = BTreeMap<String, Vec<Value>>;

/// Bound work on heavily reused names such as Tick.
const NEIGHBOR_LIMIT: usize = 256;

/// One side of the comparison.
#[derive(Default)]
struct Neighborhood {
    /// Analysis coverage and sampling warnings.
    header: Value,

    /// Root declarations.
    symbols: Groups,

    /// Functions containing incoming sites.
    callers: Groups,

    /// Targets inside the definition.
    callees: Groups,

    /// Direct inheritance edges, including direction.
    related: Groups,
}

/// Fetch both sides inside the caller's read transaction.
pub fn compare(connection: &Connection, left: &str, right: &str, name: &str) -> Result<Value> {
    let before = collect(connection, left, name)?;
    let after = collect(connection, right, name)?;
    let mut symbol = classify(&before.symbols, &after.symbols);
    let status = match (before.symbols.is_empty(), after.symbols.is_empty()) {
        (true, true) => "not_found",
        (true, false) => "not_found_on_left",
        (false, true) => "not_found_on_right",
        _ if symbol["common"][0].is_null() => "candidates",
        _ => "common",
    };
    symbol["status"] = json!(status);
    symbol["path_changed"] = json!(
        symbol["common"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|pair| pair["path_changed"] == true)
    );
    Ok(
        json!({"name":name,"left":before.header,"right":after.header,
        "mode_mismatch":before.header["mode"]!=after.header["mode"],"symbol":symbol,
        "callers":classify(&before.callers,&after.callers),
        "callees":classify(&before.callees,&after.callees),
        "related":classify(&before.related,&after.related)}),
    )
}

/// Expose enough detail for manual review without returning entire syntax facts.
fn describe(fact: &Value) -> Value {
    json!({"name":fact["name"],"path":fact["path"],"line":fact["line"],
        "parameters":fact["parameters"],"qualifiers":fact["qualifiers"]})
}

/// Require a one-to-one pairing in both directions.
fn classify(before: &Groups, after: &Groups) -> Value {
    let mut common = Vec::new();
    let mut added = Vec::new();
    let mut missing = Vec::new();
    let mut candidates = Vec::new();
    for name in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
        let left = before.get(name).map(Vec::as_slice).unwrap_or_default();
        let right = after.get(name).map(Vec::as_slice).unwrap_or_default();
        let mut paired = BTreeSet::new();
        let matches = |first: &Value, second: &Value| {
            identity::relation(&identity::key(first), &identity::key(second)) == Relation::Confirmed
        };
        for fact in left {
            let mut options = right
                .iter()
                .enumerate()
                .filter(|(_, other)| matches(fact, other));
            if let Some((position, other)) = options.next()
                && options.next().is_none()
                && left.iter().filter(|item| matches(item, other)).count() == 1
            {
                paired.insert(position);
                let mut pair = describe(other);
                pair["before_path"] = fact["path"].clone();
                pair["before_line"] = fact["line"].clone();
                pair["path_changed"] = json!(fact["path"] != other["path"]);
                common.push(pair);
            } else if right.is_empty() && left.len() == 1 && matches(fact, fact) {
                missing.push(describe(fact));
            } else {
                let mut candidate = describe(fact);
                candidate["side"] = json!("left");
                candidates.push(candidate);
            }
        }
        for (position, fact) in right.iter().enumerate() {
            if paired.contains(&position) {
                continue;
            }
            if left.is_empty() && right.len() == 1 && matches(fact, fact) {
                added.push(describe(fact));
            } else {
                let mut candidate = describe(fact);
                candidate["side"] = json!("right");
                candidates.push(candidate);
            }
        }
    }
    json!({"common":common,"added":added,"not_found_on_right":missing,"candidates":candidates})
}

/// Prefer the definition over a matching forward declaration.
fn declarations(
    connection: &Connection,
    label: &str,
    name: &str,
    has_limit: &mut bool,
) -> Result<Vec<Value>> {
    let lookup = index::lookup_bounded(
        connection,
        label,
        name,
        Scope::GraphDeclarations,
        NEIGHBOR_LIMIT,
    )?;
    *has_limit |= lookup["status"] == "truncated";
    let mut facts = lookup["matches"].as_array().cloned().unwrap_or_default();
    if facts.iter().any(|fact| fact["name"] == name) {
        facts.retain(|fact| fact["name"] == name);
    }
    let definitions: Vec<_> = facts
        .iter()
        .filter(|fact| fact["definition"] == true)
        .map(identity::key)
        .collect();
    facts.retain(|fact| {
        fact["definition"] == true
            || !definitions
                .iter()
                .any(|key| identity::relation(key, &identity::key(fact)) == Relation::Confirmed)
    });
    Ok(facts)
}

/// Collect distinct neighbors, not call counts. Unknown signatures remain candidates.
fn endpoints(
    connection: &Connection,
    label: &str,
    names: &BTreeSet<String>,
    has_limit: &mut bool,
) -> Result<Groups> {
    let mut groups = Groups::new();
    for name in names {
        let facts = declarations(connection, label, name, has_limit)?;
        if let [fact] = facts.as_slice() {
            groups.insert(fact["name"].as_str().unwrap_or(name).to_owned(), facts);
        } else {
            groups.insert(name.clone(), vec![json!({"name":name})]);
        }
    }
    Ok(groups)
}

/// Restrict outgoing calls to this definition's byte range.
fn outgoing(connection: &Connection, fact: &Value, names: &mut BTreeSet<String>) -> Result<()> {
    let filter = if index::is_compact(connection)? {
        "file_id=(SELECT id FROM files WHERE label=?1 AND path=?2)"
    } else {
        "path=?2"
    };
    let mut statement = connection.prepare(&format!(
        "SELECT name,data FROM facts
        WHERE label=?1 AND {filter} AND kind='call' AND json_extract(data,'$.caller')=?3
        AND json_extract(data,'$.start') BETWEEN ?4 AND ?5"
    ))?;
    let mut rows = statement.query(params![
        fact["origin"].as_str(),
        fact["path"].as_str(),
        fact["name"].as_str(),
        fact["start"].as_i64(),
        fact["body_end"].as_i64()
    ])?;
    let mut sites = Vec::new();
    while let Some(row) = rows.next()? {
        let mut call: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
        call["name"] = json!(row.get::<_, String>(0)?);
        call["kind"] = json!("call");
        for field in ["origin", "path", "stale"] {
            call[field] = fact[field].clone();
        }
        sites.push(call);
    }
    crate::unit::evidence::annotate(connection, &mut sites)?;
    for site in sites {
        if site["resolution"] == "static"
            && let Some(target) = site["clang"]["name"].as_str()
        {
            names.insert(target.to_owned());
            continue;
        }
        let spelling = site["name"].as_str().unwrap_or_default();
        if let Some(receiver) = site["receiver_type"].as_str()
            && let Some((_, member)) = spelling
                .rsplit_once("->")
                .or_else(|| spelling.rsplit_once('.'))
        {
            names.insert(format!("{receiver}::{member}"));
        } else {
            names.insert(spelling.to_owned());
        }
    }
    Ok(())
}

/// Derive inheritance from the indexed derived facts in both directions.
fn inheritance(
    connection: &Connection,
    label: &str,
    fact: &Value,
    groups: &mut Groups,
    has_limit: &mut bool,
) -> Result<()> {
    let name = fact["name"].as_str().unwrap_or_default();
    let lookup = index::lookup_bounded(
        connection,
        label,
        name.rsplit("::").next().unwrap_or(name),
        Scope::Related,
        NEIGHBOR_LIMIT,
    )?;
    *has_limit |= lookup["status"] == "truncated";
    for edge in lookup["matches"].as_array().into_iter().flatten() {
        if edge["kind"] == "derived"
            && let Some(derived) = edge["derived"].as_str()
        {
            let key = format!("derived: {derived}");
            groups.insert(
                key.clone(),
                vec![json!({"name":key,"kind":"type","path":edge["path"]})],
            );
        }
    }
    let filter = if index::is_compact(connection)? {
        "file_id=(SELECT id FROM files WHERE label=?1 AND path=?2)"
    } else {
        "path=?2"
    };
    let mut statement = connection.prepare(&format!(
        "SELECT DISTINCT name FROM facts
        WHERE label=?1 AND {filter} AND kind='derived' AND json_extract(data,'$.derived')=?3"
    ))?;
    let mut rows = statement.query(params![
        fact["origin"].as_str(),
        fact["path"].as_str(),
        name
    ])?;
    while let Some(row) = rows.next()? {
        let key = format!("base: {}", row.get::<_, String>(0)?);
        groups.insert(
            key.clone(),
            vec![json!({"name":key,"kind":"type","path":fact["path"]})],
        );
    }
    Ok(())
}

/// A resolved caller identity alone says nothing about the object receiving its call.
fn incoming_relation(call: &Value, caller: &str, spelling: &str) -> Relation {
    if call["resolution"] == "static" {
        return if call["clang"]["name"] == spelling {
            Relation::Confirmed
        } else {
            Relation::Missing
        };
    }
    let target = call["name"]
        .as_str()
        .unwrap_or_default()
        .trim_start_matches("::");
    let caller_scope = caller.rsplit_once("::").map(|(scope, _)| scope);
    let owner = spelling.rsplit_once("::").map(|(scope, _)| scope);
    if let Some((object, _)) = target.rsplit_once("->").or_else(|| target.rsplit_once('.')) {
        let receiver = if object == "this" {
            caller_scope
        } else {
            call["receiver_type"].as_str()
        };
        let Some(receiver) = receiver else {
            return Relation::Candidate;
        };
        let Some(owner) = owner else {
            return Relation::Missing;
        };
        return if owner == receiver || owner.ends_with(&format!("::{receiver}")) {
            Relation::Confirmed
        } else {
            Relation::Missing
        };
    }
    if target.contains("::") {
        return if target == spelling || spelling.ends_with(&format!("::{target}")) {
            Relation::Confirmed
        } else {
            Relation::Missing
        };
    }
    if owner.is_some() && owner != caller_scope {
        return Relation::Candidate;
    }
    Relation::Confirmed
}

/// A syntax-only edge is evidence of a spelling, not proof of a runtime target.
fn collect(connection: &Connection, label: &str, name: &str) -> Result<Neighborhood> {
    let mut side = Neighborhood::default();
    let mut has_limit = false;
    let facts = declarations(connection, label, name, &mut has_limit)?;
    let has_clang = facts.iter().any(|fact| fact["semantic_key"].is_string());
    let mut incoming = BTreeSet::new();
    let mut uncertain = BTreeSet::new();
    let mut targets = BTreeSet::new();
    let mut searched = BTreeSet::new();
    for fact in facts {
        let spelling = fact["name"].as_str().unwrap_or(name);
        if fact["kind"] == "type" {
            inheritance(connection, label, &fact, &mut side.related, &mut has_limit)?;
        }
        if fact["definition"] == true {
            outgoing(connection, &fact, &mut targets)?;
        }
        if fact["kind"] == "function" && searched.insert(spelling.to_owned()) {
            let lookup = index::lookup_bounded(
                connection,
                label,
                spelling,
                Scope::InspectCalls,
                NEIGHBOR_LIMIT,
            )?;
            has_limit |= lookup["status"] == "truncated";
            for call in lookup["matches"].as_array().into_iter().flatten() {
                let Some(caller) = call["caller"].as_str().filter(|value| !value.is_empty()) else {
                    continue;
                };
                match incoming_relation(call, caller, spelling) {
                    Relation::Confirmed => {
                        incoming.insert(caller.to_owned());
                    }
                    Relation::Candidate => {
                        uncertain.insert(caller.to_owned());
                    }
                    Relation::Missing => {}
                }
            }
        }
        side.symbols
            .entry(spelling.to_owned())
            .or_default()
            .push(fact);
    }
    side.callers = endpoints(connection, label, &incoming, &mut has_limit)?;
    // Omit the signature so classification cannot promote a spelling-only edge.
    for caller in uncertain.difference(&incoming) {
        side.callers
            .entry(caller.clone())
            .or_insert_with(|| vec![json!({"name":caller})]);
    }
    side.callees = endpoints(connection, label, &targets, &mut has_limit)?;
    let has_fallback = has_limit
        || !has_clang
        || [&side.symbols, &side.callers, &side.callees]
            .iter()
            .flat_map(|group| group.values().flatten())
            .any(|fact| fact["semantic_key"].is_null());
    side.header = json!({"label":label,"mode":if has_clang{"clang"}else{"tree-sitter"},
        "fallback":has_fallback,"truncated":has_limit});
    Ok(side)
}

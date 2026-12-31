//! Path-independent fingerprints for links and snapshot comparisons.
use serde_json::Value;

/// Quality of the available evidence.
#[derive(PartialEq, Eq)]
pub(crate) enum Relation {
    /// Both identities represent the same declaration.
    Confirmed,

    /// Same spelling without a unique signature match.
    Candidate,

    /// No matching qualified name.
    Missing,
}

/// Avoid exporting source fragments or translation unit paths in portable links.
fn digest(value: &Value) -> String {
    blake3::hash(value.to_string().as_bytes()).to_string()
}

/// Keep the syntax signature even when semantic evidence exists on only one side.
pub(crate) fn key(fact: &Value) -> String {
    let name = digest(&fact["name"]);
    let signature = match fact["kind"].as_str() {
        Some("function") if fact["parameters"].is_string() => digest(&serde_json::json!([
            fact["parameters"],
            fact["qualifiers"],
            fact["template"]
        ])),
        Some("type") => digest(&fact["kind"]),
        _ => String::new(),
    };
    format!(
        "{name}.{signature}.{}",
        fact["semantic_key"].as_str().unwrap_or_default()
    )
}

/// Prefer USR and canonical type when both declarations have reliable Clang evidence.
pub(crate) fn relation(left: &str, right: &str) -> Relation {
    let mut left = left.split('.');
    let mut right = right.split('.');
    if left.next() != right.next() {
        return Relation::Missing;
    }

    let signature = left.next().unwrap_or_default();
    let other = right.next().unwrap_or_default();
    let semantic = left.next().unwrap_or_default();
    let alternative = right.next().unwrap_or_default();
    let is_equal = if !semantic.is_empty() && !alternative.is_empty() {
        semantic == alternative
    } else {
        !signature.is_empty() && signature == other
    };
    if is_equal {
        Relation::Confirmed
    } else {
        Relation::Candidate
    }
}

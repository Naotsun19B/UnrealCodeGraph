//! Portable symbol references. Parsing a reference must never select a different database.
use std::collections::BTreeMap;
use std::fmt::Write;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use crate::identity::{self, Relation};

/// Versioned symbol scheme.
const PREFIX: &str = "ucg://v1/symbol?";

/// Limit parsing costs before percent decoding.
const MAX_LENGTH: usize = 8192;

/// Search within the caller's existing scope and optionally verify a specific position.
pub struct Reference {
    /// Search spelling.
    pub name: String,

    /// Select the call-site search.
    pub is_call_search: bool,

    /// File content and one-based coordinates.
    pub pin: Option<(String, u64, u64)>,

    /// Optional fingerprint bound to the original coordinates.
    identity: Option<String>,
}

/// Decode the UTF-8 form syntax emitted by browser search parameters.
fn decode(field: &str) -> Result<String> {
    let mut bytes = Vec::new();
    let mut input = field.bytes();
    while let Some(byte) = input.next() {
        bytes.push(match byte {
            b'+' => b' ',
            b'%' => {
                let mut digit = || {
                    input
                        .next()
                        .and_then(|byte| char::from(byte).to_digit(16))
                        .context("escape")
                };
                (digit()? * 16 + digit()?) as u8
            }
            _ => byte,
        });
    }
    let value = String::from_utf8(bytes)?;
    ensure!(
        !value.trim().is_empty() && !value.chars().any(char::is_control),
        "invalid value"
    );
    Ok(value)
}

/// Escape separators and non-ASCII characters for Markdown links.
fn encode(value: &str) -> String {
    let mut output = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            output.push(char::from(byte));
        } else {
            write!(output, "%{byte:02X}").expect("String accepts arbitrary UTF-8");
        }
    }
    output
}

/// Accept only declaration and call references for the explicitly supplied label.
pub fn parse(label: &str, link: &str) -> Result<Reference> {
    ensure!(
        link.len() <= MAX_LENGTH && !link.contains('#'),
        "invalid link"
    );
    let mut fields = BTreeMap::new();
    for pair in link.strip_prefix(PREFIX).context("symbol link")?.split('&') {
        let (key, value) = pair.split_once('=').context("field")?;
        ensure!(
            fields.insert(key, decode(value)?).is_none(),
            "duplicate field"
        );
    }
    ensure!(
        fields.remove("label").as_deref() == Some(label),
        "label mismatch"
    );
    let name = fields.remove("name").context("name")?;
    ensure!(!name.contains(['/', '\\']), "invalid symbol");
    let is_call_search = match fields.remove("mode").as_deref() {
        Some("declarations") => false,
        Some("calls") => true,
        _ => anyhow::bail!("unsupported link mode"),
    };
    let pin = if let Some(hash) = fields.remove("hash") {
        let line = fields.remove("line").context("line")?.parse::<u64>()?;
        let column = fields.remove("column").context("column")?.parse::<u64>()?;
        ensure!(
            hash.len() == blake3::OUT_LEN * 2
                && hash
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
                && line > 0
                && column > 0,
            "invalid position"
        );
        Some((hash, line, column))
    } else {
        None
    };
    let identity = if let Some(token) = fields.remove("identity") {
        ensure!(pin.is_some() && !is_call_search, "invalid identity");
        let (key, checksum) = token.rsplit_once('.').context("identity")?;
        (binding(&pin, key) == checksum).then(|| key.to_owned())
    } else {
        None
    };
    ensure!(fields.is_empty(), "unknown field");
    Ok(Reference {
        name,
        is_call_search,
        pin,
        identity,
    })
}

/// Attach coordinates only for fresh matches.
pub fn format(label: &str, name: &str, is_call_search: bool, fact: &Value) -> Option<String> {
    if fact["stale"] != false || name.contains(['/', '\\']) {
        return None;
    }
    let mode = if is_call_search {
        "calls"
    } else {
        "declarations"
    };
    let mut link = format!(
        "{PREFIX}label={}&name={}&mode={mode}&hash={}&line={}&column={}",
        encode(label),
        encode(name),
        fact["hash"].as_str()?,
        fact["line"].as_u64()?,
        fact["column"].as_u64()?
    );
    if !is_call_search && matches!(fact["kind"].as_str(), Some("function" | "type")) {
        let mut key = identity::key(fact);
        if let Some(is_definition) = fact["definition"].as_bool() {
            key.push_str(if is_definition { ".def" } else { ".decl" });
        }
        let pin = Some((
            fact["hash"].as_str()?.to_owned(),
            fact["line"].as_u64()?,
            fact["column"].as_u64()?,
        ));
        link.push_str(&format!("&identity={key}.{}", binding(&pin, &key)));
    }
    (link.len() <= MAX_LENGTH).then_some(link)
}

/// Detect inconsistent edits to a pin. This checksum is not authentication.
fn binding(pin: &Option<(String, u64, u64)>, key: &str) -> String {
    blake3::hash(json!([pin, key]).to_string().as_bytes()).to_string()
}

/// Resolve against the same ordered result set the user sees.
pub fn resolve(reference: &Reference, facts: &[Value], is_truncated: bool) -> Value {
    let Some((hash, line, column)) = &reference.pin else {
        return Value::Null;
    };
    let mut positions = facts.iter().enumerate().filter(|(_, fact)| {
        fact["hash"] == hash.as_str()
            && fact["line"] == *line
            && fact["column"] == *column
            && fact["stale"] == false
    });
    if let Some((index, _)) = positions.next()
        && positions.next().is_none()
    {
        return json!({"resolution":"exact","linked_match":index});
    }

    if let Some(key) = &reference.identity {
        let candidates: Vec<_> = facts
            .iter()
            .enumerate()
            .filter_map(|(index, fact)| {
                let relation = identity::relation(key, &identity::key(fact));
                (relation != Relation::Missing && fact["stale"] == false)
                    .then_some((index, relation))
            })
            .collect();
        // Earlier fingerprints had no destination role. Infer it only from a unique match.
        let role = match key.split('.').nth(3) {
            Some("def") => Some(true),
            Some("decl") => Some(false),
            _ => None,
        };
        let mut confirmed = candidates.iter().filter(|(index, relation)| {
            *relation == Relation::Confirmed
                && role.is_none_or(|expected| facts[*index]["definition"] == expected)
        });
        if !is_truncated
            && let Some((index, _)) = confirmed.next()
            && confirmed.next().is_none()
        {
            let destination = facts[*index]["definition"].as_bool();
            // Never choose among overloads or duplicate definitions of the same role.
            if candidates.iter().all(|(other, _)| {
                other == index
                    || destination.is_some_and(|value| facts[*other]["definition"] == !value)
            }) {
                return json!({"resolution":"moved","linked_match":index});
            }
        }
        if !candidates.is_empty() || is_truncated {
            return json!({"resolution":"candidates","fallback":true});
        }
    }
    json!({"resolution":"not_found","status":"missing_reference","fallback":true,"matches":[]})
}

//! Static reachability within one verified translation unit.

use std::collections::{BTreeMap, VecDeque};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

/// Accept an unambiguous qualified name or an explicit local declaration ID.
fn endpoints(declarations: &[Value], selector: &str) -> Vec<usize> {
    declarations
        .iter()
        .enumerate()
        .filter_map(|(index, symbol)| {
            (symbol["name"] == selector || selector == format!("#{index}")).then_some(index)
        })
        .collect()
}

/// Follow static edges only. This does not imply a runtime target or value flow.
pub fn path(report: &Value, from: &str, to: &str) -> Result<Value> {
    if report["status"] != "complete" {
        return Ok(
            json!({"status":report["status"],"reason":"no complete analysis","fallback":true}),
        );
    }

    let declarations = report["declarations"]
        .as_array()
        .context("missing declarations")?;
    let sources = endpoints(declarations, from);
    let destinations = endpoints(declarations, to);
    let ([start], [goal]) = (sources.as_slice(), destinations.as_slice()) else {
        return Ok(
            json!({"status":"unverified","reason":"missing or ambiguous endpoint",
            "from":sources,"to":destinations,"fallback":true}),
        );
    };
    let mut adjacent = vec![Vec::new(); declarations.len()];
    let mut unresolved = 0;
    for edge in report["calls"].as_array().context("missing calls")? {
        let Some(caller) = edge["caller"].as_u64() else {
            continue;
        };
        let Some(target) = edge["target"].as_u64() else {
            unresolved += 1;
            continue;
        };
        ensure!(
            caller < declarations.len() as u64 && target < declarations.len() as u64,
            "invalid call ID"
        );
        if edge["resolution"] == "static" {
            adjacent[caller as usize].push((target as usize, edge));
        }
    }

    let mut queue = VecDeque::from([*start]);
    let mut parents = BTreeMap::new();
    while let Some(current) = queue.pop_front() {
        if current == *goal {
            break;
        }
        for &(next, edge) in &adjacent[current] {
            if next != *start
                && let std::collections::btree_map::Entry::Vacant(slot) = parents.entry(next)
            {
                slot.insert((current, edge));
                queue.push_back(next);
            }
        }
    }

    let mut steps = Vec::new();
    let mut current = *goal;
    while current != *start {
        let Some(&(previous, edge)) = parents.get(&current) else {
            return Ok(
                json!({"status":"not_found_in_scope","unresolved":unresolved,"fallback":true}),
            );
        };
        steps.push(
            json!({"from":declarations[previous]["name"],"to":declarations[current]["name"],
            "call":edge,"destination":declarations[current]["location"]}),
        );
        current = previous;
    }
    steps.reverse();
    Ok(
        json!({"status":"static_path","source":report["source"],"configuration":report["configuration"],
        "steps":steps,"unresolved":unresolved,"value_flow":"unverified","runtime":"unverified","fallback":false}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_path_without_merging_overloads_or_claiming_value_flow() -> Result<()> {
        let report = json!({"status":"complete","declarations":[{"name":"entry"},{"name":"next"},
            {"name":"target"},{"name":"target"}],"calls":[
            {"caller":0,"target":1,"resolution":"static"},{"caller":1,"target":0,"resolution":"static"},
            {"caller":1,"target":2,"resolution":"static"}]});
        assert_eq!(path(&report, "entry", "target")?["fallback"], true);
        let found = path(&report, "entry", "#2")?;
        assert_eq!(found["steps"].as_array().unwrap().len(), 2);
        assert_eq!(found["value_flow"], "unverified");
        assert_eq!(
            path(&report, "entry", "#3")?["status"],
            "not_found_in_scope"
        );
        Ok(())
    }
}

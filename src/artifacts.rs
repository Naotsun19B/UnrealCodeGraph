//! Cross-check generated registrations and exported Blueprint references against a header.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use regex::Regex;
use serde_json::{Value, json};

use ucg::index::{self, Scope};

/// Require one current, reflected declaration. Generated output can predate the source.
pub(super) fn check(
    database: &Path,
    label: &str,
    name: &str,
    generated: &Path,
    blueprint: Option<&Path>,
) -> Result<Value> {
    let lookup = index::lookup_scope(&index::reader(database)?, label, name, Scope::Declarations)?;
    let mut reflected = lookup["matches"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|fact| {
            fact["kind"] == "function"
                && fact["name"] == name
                && fact["attributes"].as_array().is_some_and(|items| {
                    items.iter().any(|item| {
                        item.as_str()
                            .is_some_and(|text| text.starts_with("UFUNCTION"))
                    })
                })
        });
    let declaration = reflected
        .next()
        .context("missing reflected Type::Function declaration")?;
    ensure!(
        (lookup["status"] == "candidate" || lookup["status"] == "multiple")
            && reflected.next().is_none(),
        "expected one fresh reflected declaration"
    );
    let (owner, member) = name
        .rsplit_once("::")
        .context("expected qualified member")?;
    let header = declaration["path"].as_str().context("missing header")?;
    let module = declaration["module"].as_str().context("missing module")?;
    let generated_module = generated
        .parent()
        .filter(|parent| parent.ends_with("UHT"))
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .and_then(|name| name.to_str());
    let source = fs::read_to_string(generated)?;
    let mut includes = Vec::new();
    let mut registrations = Vec::new();
    let mut definitions = Vec::new();
    let mut links = Vec::new();
    let identifier = format!("Z_Construct_UFunction_{owner}_{member}");
    let definition = format!("DEFINE_FUNCTION({owner}::exec{member})");
    let pointer = format!("&{owner}::exec{member}}}");
    let literal = format!("\"{member}\"");
    let registration = format!("UTF8TEXT({literal})");
    let link = format!("&{identifier},{literal}");
    for (offset, line) in source.lines().enumerate() {
        let line = line.trim();
        if line.starts_with("//") || line.starts_with("/*") {
            continue;
        }
        if let Some(path) = line
            .strip_prefix("#include \"")
            .and_then(|rest| rest.strip_suffix('"'))
            && Path::new(header).ends_with(path)
        {
            includes.push(offset + 1);
        }
        let compact: String = line.split_whitespace().collect();
        if compact.starts_with(&definition) {
            definitions.push(offset + 1);
        }
        if compact.contains(&registration) && compact.contains(&pointer) {
            registrations.push(offset + 1);
        }
        if compact.contains(&link) {
            links.push(offset + 1);
        }
    }
    let has_module = !module.is_empty() && generated_module == Some(module);
    let status = if !has_module {
        "module_unverified"
    } else if includes.is_empty() {
        "header_unverified"
    } else if registrations.is_empty() && links.is_empty() {
        "no_registration_evidence"
    } else {
        "candidate"
    };
    let references = blueprint
        .map(|path| text_references(path, owner, member, module))
        .transpose()?;
    Ok(
        json!({"status":status,"name":name,"header":header,"line":declaration["line"],
        "module":module,"generated_module":generated_module,"generated":generated,
        "includes":includes,"registrations":registrations,"definitions":definitions,
        "links":links,"blueprint_text":references,"generated_freshness":"unverified",
        "runtime":"unverified","fallback":true}),
    )
}

/// Only match explicit module, owner and member names on a single exported node.
fn text_references(path: &Path, owner: &str, member: &str, module: &str) -> Result<Value> {
    ensure!(!module.is_empty(), "unknown header module");
    let text = fs::read_to_string(path)?;
    let class = owner.strip_prefix(['A', 'U']).unwrap_or(owner);
    let parent = Regex::new(&format!(
        r#"\bMemberParent=[^,]*/Script/{}\.{}['"]"#,
        regex::escape(module),
        regex::escape(class)
    ))?;
    let method = Regex::new(&format!(r#"\bMemberName="{}""#, regex::escape(member)))?;
    let lines: Vec<_> = text
        .lines()
        .enumerate()
        .filter_map(|(offset, line)| {
            let line = line.trim();
            (line.starts_with("FunctionReference=(")
                && parent.is_match(line)
                && method.is_match(line))
            .then_some(offset + 1)
        })
        .collect();
    Ok(json!({"path":path,"candidate_lines":lines,"basis":"explicit member reference"}))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Similar names and stale modules must not confirm an unrelated registration.
    #[test]
    fn verifies_owner_and_exact_name() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path();
        let directory = root.join("Demo/Public");
        fs::create_dir_all(&directory)?;
        let header = directory.join("Thing.h");
        fs::write(
            &header,
            "class UThing {\nUFUNCTION(BlueprintCallable)\nvoid Run_Task();\n};\ninline void UThing::Run_Task(){}",
        )?;
        let database = root.join("test.db");
        index::refresh(&database, "demo", &header, None)?;
        let path = root.join("Demo/UHT/Thing.gen.cpp");
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(
            &path,
            concat!(
                "#include \"Thing.h\"\n",
                "DEFINE_FUNCTION(UThing::execRun_Task)\n",
                "{ .NameUTF8=UTF8TEXT(\"Run_Task\"),.Pointer=&UThing::execRun_Task },\n",
                "{ .NameUTF8=UTF8TEXT(\"Run_Task\"),.Pointer=&UThing::execRun_TaskExtra },\n",
                "{ &Z_Construct_UFunction_UThing_Run_Task, \"Run_Task\" },\n"
            ),
        )?;
        let graph = root.join("node.txt");
        fs::write(
            &graph,
            concat!(
                "FunctionReference=(MemberParent=\"/Script/Demo.Thing\",MemberName=\"Run_Task\")\n",
                "FunctionReference=(MemberParent=\"/Script/Other.Thing\",MemberName=\"Run_Task\")\n",
                "FunctionReference=(MemberParent=\"/Script/Demo.Thing\",MemberName=\"Run_TaskExtra\")\n"
            ),
        )?;
        let verify = |file: &Path| check(&database, "demo", "UThing::Run_Task", file, Some(&graph));
        let report = verify(&path)?;
        assert_eq!(report["status"], "candidate");
        assert_eq!(report["registrations"], json!([3]));
        assert_eq!(report["definitions"], json!([2]));
        assert_eq!(report["links"], json!([5]));
        assert_eq!(report["blueprint_text"]["candidate_lines"], json!([1]));
        let unrelated = root.join("Other/UHT/Thing.gen.cpp");
        fs::create_dir_all(unrelated.parent().unwrap())?;
        fs::copy(path, &unrelated)?;
        assert_eq!(verify(&unrelated)?["status"], "module_unverified");
        fs::write(&header, "")?;
        assert!(verify(&unrelated).is_err());
        Ok(())
    }
}

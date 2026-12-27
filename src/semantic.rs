//! Validate owned Clang data before exposing direct call edges.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

#[cxx::bridge]
mod bridge {
    // SAFETY: C++ copies the data before destroying the translation unit.
    unsafe extern "C++" {
        include!("analyze.h");
        #[cxx_name = "expandLines"]
        fn expand_lines(
            path: &str,
            source: &str,
            arguments: &[String],
            first: u32,
            last: u32,
            focus: &str,
        ) -> String;
        fn precompile(header: &str, output: &str, arguments: &[String]) -> String;
        #[cxx_name = "checkImports"]
        fn check_imports(consumer: &[u8], provider: &[u8], module: &str) -> Result<String>;
        fn analyze(path: &str, source: &str, arguments: &[String], focus: &str) -> String;
    }
}

/// Preview preprocessor tokens without accepting compiler switches from the browser.
pub fn expand_lines(path: &str, source: &str, first: u32, last: u32) -> Result<Value> {
    expand_with(path, source, first, last, &[], "")
}

/// Use only preprocessing switches approved by the local analysis reader.
pub(crate) fn expand_with(
    path: &str,
    source: &str,
    first: u32,
    last: u32,
    flags: &[String],
    focus: &str,
) -> Result<Value> {
    let encoded = bridge::expand_lines(path, source, &options(flags)?, first, last, focus);
    Ok(serde_json::from_str(&encoded)?)
}

/// Compare a trusted consumer's named imports to the selected PE provider.
pub fn check_imports(consumer: &Path, provider: &Path) -> Result<Value> {
    let module = provider
        .file_name()
        .and_then(|name| name.to_str())
        .context("missing DLL name")?;
    let client_bytes = std::fs::read(consumer)?;
    let library_bytes = std::fs::read(provider)?;
    ensure!(
        client_bytes.starts_with(b"MZ") && library_bytes.starts_with(b"MZ"),
        "expected Windows binary inputs"
    );
    let mut report: Value = serde_json::from_str(&bridge::check_imports(
        &client_bytes,
        &library_bytes,
        module,
    )?)?;
    report["module"] = json!(module);
    report["abi"] = json!("unverified");
    report["status"] = json!(if report["named_imports"] == 0 && report["ordinals"] == 0 {
        "no_direct_import"
    } else if report["same_machine"] != true
        || report["missing"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    {
        "mismatch"
    } else if report["ordinals"] != 0
        || report["forwarded"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    {
        "partial"
    } else {
        "named_imports_present"
    });
    Ok(report)
}

/// Parse one local file with ordered, trusted compiler arguments.
pub fn analyze(path: &Path, arguments: &[String]) -> Result<Value> {
    focused(path, arguments, "")
}

/// Parse the actual build input while limiting emitted sites to one physical member.
pub(crate) fn focused(path: &Path, arguments: &[String], focus: &str) -> Result<Value> {
    parse(path, arguments, focus, &[])
}

/// Keep language mode and bundled builtin headers identical for producer and consumer.
fn options(arguments: &[String]) -> Result<Vec<String>> {
    let mut options = vec!["-std=c++20".to_owned()];
    let resources = std::env::current_exe()?
        .parent()
        .context("missing executable directory")?
        .join("../lib/clang/20");
    if resources.join("include").is_dir() {
        options.push(format!("-resource-dir={}", resources.display()));
    }
    options.extend_from_slice(arguments);
    Ok(options)
}

/// Build a private binary prefix using the same statically linked Clang.
pub(crate) fn precompile(header: &str, output: &str, arguments: &[String]) -> Result<Value> {
    let encoded = bridge::precompile(header, output, &options(arguments)?);
    let mut result: Value = serde_json::from_str(&encoded)?;
    result["directory"] = json!(std::env::current_dir()?);
    Ok(result)
}

/// Merge the complete prefix manifest even for lazily deserialized declarations.
pub(crate) fn parse(
    path: &Path,
    arguments: &[String],
    focus: &str,
    prefix: &[Value],
) -> Result<Value> {
    let path = std::path::absolute(path)?;
    let source = std::fs::read_to_string(&path)?;
    let options = options(arguments)?;

    let encoded = bridge::analyze(
        path.to_str().context("invalid source path")?,
        &source,
        &options,
        focus,
    );
    let mut report: Value = serde_json::from_str(&encoded)?;
    if !prefix.is_empty()
        && let Some(files) = report["files"].as_array_mut()
    {
        let mut paths = std::collections::HashMap::new();
        for file in &*files {
            paths.insert(file["path"].as_str(), &file["sha256"]);
        }
        let mut extra = Vec::new();
        for file in prefix {
            if let Some(hash) = paths.get(&file["path"].as_str()) {
                ensure!(**hash == file["sha256"], "prefix input changed");
            } else {
                extra.push(file.clone());
            }
        }
        files.extend(extra);
        // Deserialized Clang locations may use native separators for the same header.
        // Preserve the spelling in the producer's manifest for downstream identity checks.
        let spellings: std::collections::HashMap<PathBuf, String> = files
            .iter()
            .filter_map(|file| file["path"].as_str())
            .map(|path| (PathBuf::from(path), path.to_owned()))
            .collect();
        for key in ["declarations", "calls", "transfers", "diagnostics"] {
            restore_paths(&mut report[key], &spellings);
        }
    }
    validate(&mut report)?;
    report["source"] = json!(path);
    report["arguments"] = json!(options);
    report["directory"] = json!(std::env::current_dir()?);
    Ok(report)
}

/// Resolve only separator-equivalent paths, without suffix or case heuristics.
fn restore_paths(value: &mut Value, spellings: &std::collections::HashMap<PathBuf, String>) {
    match value {
        Value::Array(items) => {
            for item in items {
                restore_paths(item, spellings);
            }
        }
        Value::Object(fields) => {
            for (key, field) in fields {
                if key == "path" {
                    if let Some(original) = field
                        .as_str()
                        .and_then(|path| spellings.get(Path::new(path)))
                    {
                        *field = json!(original);
                    }
                } else {
                    restore_paths(field, spellings);
                }
            }
        }
        _ => {}
    }
}

/// Check half-open byte ranges against the original Clang buffers.
fn check_location(position: &Value, files: &[Value]) -> Result<()> {
    let path = position["path"].as_str().context("missing source path")?;
    if path.is_empty() {
        return Ok(());
    }
    let file = files
        .iter()
        .find(|file| file["path"] == path)
        .context("unknown source file")?;
    let start = position["start"].as_u64().context("invalid range start")?;
    let end = position["end"].as_u64().context("invalid range end")?;
    ensure!(
        start <= end && end <= file["size"].as_u64().context("missing size")?,
        "invalid source range"
    );
    if let Some(spelling) = position.get("spelling") {
        check_location(spelling, files)?;
    }
    Ok(())
}

/// Reject invalid identities and suppress tentative edges from Clang recovery.
fn validate(report: &mut Value) -> Result<()> {
    if report["status"] == "failed" {
        return Ok(());
    }
    let is_complete = report["status"] == "complete";
    let files = report["files"].as_array().context("missing files")?.clone();
    let declarations = report["declarations"]
        .as_array()
        .context("missing declarations")?;
    for declaration in declarations {
        check_location(&declaration["location"], &files)?;
        if let Some(definition) = declaration.get("definition") {
            check_location(definition, &files)?;
        }
    }

    let count = declarations.len() as u64;
    for transfer in report["transfers"]
        .as_array()
        .context("missing transfers")?
    {
        ensure!(
            transfer["caller"].as_u64().is_some_and(|id| id < count),
            "invalid transfer source"
        );
        check_location(&transfer["location"], &files)?;
        if let Some(call) = transfer["from"].get("call") {
            check_location(call, &files)?;
        }
    }
    if !is_complete {
        report["transfers"] = json!([]);
    }
    for call in report["calls"].as_array_mut().context("missing calls")? {
        check_location(&call["location"], &files)?;
        if let Some(arguments) = call["arguments"].as_array() {
            for argument in arguments {
                if let Some(nested) = argument.get("call") {
                    check_location(nested, &files)?;
                }
            }
        }
        if !is_complete && let Some(fields) = call.as_object_mut() {
            fields.remove("dispatch_target");
            fields.remove("indirect_candidates");
        }
        if let Some(candidates) = call["indirect_candidates"].as_array() {
            ensure!(
                candidates
                    .iter()
                    .all(|id| id.as_u64().is_some_and(|id| id < count)),
                "invalid indirect target"
            );
        }
        for key in ["caller", "target", "dispatch_target"] {
            if let Some(identifier) = call.get(key) {
                ensure!(
                    identifier.as_u64().is_some_and(|index| index < count),
                    "invalid declaration ID"
                );
            }
        }
        if !is_complete || call["target"].is_null() {
            call["arguments"] = Value::Null;
            call["target"] = Value::Null;
            call["resolution"] = json!("unresolved");
            call["reason"] = json!(if is_complete {
                "indirect or dependent call"
            } else {
                "compiler diagnostics"
            });
        } else {
            call["resolution"] = json!("static");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The test runner itself imports Windows APIs. Do not claim full ABI equivalence.
    #[test]
    fn checks_static_image_imports_and_rejects_non_pe_files() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("sample.dll");
        let executable = std::env::current_exe()?;
        std::fs::write(&path, "plain text")?;
        assert!(check_imports(&executable, &path).is_err());
        let kernel = Path::new(&std::env::var_os("SystemRoot").context("Windows root")?)
            .join("System32/kernel32.dll");
        let report = check_imports(&executable, &kernel)?;
        assert!(report["named_imports"].as_u64().unwrap() > 0);
        assert_eq!(report["missing"], json!([]));
        assert_eq!(report["abi"], "unverified");
        Ok(())
    }

    /// Qualified and final calls cannot dispatch to other overrides.
    #[test]
    fn distinguishes_explicit_dispatch_and_reference_aliases() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("aliases.cpp");
        std::fs::write(
            &path,
            concat!(
                "struct Base { virtual void run(); }; struct Child:Base{void run() final;};",
                "void test(Base& base,Child& child,int& result,int value){",
                "base.run(); base.Base::run(); child.run();",
                "int& alias=result; int& second=alias; second=value;",
                "int copy=result; int& local=copy; local=value;}"
            ),
        )?;
        let report = analyze(&path, &[])?;
        assert_eq!(report["status"], "complete");
        let calls = report["calls"].as_array().unwrap();
        assert_eq!(
            calls
                .iter()
                .map(|call| call["may_dispatch"] == true)
                .collect::<Vec<_>>(),
            [true, false, false]
        );
        assert_eq!(report["transfers"].as_array().unwrap().len(), 1);
        assert_eq!(report["transfers"][0]["to"], 2);
        assert_eq!(report["transfers"][0]["from"]["parameter"], 3);
        Ok(())
    }

    /// Writes through mutable pointers and runtime choices must not become certain edges.
    #[test]
    fn follows_fixed_pointers_and_keeps_dynamic_choices_separate() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("bindings.cpp");
        std::fs::write(
            &path,
            concat!(
                "void A(); void B(); struct Base{virtual void run();};",
                "void test(int& output,int value,bool flag,Base& object){",
                "int* const ptr=&output; int* const alias=ptr; int& ref=*alias; ref=value;",
                "int* other=&output; other=&value; *other=0;",
                "auto const pick=flag?&A:&B; pick(); auto change=&A; change=&B; change();",
                "auto const member=&Base::run; (object.*member)(); Base local; local.run();",
                "void (*const table[])()={A,B}; table[1](); table[flag]();",
                "void (*mutableTable[])()={A,B}; mutableTable[1]();}"
            ),
        )?;
        let report = analyze(&path, &[])?;
        assert_eq!(report["status"], "complete", "{report}");
        assert_eq!(report["transfers"].as_array().unwrap().len(), 1);
        assert_eq!(report["transfers"][0]["to"], 0);
        let calls = report["calls"].as_array().unwrap();
        assert_eq!(calls[0]["indirect_candidates"].as_array().unwrap().len(), 2);
        assert!(calls[0]["target"].is_null());
        assert!(calls[1]["indirect_candidates"].is_null());
        assert_eq!(calls[2]["indirect_candidates"].as_array().unwrap().len(), 1);
        assert!(calls[3]["dispatch_target"].is_number());
        assert_eq!(calls[4]["indirect_candidates"].as_array().unwrap().len(), 1);
        assert_eq!(calls[5]["indirect_candidates"].as_array().unwrap().len(), 2);
        assert!(calls[6]["indirect_candidates"].is_null());
        Ok(())
    }

    /// Validate static owners and specialization locations independently of local IDs.
    #[test]
    fn resolves_inherited_overloads_templates_and_deduced_types() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("dispatch.cpp");
        std::fs::write(
            &path,
            concat!(
                "struct Base { virtual void update(); void emit(int); };\n",
                "struct Derived : Base { using Base::emit; void emit(double);\n",
                "void update() override; };\n",
                "template<class T> T identity(T input) { return input; }\n",
                "void run(Derived& value, Base& base, void (*indirect)()) {\n",
                "auto& alias = value;\n",
                "alias.emit(1);\n",
                "alias.emit(1.25);\n",
                "base.update();\n",
                "alias.update();\n",
                "auto first = identity(4);\n",
                "auto second = identity(3.5);\n",
                "indirect();\n",
                "}\n"
            ),
        )?;
        let report = analyze(&path, &[])?;
        assert_eq!(report["status"], "complete", "{report}");
        let calls = report["calls"].as_array().unwrap();
        assert_eq!(calls.len(), 7);
        let expected = [
            ("Base::emit", 1, false),
            ("Derived::emit", 2, false),
            ("Base::update", 1, true),
            ("Derived::update", 3, true),
            ("identity", 4, false),
            ("identity", 4, false),
        ];
        let mut signatures = Vec::new();
        for (index, (name, line, is_virtual)) in expected.into_iter().enumerate() {
            let call = &calls[index];
            assert_eq!(call["location"]["line"], index + 7);
            assert_eq!(call["resolution"], "static");
            assert_eq!(call["virtual"], is_virtual);
            let target = &report["declarations"][call["target"].as_u64().unwrap() as usize];
            assert_eq!(target["name"], name);
            if name == "identity" {
                assert_eq!(target["template_origin"]["line"], 4);
                assert_eq!(target["template_arguments"][0], target["deduced_return"]);
                assert_eq!(
                    target["deduced_return"],
                    if index == 4 { "int" } else { "double" }
                );
            }
            assert_eq!(target["location"]["line"], line);
            signatures.push(&target["canonical"]);
        }
        assert_eq!(signatures[4], "int (int)");
        assert_eq!(signatures[5], "double (double)");
        assert_eq!(calls[6]["resolution"], "unresolved");
        assert!(calls[6]["target"].is_null());
        Ok(())
    }

    /// A recoverable type error invalidates even apparently direct calls in this unit.
    #[test]
    fn ambiguous_call_diagnostics_prevent_tentative_edges() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("ambiguous.cpp");
        std::fs::write(
            &path,
            "void ok(); void pick(long); void pick(double); void run(){ok(); pick(1);}",
        )?;
        let report = analyze(&path, &[])?;
        assert_eq!(report["status"], "partial");
        assert!(!report["diagnostics"].as_array().unwrap().is_empty());
        let calls = report["calls"].as_array().unwrap();
        assert!(!calls.is_empty());
        assert!(
            calls
                .iter()
                .all(|call| { call["resolution"] == "unresolved" && call["target"].is_null() })
        );
        Ok(())
    }

    #[test]
    fn distinguishes_owners_and_argument_types() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("sample.cpp");
        std::fs::write(
            &path,
            concat!(
                "struct A { static int IsEmpty(); }; struct B { static int IsEmpty(); };\n",
                "void pick(int, int); void pick(double, int);\n",
                "void invoke(){ A::IsEmpty(); B::IsEmpty(); pick(1,2); pick(1.5,2); }"
            ),
        )?;
        let mut report = analyze(&path, &[])?;
        assert_eq!(report["status"], "complete", "{report}");
        let calls = report["calls"].as_array().unwrap();
        assert_eq!(calls.len(), 4);
        let targets: Vec<_> = calls
            .iter()
            .map(|call| &report["declarations"][call["target"].as_u64().unwrap() as usize])
            .collect();
        assert_eq!(targets[0]["name"], "A::IsEmpty");
        assert_eq!(targets[1]["name"], "B::IsEmpty");
        assert_ne!(targets[2]["canonical"], targets[3]["canonical"]);
        report["calls"][0]["target"] = json!(99999);
        assert!(validate(&mut report).is_err());
        report["calls"][0]["target"] = json!(0);
        report["calls"][0]["location"]["end"] = json!(99999);
        assert!(validate(&mut report).is_err());
        Ok(())
    }

    #[test]
    fn keeps_build_conditions_separate_and_recovers_from_missing_include() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("on.cpp");
        let alternate = directory.path().join("off.cpp");
        let source = "#include \"local.h\"\nvoid invoke(){ pick(); }";
        std::fs::write(&path, source)?;
        std::fs::write(&alternate, source)?;
        let missing = analyze(&path, &[])?;
        assert_ne!(missing["status"], "complete");
        assert!(!missing["diagnostics"].as_array().unwrap().is_empty());
        std::fs::write(
            directory.path().join("local.h"),
            "#ifdef ENABLED\nvoid pick();\n#endif\n",
        )?;
        let enabled = analyze(&path, &["-DENABLED".to_owned()])?;
        assert_eq!(enabled["calls"][0]["resolution"], "static", "{enabled}");
        assert_ne!(analyze(&alternate, &[])?["status"], "complete");
        Ok(())
    }
}

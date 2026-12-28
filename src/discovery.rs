//! Read installed descriptors and generated build inputs without running UBT.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use walkdir::WalkDir;

use ucg::index::canonical;

/// Build identification supplied by installed and source-built engines.
const VERSION: &str = "Engine/Build/Build.version";

/// Match only complete path components when selecting a build target.
pub(super) fn matches_target(path: &Path, target: Option<&str>) -> bool {
    target.is_none_or(|name| path.iter().any(|part| part == name))
}

/// EngineAssociation is a version for launcher builds. Never guess a custom GUID.
fn compatible(root: &Path, association: &str) -> bool {
    let Some(build) = fs::read_to_string(root.join(VERSION))
        .ok()
        .and_then(|data| serde_json::from_str::<Value>(data.trim_start_matches('\u{feff}')).ok())
    else {
        return false;
    };
    root.join("Engine/Source").is_dir()
        && (association.is_empty()
            || association == format!("{}.{}", build["MajorVersion"], build["MinorVersion"]))
}

/// Resolve direct build inputs and UBT's generated include-only wrappers.
pub(super) fn build_input(path: &Path, engines: &BTreeSet<String>) -> Option<String> {
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else if engines.len() == 1 {
        Path::new(engines.first()?).join("Engine/Source").join(path)
    } else {
        return None;
    };
    // Obsolete response files may point to a build tree that no longer exists.
    canonical(&absolute).ok()
}

/// Only literal source includes are eligible. Clang verifies actual inclusion later.
pub(super) fn members(wrapper: &Path, engines: &BTreeSet<String>) -> Result<BTreeSet<String>> {
    let mut paths = BTreeSet::new();
    let text = fs::read_to_string(wrapper)?;
    for line in text.trim_start_matches('\u{feff}').lines() {
        let Some(include) = line
            .trim()
            .strip_prefix("#include")
            .and_then(|rest| rest.trim().strip_prefix('"'))
            .and_then(|rest| rest.strip_suffix('"'))
        else {
            continue;
        };
        let path = Path::new(include);

        let local = wrapper
            .parent()
            .context("missing wrapper directory")?
            .join(path);
        let resolved = if local.is_file() {
            Some(canonical(&local)?)
        } else {
            build_input(path, engines)
        };
        if let Some(path) = resolved {
            paths.insert(path);
        }
    }
    Ok(paths)
}

/// Collect project, plugin, installation and response candidates in stable order.
pub(super) fn discover(input: &Path, engine: Option<&Path>, target: Option<&str>) -> Result<Value> {
    configured(input, engine, target, None)
}

/// Narrow the build configuration before matching direct and unity inputs.
pub(super) fn configured(
    input: &Path,
    engine: Option<&Path>,
    target: Option<&str>,
    build_config: Option<&str>,
) -> Result<Value> {
    let source = PathBuf::from(canonical(input)?);
    let base = if source.is_dir() {
        source.as_path()
    } else {
        source.parent().context("no parent")?
    };
    let mut projects = BTreeSet::new();
    let mut plugins = BTreeSet::new();
    let mut roots = BTreeSet::new();
    let mut engines = BTreeSet::new();

    for ancestor in base.ancestors() {
        if ancestor.join(VERSION).is_file() {
            engines.insert(ancestor.to_owned());
        }
        let mut has_descriptor = false;
        for item in fs::read_dir(ancestor)? {
            let path = item?.path();
            match path.extension().and_then(|extension| extension.to_str()) {
                Some("uproject")
                    if !input.is_file()
                        || input.extension().is_none_or(|ext| ext != "uproject")
                        || path == source =>
                {
                    projects.insert(path);
                    has_descriptor = true;
                }
                Some("uplugin") => {
                    plugins.insert(path);
                    has_descriptor = true;
                }
                _ => {}
            }
        }
        if has_descriptor || ancestor.join("Intermediate/Build").is_dir() {
            roots.insert(ancestor.to_owned());
        }
        if !projects.is_empty() || ancestor.join("Build/Build.version").is_file() {
            break;
        }
    }
    for project in &projects {
        let folder = project
            .parent()
            .context("no project folder")?
            .join("Plugins");
        if folder.is_dir() {
            for entry in WalkDir::new(folder).into_iter().filter_entry(|entry| {
                !matches!(
                    entry.file_name().to_str(),
                    Some("Binaries" | "Intermediate" | "Content" | ".git")
                )
            }) {
                let entry = entry?;
                if entry.file_type().is_file()
                    && entry.path().extension().is_some_and(|ext| ext == "uplugin")
                {
                    plugins.insert(entry.into_path());
                }
            }
        }
    }
    let association = if projects.len() == 1 {
        let text = fs::read_to_string(projects.first().context("missing project")?)?;
        let descriptor: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
        descriptor["EngineAssociation"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    } else {
        String::new()
    };

    if let Some(path) = engine
        .map(Path::to_owned)
        .or_else(|| std::env::var_os("UCG_ENGINE_ROOT").map(PathBuf::from))
    {
        ensure!(compatible(&path, ""), "invalid engine root");
        engines = BTreeSet::from([path]);
    } else {
        for parent in base.ancestors() {
            let guess = parent.join(format!("UE_{association}"));
            if guess.join(VERSION).is_file() {
                engines.insert(guess);
            }
        }
        if let Some(directory) = std::env::var_os("ProgramData")
            && let Ok(data) = fs::read_to_string(
                PathBuf::from(directory).join("Epic/UnrealEngineLauncher/LauncherInstalled.dat"),
            )
            && let Ok(manifest) = serde_json::from_str::<Value>(data.trim_start_matches('\u{feff}'))
        {
            for entry in manifest["InstallationList"]
                .as_array()
                .into_iter()
                .flatten()
            {
                if let Some(location) = entry["InstallLocation"].as_str() {
                    engines.insert(PathBuf::from(location));
                }
            }
        }
        engines.retain(|path| compatible(path, &association));
    }
    let engines: BTreeSet<_> = engines
        .iter()
        .map(|path| canonical(path))
        .collect::<Result<_>>()?;
    let mut responses = BTreeSet::new();
    let mut unity = BTreeMap::new();
    if source.is_file()
        && source
            .extension()
            .is_some_and(|extension| matches!(extension.to_str(), Some("cpp" | "cc" | "cxx")))
        && let Some(filename) = source.file_name().and_then(|name| name.to_str())
    {
        let expected = format!("{filename}.obj.rsp");
        for root in roots {
            let folder = root.join("Intermediate/Build");
            if !folder.is_dir() {
                continue;
            }
            for entry in WalkDir::new(&folder) {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy();
                let is_unity = name.starts_with("Module.") && name.ends_with(".cpp.obj.rsp");
                if !entry.file_type().is_file()
                    || (name != expected && !is_unity)
                    || !matches_target(entry.path().strip_prefix(&folder)?, target)
                    || !matches_target(entry.path().strip_prefix(&folder)?, build_config)
                {
                    continue;
                }
                let text = fs::read_to_string(entry.path())?;
                let input = text
                    .trim_start_matches('\u{feff}')
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .trim_matches('"');
                let Some(primary) = build_input(Path::new(input), &engines) else {
                    continue;
                };
                if Path::new(&primary) == source && name == expected {
                    responses.insert(canonical(entry.path())?);
                } else if is_unity
                    && Path::new(&primary)
                        .file_name()
                        .is_some_and(|file| file == name.trim_end_matches(".obj.rsp"))
                    && members(Path::new(&primary), &engines)?
                        .contains(source.to_str().context("invalid path")?)
                {
                    let response = canonical(entry.path())?;
                    responses.insert(response.clone());
                    unity.insert(response, primary);
                }
            }
        }
    }
    Ok(
        json!({"projects":projects,"plugins":plugins,"association":association,
        "engines":engines,"responses":responses,"unity":unity}),
    )
}

/// A verified unity member can coexist with a loose response from an earlier build.
/// Never pick between different build directories or competing wrappers.
pub(super) fn preferred_response<'a>(
    inputs: impl IntoIterator<Item = (&'a Path, bool)>,
) -> Option<&'a Path> {
    let mut inputs = inputs.into_iter();
    let (first, is_unity) = inputs.next()?;
    let Some((second, is_other_unity)) = inputs.next() else {
        return Some(first);
    };
    if inputs.next().is_some() || is_unity == is_other_unity || first.parent() != second.parent() {
        return None;
    }
    Some(if is_unity { first } else { second })
}

/// An explicit selection must still be one of the verified build inputs.
pub(super) fn select_response(report: &Value, requested: Option<&Path>) -> Result<PathBuf> {
    let Some(path) = requested else {
        let inputs = report["responses"]
            .as_array()
            .context("missing responses")?;
        if let Some(selected) = preferred_response(inputs.iter().filter_map(|value| {
            let path = value.as_str()?;
            Some((Path::new(path), report["unity"][path].is_string()))
        })) {
            return Ok(selected.to_owned());
        }
        return unique(report, "responses");
    };
    let choice = canonical(path)?;
    ensure!(
        report["responses"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item == &choice)),
        "response does not match the requested source or build"
    );
    Ok(PathBuf::from(choice))
}

/// Stop before compilation when several configurations or versions match.
pub(super) fn unique(report: &Value, key: &str) -> Result<PathBuf> {
    let candidates = report[key]
        .as_array()
        .context("missing discovery results")?;
    ensure!(
        candidates.len() == 1,
        "expected exactly one {key} candidate, found {}",
        report[key]
    );
    Ok(PathBuf::from(
        candidates[0].as_str().context("invalid path")?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ignore unrelated translation units even when the object file name matches.
    #[test]
    fn requires_unique_target_and_matching_source() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        fs::create_dir_all(root.join("Engine/Build"))?;
        fs::create_dir_all(root.join("Engine/Source"))?;
        fs::write(root.join(VERSION), "{}")?;
        fs::write(root.join("Example.uproject"), "{}")?;
        let source = root.join("Example.cpp");
        fs::write(&source, "")?;
        for target in ["Editor", "Game", "Other"] {
            let folder = root.join("Intermediate/Build").join(target);
            fs::create_dir_all(&folder)?;
            let path = if target == "Other" { root } else { &source };
            fs::write(
                folder.join("Example.cpp.obj.rsp"),
                format!("\"{}\"", path.display()),
            )?;
        }
        let all = discover(&source, Some(root), None)?;
        assert_eq!(all["responses"].as_array().unwrap().len(), 2);
        assert!(unique(&all, "responses").is_err());
        let selected = root.join("Intermediate/Build/Game/Example.cpp.obj.rsp");
        assert_eq!(
            select_response(&all, Some(&selected))?,
            PathBuf::from(canonical(&selected)?)
        );
        assert!(select_response(&all, Some(&source)).is_err());
        let editor = discover(&source, Some(root), Some("Editor"))?;
        assert!(unique(&editor, "responses")?.ends_with("Editor/Example.cpp.obj.rsp"));
        Ok(())
    }
}

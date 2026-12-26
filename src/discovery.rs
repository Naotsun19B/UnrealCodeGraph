//! Read installed descriptors and generated build inputs without running UBT.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use walkdir::WalkDir;

use ucg::index::canonical;

/// Build identification supplied by installed and source-built engines.
const VERSION: &str = "Engine/Build/Build.version";

/// Match only complete path components when selecting a build target.
fn matches_target(path: &Path, target: Option<&str>) -> bool {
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

/// Collect project, plugin, installation and response candidates in stable order.
pub(super) fn discover(input: &Path, engine: Option<&Path>, target: Option<&str>) -> Result<Value> {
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
    if source.is_file()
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
                if !entry.file_type().is_file()
                    || entry.file_name() != expected.as_str()
                    || !matches_target(entry.path().strip_prefix(&folder)?, target)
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
                let matches = if Path::new(input).is_absolute() {
                    canonical(Path::new(input)).ok().as_deref() == source.to_str()
                } else {
                    engines.len() == 1
                        && engines.iter().any(|engine| {
                            canonical(&Path::new(engine).join("Engine/Source").join(input))
                                .ok()
                                .as_deref()
                                == source.to_str()
                        })
                };
                if matches {
                    responses.insert(canonical(entry.path())?);
                }
            }
        }
    }
    Ok(
        json!({"projects":projects,"plugins":plugins,"association":association,
        "engines":engines,"responses":responses}),
    )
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
        let editor = discover(&source, Some(root), Some("Editor"))?;
        assert!(unique(&editor, "responses")?.ends_with("Editor/Example.cpp.obj.rsp"));
        Ok(())
    }
}

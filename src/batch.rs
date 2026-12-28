//! Select trusted UBT responses once per batch, preserving ambiguous and missing inputs.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use serde_json::{Value, json};
use walkdir::WalkDir;

use ucg::{index, unit};

use crate::discovery;

/// Each member can have several incompatible target configurations.
type Catalog = BTreeMap<String, BTreeMap<PathBuf, Option<PathBuf>>>;

/// Options shared by one-shot and watched analysis.
#[derive(clap::Args, Default)]
pub(super) struct Build {
    /// Installation containing Engine/Source.
    #[arg(long)]
    engine_root: Option<PathBuf>,

    /// Require an exact target path component.
    #[arg(long)]
    target: Option<String>,

    /// Require an exact configuration path component.
    #[arg(long)]
    build_config: Option<String>,

    /// List selections without running Clang.
    #[arg(long = "plan")]
    is_plan: bool,

    /// Share a Clang prefix for matching forced includes within this batch.
    #[arg(long = "share-pch")]
    should_share_pch: bool,

    /// Bound the number of unique inputs considered, including cache hits.
    #[arg(long)]
    limit: Option<usize>,

    /// Trusted extra Clang options.
    #[arg(last = true)]
    arguments: Vec<String>,
}

impl Build {
    /// Keep failures local to the member, and stop between compiler invocations.
    pub(super) fn run(&self, database: &Path, label: &str, cancel: Option<&Path>) -> Result<Value> {
        let (root, _engine_label) = index::maintenance::owner(database, label)?;
        let environment = discovery::discover(&root, self.engine_root.as_deref(), None)?;
        let engine = discovery::unique(&environment, "engines")?;
        let sources = index::reader(database)?
            .prepare(
                "SELECT path FROM files WHERE label=? AND lower(path) LIKE '%.cpp' ORDER BY path",
            )?
            .query_map([label], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        // Stop at the owning project. Never pick up unrelated responses above it.
        let boundary = environment["projects"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(|path| Path::new(path).parent())
            .find(|parent| root.starts_with(parent))
            .or_else(|| {
                root.ancestors()
                    .find(|parent| parent.join("Build/Build.version").is_file())
            })
            .or_else(|| {
                environment["plugins"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter_map(|path| Path::new(path).parent())
                    .find(|parent| root.starts_with(parent))
            })
            .unwrap_or(&root);
        let catalog = self.catalog(&sources, &engine, boundary)?;
        let mut headers = self.should_share_pch.then(unit::SharedHeaders::default);
        let mut attempted = 0;
        let mut results = Vec::new();
        for source in &sources {
            if let Some(path) = cancel {
                ensure!(!path.try_exists()?, "batch cancelled");
            }

            let Some(candidates) = catalog.get(source) else {
                results.push(json!({"source":source,"status":"missing"}));
                continue;
            };
            let Some(response) = discovery::preferred_response(
                candidates
                    .iter()
                    .map(|(path, wrapper)| (path.as_path(), wrapper.is_some())),
            ) else {
                results
                    .push(json!({"source":source,"status":"ambiguous","count":candidates.len()}));
                continue;
            };
            let wrapper = &candidates[response];
            if self.is_plan || self.limit.is_some_and(|limit| attempted >= limit) {
                let status = if self.is_plan { "planned" } else { "skipped" };
                results.push(json!({"source":source,"status":status,"response":response}));
                continue;
            }

            attempted += 1;
            let outcome = unit::automatic_arguments(response, &engine).and_then(|mut flags| {
                flags.extend_from_slice(&self.arguments);
                unit::run_member(
                    database,
                    label,
                    Path::new(source),
                    &flags,
                    wrapper.as_deref(),
                    true,
                    headers.as_mut(),
                )
            });
            results.push(match outcome {
                Ok(report) => json!({"source":source,"status":report["status"],
                    "configuration":report["configuration"],"cached":report["cached"]==true,
                    "pch":if report["cached"]==true{json!("cached")}else{report["pch"].clone()}}),
                Err(error) => json!({"source":source,"status":"failed","reason":error.to_string()}),
            });
        }
        Ok(json!({"attempted":attempted,"results":results}))
    }

    /// Walk each build directory once even when many members share a unity wrapper.
    fn catalog(&self, sources: &[String], engine: &Path, boundary: &Path) -> Result<Catalog> {
        let engines = BTreeSet::from([index::canonical(engine)?]);
        let ancestors: BTreeSet<_> = sources
            .iter()
            .flat_map(|source| Path::new(source).ancestors().skip(1))
            .filter(|ancestor| ancestor.starts_with(boundary))
            .collect();
        let mut catalog = Catalog::new();
        for ancestor in ancestors {
            let folder = ancestor.join("Intermediate/Build");
            if !folder.is_dir() {
                continue;
            }

            for entry in WalkDir::new(&folder) {
                let entry = entry?;
                let relative = entry.path().strip_prefix(&folder)?;
                let name = entry.file_name().to_string_lossy();
                if !entry.file_type().is_file()
                    || !name.ends_with(".cpp.obj.rsp")
                    || !discovery::matches_target(relative, self.target.as_deref())
                    || !discovery::matches_target(relative, self.build_config.as_deref())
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
                let Some(primary) = discovery::build_input(Path::new(input), &engines) else {
                    continue;
                };
                let wrapper = Path::new(&primary);
                if !wrapper
                    .file_name()
                    .is_some_and(|file| file == name.trim_end_matches(".obj.rsp"))
                {
                    continue;
                }

                let response = entry.path().to_owned();
                if name.starts_with("Module.") {
                    for member in discovery::members(wrapper, &engines)? {
                        catalog
                            .entry(member)
                            .or_default()
                            .insert(response.clone(), Some(wrapper.to_owned()));
                    }
                }
                catalog.entry(primary).or_default().insert(response, None);
            }
        }
        Ok(catalog)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Refresh a changed include even when it lives outside the syntax index.
    #[test]
    fn validates_headers_and_refuses_ambiguous_inputs() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let folder = root.join("Intermediate/Build/Editor");
        fs::create_dir_all(&folder)?;
        fs::create_dir_all(root.join("Engine/Source"))?;
        fs::create_dir_all(root.join("Engine/Build"))?;
        fs::write(root.join("Engine/Build/Build.version"), "{}")?;
        fs::write(root.join("Demo.uproject"), "{}")?;
        let source = root.join("Demo.cpp");
        let header = root.join("Value.h");
        fs::write(&source, "#include \"Value.h\"\nint answer=VALUE;")?;
        fs::write(&header, "#define VALUE 42")?;
        let response = folder.join("Demo.cpp.obj.rsp");
        fs::write(&response, index::canonical(&source)?)?;
        let database = root.join("test.db");
        index::refresh(&database, "demo", &source, None)?;
        let build = Build {
            engine_root: Some(root.to_owned()),
            ..Build::default()
        };
        let run = || build.run(&database, "demo", None);
        assert_eq!(run()?["results"][0]["status"], "complete");
        assert_eq!(run()?["results"][0]["cached"], true);
        fs::write(&header, "#define VALUE 43")?;
        assert_eq!(run()?["results"][0]["cached"], false);
        fs::create_dir(folder.join("other"))?;
        fs::copy(&response, folder.join("other/Demo.cpp.obj.rsp"))?;
        assert_eq!(run()?["results"][0]["status"], "ambiguous");
        Ok(())
    }
}

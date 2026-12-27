//! Optional local validation. Never bundle Unreal Engine headers or generated databases.

use std::path::PathBuf;
use std::time::Instant;

use anyhow::Result;
use serde_json::json;

use ucg::index::{compare, reader, refresh};

#[test]
#[ignore = "requires the two reference Unreal installations"]
fn compares_five_log_methods_and_reports_a_missing_version() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let database = directory.path().join("versions.db");
    for (version, variable) in [("5.8", "UCG_UE58"), ("5.9", "UCG_UE59")] {
        let header = PathBuf::from(std::env::var(variable)?)
            .join("Engine/Source/Runtime/Core/Public/Logging/StructuredLog.h");
        let start = Instant::now();
        let result = refresh(&database, version, &header, None)?;
        assert_eq!(result["files"], 1);
        println!("{version}: {result}, {:?}", start.elapsed());
    }

    let connection = reader(&database)?;
    if let Some(older) = std::env::var_os("UCG_UE57") {
        let header =
            PathBuf::from(older).join("Engine/Source/Runtime/Core/Public/Logging/StructuredLog.h");
        refresh(&database, "5.7", &header, None)?;
        for (method, line) in [("GetTextKey", 221), ("GetFormat", 197), ("SetFormat", 198)] {
            let name = format!("UE::FLogRecord::{method}");
            let comparison = compare(&connection, "5.7", "5.8", &name)?;
            assert_eq!(
                comparison["before"]["matches"][0]["line"], line,
                "{comparison}"
            );
            assert_eq!(comparison["after"]["status"], "candidate");
        }
        for method in ["GetUtf8Format", "SetUtf8Format"] {
            let name = format!("UE::FLogRecord::{method}");
            let comparison = compare(&connection, "5.7", "5.8", &name)?;
            assert_eq!(comparison["before"]["status"], "not_found_in_scope");
            assert!(comparison["changes"].is_null());
            assert_eq!(comparison["after"]["status"], "candidate");
        }
    }
    let cases = [
        ("GetTextKey", 227, 230, json!([])),
        ("GetFormat", 198, 200, json!(["return", "attributes"])),
        ("SetFormat", 200, 201, json!(["parameters", "attributes"])),
        ("GetUtf8Format", 203, 205, json!(["attributes"])),
        ("SetUtf8Format", 204, 207, json!(["attributes"])),
    ];
    for (method, old_line, new_line, changes) in cases {
        let name = format!("UE::FLogRecord::{method}");
        let comparison = compare(&connection, "5.8", "5.9", &name)?;
        assert_eq!(comparison["changes"], changes, "{comparison}");
        for (side, line) in [("before", old_line), ("after", new_line)] {
            let declaration = &comparison[side]["matches"][0];
            assert_eq!(declaration["module"], "Core");
            assert_eq!(declaration["line"], line);
            assert_eq!(declaration["access"], "public");
            println!("{name} {side} {line} {}", declaration["hash"]);
        }
        let missing = compare(&connection, "unindexed", "5.9", &name)?;
        assert_eq!(missing["before"]["status"], "unverified");
        assert_eq!(missing["after"], comparison["after"]);
        assert!(missing["changes"].is_null());
    }
    Ok(())
}

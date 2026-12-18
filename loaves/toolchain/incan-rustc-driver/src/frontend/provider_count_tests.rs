//! The ordinary library compile writes its own checked-body count companion.

use std::fs;
use std::path::Path;
use std::process::Command;

use super::compile_unit;
use crate::identity::loaded_test_sysroot;

const CHILD_TRACE: &str = "INCAN_TEST_PROVIDER_BOUNDARY_TRACE";

/// Exercise the actual provider compilation with and without a concrete callable, proving both the count
/// companion and the boundary between Plan assembly and releasing the runtime resolver.
#[test]
fn ordinary_provider_writes_actual_body_counts() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var_os(CHILD_TRACE).is_some() {
        return compile_providers();
    }

    let scratch = tempfile::tempdir()?;
    let trace = scratch.path().join("provider-boundaries");
    let result = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "frontend::provider_count_tests::ordinary_provider_writes_actual_body_counts",
        ])
        .env(CHILD_TRACE, "1")
        .env_remove("INCAN_ENGINE_TRACE")
        .env("INCAN_NATIVE_TIMING", "1")
        .env("INCAN_NATIVE_TIMING_FILE", &trace)
        .output()?;
    assert!(
        result.status.success(),
        "provider compile failed: {}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr),
    );

    let mut boundaries = Vec::new();
    for line in fs::read_to_string(trace)?.lines() {
        if let Some(record) = line.strip_prefix("native-time: ") {
            let record: serde_json::Value = serde_json::from_str(record)?;
            match record["boundary"].as_str() {
                Some("plan_attempt_finished") => boundaries.push("plan_attempt_finished"),
                Some("runtime_resolution_heap_released") => boundaries.push("runtime_resolution_heap_released"),
                _ => {}
            }
        }
    }
    assert_eq!(
        boundaries,
        ["plan_attempt_finished", "runtime_resolution_heap_released"].repeat(2),
        "each provider must mark Plan assembly before releasing the runtime resolver"
    );
    Ok(())
}

/// Compile the two provider inputs in isolation so their diagnostic settings are local to the child process.
fn compile_providers() -> Result<(), Box<dyn std::error::Error>> {
    // The pinned compiler that built this test, never the `rustc` the environment happens to select.
    let sysroot = loaded_test_sysroot()
        .map_err(|error| format!("{error:?}"))?
        .to_string_lossy()
        .into_owned();
    for (name, source, evaluations) in [
        (
            "provider_with_body",
            "pub def value() -> int:\n    \"\"\"Return the provider value.\"\"\"\n    return 7\n",
            1,
        ),
        ("provider_without_body", "const VALUE: int = 7\n", 0),
    ] {
        let scratch = tempfile::tempdir()?;
        let root = scratch.path();
        let unit = describe_provider(root, name, source)?;
        let output = root.join(format!("lib{name}.rlib"));
        let counts = root.join("checked-body-counts.crumb");
        let arguments = [
            unit.to_string_lossy().into_owned(),
            name.to_owned(),
            output.to_string_lossy().into_owned(),
            sysroot.trim().to_owned(),
            "--no-codegraph".to_owned(),
            "--checked-body-counts".to_owned(),
            counts.to_string_lossy().into_owned(),
        ];
        compile_unit(&arguments, false, None)?;
        assert!(output.is_file(), "the ordinary provider did not finish");
        let encoded = fs::read(counts)?;
        assert_eq!(
            internal_models::decode_provider_body_tally(&encoded, &arguments[0], &arguments[6])?,
            evaluations
        );
        assert!(
            internal_models::decode_provider_body_tally(&encoded, &arguments[0], &"another activation".into()).is_err()
        );
    }
    Ok(())
}

/// Describe the smallest ordinary library to the same reader used by Oven's provider command.
fn describe_provider(root: &Path, name: &str, source: &str) -> std::io::Result<std::path::PathBuf> {
    let entry = root.join("lib.incn");
    fs::write(&entry, source)?;
    let unit = root.join("provider.unit.json");
    let document = serde_json::json!({
        "schema": "incan.unit/1",
        "kind": "library",
        "source": entry,
        "project_root": root,
        "source_root": root,
        "package": name,
        "version": "0.1.0",
        "profile": "debug",
        "declared_features": [],
        "active_features": [],
        "loaves": [],
        "rust_crates": [],
        "contract_models": [],
        "c_headers": [],
        "externs": [],
        "search": [],
        "rust_abi": [],
    });
    fs::write(&unit, document.to_string())?;
    Ok(unit)
}

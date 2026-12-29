//! The ordinary library compile writes its own checked-body count companion.

use std::fs;
use std::path::Path;
use std::process::Command;

use internal_models_bindings::Value;
use internal_models_native::crumb_rows::{ModelField, model_description, required_value};
use internal_models_native::graph_crumb_fields::encode_graph_row;
use sha2::{Digest, Sha256};

use super::compile_unit;
use crate::identity::loaded_test_sysroot;

const CHILD_TRACE: &str = "INCAN_TEST_PROVIDER_BOUNDARY_TRACE";

/// Verify that provider compilation reports the actual count and releases checked state after preparing native
/// declarations.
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
                Some("native_declarations_prepared") => boundaries.push("native_declarations_prepared"),
                Some("checked_program_released") => boundaries.push("checked_program_released"),
                _ => {}
            }
        }
    }
    assert_eq!(
        boundaries,
        ["native_declarations_prepared", "checked_program_released"].repeat(2),
        "each provider must prepare native declarations before releasing the checked program"
    );
    Ok(())
}

/// Compile the two provider inputs in isolation so their diagnostic settings are local to the child process.
fn compile_providers() -> Result<(), Box<dyn std::error::Error>> {
    let sysroot = test_sysroot()?;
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
        let authored = authored_source_request(root, &["lib.incn"])?;
        let arguments = [
            unit.to_string_lossy().into_owned(),
            name.to_owned(),
            output.to_string_lossy().into_owned(),
            sysroot.clone(),
            "--no-codegraph".to_owned(),
            "--checked-body-counts".to_owned(),
            counts.to_string_lossy().into_owned(),
            "--native-library-reuse-request".to_owned(),
            authored,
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

/// The pinned compiler that built this test, never the `rustc` the environment happens to select.
pub(super) fn test_sysroot() -> Result<String, String> {
    let sysroot = loaded_test_sysroot().map_err(|error| format!("{error:?}"))?;
    Ok(sysroot.to_string_lossy().trim().to_owned())
}

/// Issue the receipt of the fixture's authored `sources`, in name order, using the same typed layout as Oven's native
/// library request.
pub(super) fn authored_source_request(root: &Path, sources: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let selector = b"libsrc\0";
    let files = b"files_";
    let description = model_description(
        selector,
        "compiler.library.authored-source-inputs/1",
        &[ModelField::new(files, "files", "list<tuple<string,binary>>")],
    );
    let mut authored = Vec::with_capacity(sources.len());
    for source in sources {
        let digest = Sha256::digest(fs::read(root.join(source))?).to_vec();
        authored.push(Value::Tuple(vec![Value::Text((*source).into()), Value::Binary(digest)]));
    }
    let receipt = encode_graph_row(
        selector,
        &description,
        vec![required_value(files, Value::List(authored))],
    )?;
    let path = root.join("authored-source-inputs");
    fs::write(&path, &receipt)?;
    let request = internal_models::NativeLibraryReuseRequest {
        scope: "provider-count-fixture".into(),
        receipt: None,
        authored: Some(internal_models::AuthoredInputReference {
            path: path.to_string_lossy().into_owned(),
            digest: hex::encode(Sha256::digest(&receipt)),
        }),
        authored_only: true,
    };
    let selected = root.join("native-reuse-request.crumb");
    fs::write(
        &selected,
        internal_models::encode_native_library_reuse_request(&request)?,
    )?;
    Ok(selected.to_string_lossy().into_owned())
}

/// Describe the smallest ordinary library with the physical root spelling Oven uses for authored source identity.
pub(super) fn describe_provider(root: &Path, name: &str, source: &str) -> std::io::Result<std::path::PathBuf> {
    let root = fs::canonicalize(root)?;
    let entry = root.join("lib.incn");
    fs::write(&entry, source)?;
    let unit = root.join("provider.unit.crumb");
    let document = internal_models_native::UnitRecord {
        kind: "library".into(),
        source: entry.to_string_lossy().into_owned(),
        project_root: root.to_string_lossy().into_owned(),
        source_root: root.to_string_lossy().into_owned(),
        package: name.into(),
        version: "0.1.0".into(),
        profile: "debug".into(),
        ..Default::default()
    };
    fs::write(
        &unit,
        internal_models_native::encode_unit_document(&document).map_err(std::io::Error::other)?,
    )?;
    Ok(unit)
}

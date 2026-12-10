//! Compare real program outputs from independent native sessions on the same sealed checked source.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use incan_driver::unit::{UnitDescription, UnitKind};

use super::{issue_fixture, prepare_frames};
use crate::adapter::tests::{describe_native_fixture, native_fixture_oven};
use crate::adapter::{CompilationSession, PlanReader};
use crate::native_declarations::{NativeBodyDeclarations, NativeUnitDeclarations};
use crate::native_requirements::NativeRequirements;
use crate::native_timing::Timing;

const FIXTURE: &str = "INCAN_CHECKED_NATIVE_PROGRAM_FIXTURE";
const CASE: &str = "adapter::active_plan::checked_source_tests::program_tests::checked_native_program_matches_independent_native_sessions";
const EXECUTABLE: &str = "checked_program";
const INITIAL: &str =
    "def answer(value: int) -> int:\n    return value + 7\n\ndef main() -> int:\n    return answer(1)\n";
const BODY_EDIT: &str =
    "def answer(value: int) -> int:\n    return value + 8\n\ndef main() -> int:\n    return answer(1)\n";
const SIGNATURE_EDIT: &str = concat!(
    "def answer(value: int, extra: int) -> int:\n    return value + extra + 7\n\n",
    "def main() -> int:\n    return answer(1, 1)\n",
);

/// Find the stable linker beside this fixture's verified driver generation. The test binary itself cannot serve
/// linker requests, so its native session explicitly selects the installed linker on Darwin.
fn installed_linker() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let oven = fs::canonicalize(native_fixture_oven()?)?;
    let bin = oven
        .parent()
        .ok_or("selected fixture Oven has no executable directory")?;
    let mut launchers = Vec::new();
    for entry in fs::read_dir(bin)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with("incan-link-") && entry.path().is_file() {
            launchers.push(entry.path());
        }
    }
    let [linker] = launchers
        .try_into()
        .map_err(|_| "expected one installed stable linker")?;
    Ok(linker)
}

/// Run exactly the declaration-first native consumer in the process selected by the harness.
fn compile_program(directory: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let identity = crate::identity::verify_loaded_test_sysroot()?;
    let unit = UnitDescription::read(&directory.join("unit.json")).map_err(|why| why.message)?;
    let dependencies = crate::frontend::dependencies(&unit, &[])?;
    let (plan, headers, checked) = prepare_frames(directory, "program", &[])?;
    let requirements = NativeRequirements::from_declarations(
        NativeUnitDeclarations::from(&plan),
        headers
            .iter()
            .zip(&checked.local_types)
            .map(|(header, locals)| NativeBodyDeclarations::from_header(header, locals.as_deref())),
    );
    let output = directory.join(EXECUTABLE);
    let reports = directory.join("native").join("reports");
    let kind = UnitKind::Program;
    let darwin = identity.target.ends_with("-apple-darwin");
    let store = darwin.then(|| directory.join("link-store"));
    let rustc_args = if darwin {
        vec![format!("-Clinker={}", installed_linker()?.display())]
    } else {
        Vec::new()
    };
    CompilationSession {
        crate_name: EXECUTABLE,
        output: &output,
        identity: &identity,
        externs: &dependencies.externs,
        dependency_search_paths: &dependencies.directories,
        rustc_args: &rustc_args,
        access: &unit.toolchain_access,
        shared_store: store.as_deref(),
        installed: &Default::default(),
        kind,
        overflow_checks: true,
        library_facades: Vec::new(),
        plan_record_report: Some(&reports),
        previous_link_locator: None,
        captured_sources: None,
        captured_texts: BTreeMap::new(),
    }
    .compile(requirements, Vec::new(), Timing::requested(), |injected| {
        PlanReader::for_checked_unit(plan, headers, checked, injected, kind)
    })?;
    Ok(())
}

/// Start a fresh native process with the same authored inputs and an empty native cache at the same path.
fn compare_fresh_program(directory: &Path, revision: &str, warm: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    let state = directory.join("native");
    let warm_state = directory.join("warm");
    let store = directory.join("link-store");
    let warm_store = directory.join("warm-link-store");
    let linked = store.is_dir();
    let output = directory.join(EXECUTABLE);
    fs::rename(&state, &warm_state)?;
    fs::create_dir(&state)?;
    if linked {
        fs::rename(&store, &warm_store)?;
    }
    let fresh = Command::new(std::env::current_exe()?)
        .args(["--exact", CASE, "--nocapture"])
        .env(FIXTURE, directory)
        .output()?;
    assert!(
        fresh.status.success(),
        "fresh checked native program refused {revision}\n{}\n{}",
        String::from_utf8_lossy(&fresh.stdout),
        String::from_utf8_lossy(&fresh.stderr),
    );
    assert!(Command::new(&output).status()?.success());
    assert!(
        warm == fs::read(&output)?,
        "warm and independent native program outputs differ after {revision}"
    );
    fs::rename(&state, directory.join(revision))?;
    fs::rename(&warm_state, &state)?;
    if linked {
        fs::rename(&store, directory.join(format!("{revision}-link-store")))?;
        fs::rename(&warm_store, &store)?;
    }
    Ok(())
}

/// Use one native session and immutable checked input for each revision, including body and signature edits.
#[test]
fn checked_native_program_matches_independent_native_sessions() -> Result<(), Box<dyn std::error::Error>> {
    if let Some(directory) = std::env::var_os(FIXTURE) {
        return compile_program(Path::new(&directory));
    }
    let directory = tempfile::tempdir()?;
    let path = directory.path();
    issue_fixture(path, INITIAL)?;
    let descriptor = describe_native_fixture(&path.join("lease.incn"), "debug")?;
    fs::write(path.join("unit.json"), descriptor)?;
    fs::create_dir(path.join("native"))?;
    compile_program(path)?;
    let output = path.join(EXECUTABLE);
    assert!(Command::new(&output).status()?.success());
    let mut previous = fs::read(&output)?;

    for (revision, source) in [("body-edit", BODY_EDIT), ("signature-edit", SIGNATURE_EDIT)] {
        issue_fixture(path, source)?;
        compile_program(path)?;
        let current = fs::read(&output)?;
        assert!(current != previous, "the native output did not change after {revision}");
        compare_fresh_program(path, revision, &current)?;
        previous = current;
    }
    Ok(())
}

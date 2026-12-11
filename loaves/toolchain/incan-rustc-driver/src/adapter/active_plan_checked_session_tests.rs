//! Compile declaration-first units using the normal native session and a sealed checked archive.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use incan_driver::unit::{ToolchainAccess, UnitKind};

use super::{check_fixture_for, eager_fixture_plan_for, issue_fixture_module, prepare_frames};
use crate::adapter::CompilationSession;
use crate::adapter::active_plan::checked_frames::CheckedNativeRoster;
use crate::native_requirements::NativeRequirements;
use crate::native_shared::InstalledNative;

const SOURCE: &str = concat!(
    "def identity[T](value: T) -> T:\n    return value\n\n",
    "def apply(callback: Callable[int, int], value: int) -> int:\n    return callback(value)\n\n",
    "pub def answer(value: int) -> int:\n",
    "    return identity(apply((item) => item + value, 7))\n",
);
const KEY: &str = "INCAN_CHECKED_NATIVE_SESSION_FIXTURE";
const LIBRARY: &str = "libchecked_session.rlib";

/// Start the production native session from checked declaration and executable inputs alone.
fn checked_session(directory: &Path, output: &Path) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let identity = crate::identity::verify_loaded_test_sysroot()?;
    let (plan, headers, checked) = prepare_frames(directory, "library", &[])?;
    let roster = CheckedNativeRoster::new(plan, headers, &checked.local_types)?;
    let report = output.with_extension("interface");
    std::fs::create_dir(&report)?;
    CompilationSession {
        crate_name: "checked_session",
        output,
        identity: &identity,
        externs: &[],
        dependency_search_paths: &[],
        rustc_args: &[],
        access: &ToolchainAccess::default(),
        shared_store: None,
        installed: &InstalledNative::default(),
        kind: UnitKind::Library,
        overflow_checks: false,
        library_facades: Vec::new(),
        plan_record_report: Some(&report),
        previous_link_locator: None,
        captured_sources: None,
        captured_texts: BTreeMap::new(),
    }
    .compile_checked(roster, checked.clone())?;
    let mut requested = checked.requested.lock().map_err(|why| why.to_string())?.clone();
    requested.sort_unstable();
    assert_eq!(requested, [0, 1, 2, 3, 4, 5, 6]);
    assert!(
        checked
            .spool
            .scopes
            .lock()
            .map_err(|why| why.to_string())?
            .values()
            .all(|scope| scope.upgrade().is_none())
    );
    Ok(std::fs::read(output)?)
}

/// Build the same authored library using the installed entry's existing positioned admission.
fn positioned_session(directory: &Path, output: &Path) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let identity = crate::identity::verify_loaded_test_sysroot()?;
    let module = check_fixture_for(SOURCE, Some("proof"))?;
    let plan = eager_fixture_plan_for(directory, SOURCE, "library", &[], module)?;
    let report = directory.join("positioned-interface");
    std::fs::create_dir(&report)?;
    incan_lowering::publish_whole_plan_record(&plan, &report)?;
    let requirements = NativeRequirements::from_plan(&plan);
    crate::adapter::compile(
        plan,
        requirements,
        CompilationSession {
            crate_name: "checked_session",
            output,
            identity: &identity,
            externs: &[],
            dependency_search_paths: &[],
            rustc_args: &[],
            access: &ToolchainAccess::default(),
            shared_store: None,
            installed: &InstalledNative::default(),
            kind: UnitKind::Library,
            overflow_checks: false,
            library_facades: Vec::new(),
            plan_record_report: None,
            previous_link_locator: None,
            captured_sources: None,
            captured_texts: BTreeMap::new(),
        },
        Vec::new(),
    )?;
    Ok(std::fs::read(output)?)
}

/// Use one native session boundary and one checked archive in both process placements, with matching rlib bytes.
#[test]
fn native_session_compiles_the_same_checked_receipt_in_either_process() -> Result<(), Box<dyn std::error::Error>> {
    if let Some(directory) = std::env::var_os(KEY) {
        let directory = Path::new(&directory);
        checked_session(directory, &directory.join("fresh").join(LIBRARY))?;
        return Ok(());
    }
    let directory = tempfile::tempdir()?;
    let directory = directory.path();
    issue_fixture_module(directory, SOURCE, check_fixture_for(SOURCE, Some("proof"))?)?;
    std::fs::create_dir(directory.join("fresh"))?;
    let output = directory.join(LIBRARY);
    let checked = checked_session(directory, &output)?;
    let positioned = positioned_session(directory, &output)?;
    assert!(
        checked == positioned,
        "checked and positioned native sessions emitted different library bytes"
    );
    let report = output.with_extension("interface");
    compare_interface_bytes(&report, &directory.join("positioned-interface"))?;
    let child = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            concat!(
                "adapter::active_plan::checked_source_tests::session_tests::",
                "native_session_compiles_the_same_checked_receipt_in_either_process",
            ),
            "--nocapture",
        ])
        .env(KEY, directory)
        .output()?;
    assert!(
        child.status.success(),
        "fresh checked native session refused\n{}\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr),
    );
    assert!(checked == std::fs::read(directory.join("fresh").join(LIBRARY))?);
    compare_interface_bytes(
        &report,
        &directory.join("fresh").join(LIBRARY).with_extension("interface"),
    )?;
    Ok(())
}

/// Compare canonical interface tables, module parts, and bindings without including write accounting.
fn compare_interface_bytes(first: &Path, second: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let index = incan_mir_plan_native::INTERFACE_PARTS;
    let directory = std::fs::read_to_string(first.join(index))?;
    assert_eq!(directory, std::fs::read_to_string(second.join(index))?);
    let root = incan_mir_plan_native::INTERFACE_REPORT;
    assert_eq!(std::fs::read(first.join(root))?, std::fs::read(second.join(root))?);
    for row in directory.lines() {
        let (part, _) = row.split_once('\t').ok_or("invalid interface part binding")?;
        let name = format!("{part}{}", incan_mir_plan_native::INTERFACE_PART_SUFFIX);
        assert_eq!(std::fs::read(first.join(&name))?, std::fs::read(second.join(name))?);
    }
    Ok(())
}

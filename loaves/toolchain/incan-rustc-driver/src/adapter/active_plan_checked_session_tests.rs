//! Compile declaration-first units using the normal native session and a sealed checked archive.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use incan_driver::unit::{ToolchainAccess, UnitDescription, UnitKind};

use super::{check_fixture_for, eager_fixture_plan_for, fixture_native_inputs, issue_fixture_module, prepare_frames};
use crate::adapter::active_plan::checked_frames::CheckedNativeRoster;
use crate::adapter::{CheckedNativeReceipt, CompilationSession, NativePlacement};
use crate::native_requirements::NativeRequirements;
use crate::native_shared::InstalledNative;

const SOURCE: &str = concat!(
    "def identity[T](value: T) -> T:\n    return value\n\n",
    "def apply(callback: Callable[(int) -> int], value: int) -> int:\n    return callback(value)\n\n",
    "pub def answer(value: int) -> int:\n",
    "    return identity(apply((item) => item + value, 7))\n\n",
    "def double(value: int) -> int:\n    return value * 2\n\n",
    "def first(callbacks: list[Callable[(int) -> int]]) -> int:\n    return callbacks[0](3)\n\n",
    "pub def item_in_evaluator() -> int:\n",
    "    evaluate: Callable[() -> int] = () => first([double])\n",
    "    return evaluate()\n",
);
const KEY: &str = "INCAN_CHECKED_NATIVE_SESSION_FIXTURE";
const PLACEMENT: &str = "INCAN_CHECKED_NATIVE_SESSION_PLACEMENT";
const LIBRARY: &str = "libchecked_session.rlib";

/// Native dependency selections carried intact into the governed test process.
#[derive(serde::Serialize, serde::Deserialize)]
struct FixtureBindings {
    externs: Vec<(String, PathBuf)>,
    directories: Vec<PathBuf>,
    access: ToolchainAccess,
}

/// Exact installed native bindings used by each placement of the checked fixture.
struct SessionInputs {
    identity: crate::identity::DriverIdentity,
    bindings: FixtureBindings,
    installed: InstalledNative,
}

impl SessionInputs {
    /// Select the fixture's native libraries through the same unit description as an ordinary compilation.
    fn select(directory: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let source = directory.join("lease.incn");
        let descriptor = crate::adapter::tests::describe_native_fixture(&source, "release")?;
        let unit = UnitDescription::parse(&descriptor, &source).map_err(|why| why.message)?;
        let dependencies = crate::frontend::dependencies(&unit, &[])?;
        Self::with_bindings(FixtureBindings {
            externs: dependencies.externs,
            directories: dependencies.directories,
            access: unit.toolchain_access,
        })
    }

    /// Bind the already selected dependencies to the pinned rustc in this fixture process.
    fn with_bindings(bindings: FixtureBindings) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(Self {
            identity: crate::identity::verify_loaded_test_sysroot()
                .map_err(|why| format!("verify the fixture compiler identity: {why:?}"))?,
            bindings,
            installed: InstalledNative::default(),
        })
    }

    /// Bind one output to the same admitted native context used by the other fixture placements.
    fn session<'a>(&'a self, output: &'a Path, report: Option<&'a Path>) -> CompilationSession<'a> {
        CompilationSession {
            crate_name: "checked_session",
            output,
            identity: &self.identity,
            externs: &self.bindings.externs,
            dependency_search_paths: &self.bindings.directories,
            rustc_args: &[],
            access: &self.bindings.access,
            shared_store: None,
            installed: &self.installed,
            kind: UnitKind::Library,
            archive_reuse: None,
            overflow_checks: false,
            library_facades: Default::default(),
            plan_record_report: report,
            previous_link_locator: None,
            captured: Default::default(),
            project_root: Path::new("."),
            toolchain_root: None,
        }
    }
}

/// Start the production native session from checked declaration and executable inputs alone.
fn checked_session(
    directory: &Path,
    output: &Path,
    inputs: &SessionInputs,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let (plan, headers, checked) = prepare_frames(directory, "library", &[])?;
    let roster = CheckedNativeRoster::new(plan, headers, &checked.local_types)?;
    let report = output.with_extension("interface");
    std::fs::create_dir(&report)?;
    let completed =
        inputs
            .session(output, Some(&report))
            .compile_at(&roster, checked.clone(), None, fixture_placement())?;
    assert!(completed.is_none());
    if !report.join(incan_mir_plan_native::INTERFACE_REPORT).is_file() {
        for entry in std::fs::read_dir(&report)? {
            let path = entry?.path();
            if path.extension().is_some_and(|suffix| suffix == "refusal") {
                let refusal = incan_mir_plan_native::decode_lowering_refusal(&std::fs::read(path)?)?;
                return Err(refusal.refusal.into());
            }
        }
        return Err("checked session did not publish its native interface".into());
    }
    let mut reported = checked.reported.lock().map_err(|why| why.to_string())?.clone();
    reported.sort_unstable();
    // Publication uses the replayable read route, independently of rustc's consuming claims. It still reads every
    // plan body, including constructors whose MIR rustc emits itself.
    reported.dedup();
    let expected = (0..roster.callables.len()).collect::<Vec<_>>();
    assert_eq!(reported, expected);
    assert!(
        checked
            .executables
            .opened
            .lock()
            .map_err(|why| why.to_string())?
            .values()
            .all(|block| block.upgrade().is_none())
    );
    Ok(std::fs::read(output)?)
}

/// Consume the already positioned native receipt without running fixture preparation in the fresh process.
fn transferred_session(
    directory: &Path,
    output: &Path,
    inputs: &SessionInputs,
) -> Result<(), Box<dyn std::error::Error>> {
    let bytes = std::fs::read(directory.join("native-receipt"))?;
    let receipt: CheckedNativeReceipt = postcard::from_bytes(&bytes)?;
    let native = receipt.open(directory, None)?;
    let report = output.with_extension("interface");
    std::fs::create_dir(&report)?;
    let resumed = native.compile_at(inputs.session(output, Some(&report)), None, fixture_placement())?;
    assert!(resumed.is_none());
    Ok(())
}

/// Build the same authored library using the installed entry's existing positioned admission.
fn positioned_session(
    directory: &Path,
    output: &Path,
    inputs: &SessionInputs,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let plan = postcard::from_bytes(&std::fs::read(directory.join("positioned-fixture"))?)?;
    let report = directory.join("positioned-interface");
    std::fs::create_dir(&report)?;
    incan_lowering::publish_whole_plan_record(&plan, &report)?;
    let requirements = NativeRequirements::from_plan(&plan);
    let completed = crate::adapter::compile_positioned_fixture(
        plan,
        requirements,
        inputs.session(output, None),
        Vec::new(),
        fixture_placement(),
    )?;
    assert!(completed.is_none());
    Ok(std::fs::read(output)?)
}

/// Both test placements run under the selected grant, with no development carriers for this library.
fn fixture_placement() -> NativePlacement<'static> {
    NativePlacement::Governed {
        carriers: None,
        objects: None,
        issued_output: None,
        session: None,
    }
}

/// Run a fixture placement under the exact installed artifacts selected before macro expansion.
fn compile_fixture_process(
    directory: &Path,
    inputs: &SessionInputs,
    reach: &crate::native_macro_reach::NativeMacroReach,
    placement: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let executable = std::env::current_exe()?.canonicalize()?;
    let fixture = directory.canonicalize()?;
    let rustc = crate::identity::compiler_program(&inputs.identity.sysroot);
    let mut command = Command::new(&executable);
    command
        .args([
            "--exact",
            concat!(
                "adapter::active_plan::checked_source_tests::session_tests::",
                "native_session_compiles_the_same_checked_receipt_in_either_process",
            ),
            "--nocapture",
        ])
        .current_dir(&fixture)
        .env(KEY, &fixture)
        .env(PLACEMENT, placement)
        .env("TMPDIR", &fixture);
    let mut read = reach
        .artifacts
        .iter()
        .chain([&inputs.identity.sysroot])
        .map(|path| path.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    // Rustc verifies the pinned executable in a child before it opens any fixture inputs.
    let system = [
        "/usr/lib",
        "/dev/null",
        "/dev/urandom",
        "/System/Library",
        "/lib",
        "/lib64",
        "/usr/lib64",
        "/etc/ld.so.cache",
    ];
    read.extend(
        system
            .into_iter()
            .filter(|path| Path::new(path).exists())
            .map(str::to_owned),
    );
    let directories = reach
        .artifacts
        .iter()
        .filter_map(|path| path.parent())
        .map(|path| path.to_string_lossy().into_owned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let writes = vec![fixture.to_string_lossy().into_owned()];
    let execute = compiler_executables(&read, [executable, rustc])?;
    let (_, child, _) = incan_platform_clock::contained_compiler(&mut command, read, directories, writes, execute)?;
    if !child.status.success() {
        return Err(format!(
            "{placement} checked native session refused\n{}\n{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr),
        )
        .into());
    }
    Ok(())
}

/// Each program with the physical ELF interpreter a Linux exec also opens, which the read grant must already cover.
fn compiler_executables(read: &[String], programs: [PathBuf; 2]) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let granted = read
        .iter()
        .map(Path::new)
        .filter(|path| path.exists())
        .map(Path::canonicalize)
        .collect::<std::io::Result<Vec<_>>>()?;
    let mut execute = BTreeSet::new();
    for program in programs {
        if let Some(loader) = program_loader(&program)? {
            if !granted
                .iter()
                .any(|path| *path == loader || (path.is_dir() && loader.starts_with(path)))
            {
                return Err(format!(
                    "ELF interpreter for {} is outside the compiler runtime grant: {}",
                    program.display(),
                    loader.display(),
                )
                .into());
            }
            execute.insert(loader);
        }
        execute.insert(program);
    }
    Ok(execute
        .into_iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect())
}

/// The physical interpreter named by a native 64-bit ELF's PT_INTERP header, which a Linux exec opens with the program.
#[cfg(target_os = "linux")]
fn program_loader(program: &Path) -> std::io::Result<Option<PathBuf>> {
    use std::io::Error;
    use std::os::unix::fs::FileExt;
    let file = std::fs::File::open(program)?;
    let mut header = [0u8; 64];
    file.read_exact_at(&mut header, 0)?;
    if header[..6] != *b"\x7fELF\x02\x01" {
        return Err(Error::other(format!(
            "{} is not a native 64-bit ELF",
            program.display()
        )));
    }
    let table = u64::from_le_bytes(header[32..40].try_into().map_err(Error::other)?);
    let entry = u64::from(u16::from_le_bytes([header[54], header[55]]));
    for index in 0..u64::from(u16::from_le_bytes([header[56], header[57]])) {
        let mut segment = [0u8; 56];
        file.read_exact_at(&mut segment, table + index * entry)?;
        if segment[..4] == 3u32.to_le_bytes() {
            let start = u64::from_le_bytes(segment[8..16].try_into().map_err(Error::other)?);
            let size = u64::from_le_bytes(segment[32..40].try_into().map_err(Error::other)?);
            let mut name = vec![0u8; usize::try_from(size).map_err(Error::other)?];
            file.read_exact_at(&mut name, start)?;
            let name = std::ffi::CStr::from_bytes_with_nul(&name).map_err(Error::other)?;
            return Ok(Some(Path::new(name.to_str().map_err(Error::other)?).canonicalize()?));
        }
    }
    Ok(None)
}

/// Other hosts start a program without an interpreter in its execute grant.
#[cfg(not(target_os = "linux"))]
fn program_loader(_: &Path) -> std::io::Result<Option<PathBuf>> {
    Ok(None)
}

/// Use one native session boundary and one checked archive in both process placements, with matching rlib bytes.
#[test]
fn native_session_compiles_the_same_checked_receipt_in_either_process() -> Result<(), Box<dyn std::error::Error>> {
    if let Some(directory) = std::env::var_os(KEY) {
        let directory = Path::new(&directory);
        let bindings = postcard::from_bytes(&std::fs::read(directory.join("fixture-bindings"))?)?;
        let inputs = SessionInputs::with_bindings(bindings)?;
        return match std::env::var(PLACEMENT)?.as_str() {
            "transferred" => transferred_session(directory, &directory.join("fresh").join(LIBRARY), &inputs),
            "resident" => {
                let output = directory.join(LIBRARY);
                let checked = checked_session(directory, &output, &inputs)?;
                let positioned = positioned_session(directory, &output, &inputs)?;
                assert!(
                    checked == positioned,
                    "checked and positioned sessions emitted different library bytes"
                );
                compare_interface_bytes(
                    &output.with_extension("interface"),
                    &directory.join("positioned-interface"),
                )
            }
            _ => Err("invalid native fixture placement".into()),
        };
    }
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    let directory = root.as_path();
    let module = check_fixture_for(SOURCE, Some("proof")).map_err(|why| format!("check fixture source: {why}"))?;
    issue_fixture_module(directory, SOURCE, module).map_err(|why| format!("issue fixture receipt: {why}"))?;
    std::fs::create_dir(directory.join("fresh"))?;
    let output = directory.join(LIBRARY);
    let inputs = SessionInputs::select(directory)?;
    std::fs::write(
        directory.join("fixture-bindings"),
        postcard::to_allocvec(&inputs.bindings)?,
    )?;
    let module = check_fixture_for(SOURCE, Some("proof"))?;
    let positioned = eager_fixture_plan_for(directory, SOURCE, "library", &[], module)?;
    std::fs::write(
        directory.join("positioned-fixture"),
        postcard::to_allocvec(&positioned)?,
    )?;
    let (prepared, _, _) = fixture_native_inputs(directory, "library", &[])?;
    let prepared = prepared.into_compilation()?;
    let reach = prepared
        .compile_at(inputs.session(&output, None), None, NativePlacement::Retiring)?
        .ok_or("the fixture did not settle its native reach before transfer")?;
    prepared.qualify_declared_roster()?;
    let receipt = prepared.stage(directory)?;
    std::fs::write(directory.join("native-receipt"), postcard::to_allocvec(&receipt)?)?;
    compile_fixture_process(directory, &inputs, &reach, "resident")?;
    compile_fixture_process(directory, &inputs, &reach, "transferred")?;
    assert!(std::fs::read(&output)? == std::fs::read(directory.join("fresh").join(LIBRARY))?);
    compare_interface_bytes(
        &output.with_extension("interface"),
        &directory.join("fresh").join(LIBRARY).with_extension("interface"),
    )?;
    let products = directory.join("native-products");
    let mut bytes = std::fs::read(&products)?;
    let magic = b"incan.native-products/2\n";
    assert!(bytes.starts_with(magic));
    let schema = incan_mir_plan_native::staged_native_product_schema()?;
    let payload = magic
        .len()
        .checked_add(8)
        .and_then(|start| start.checked_add(schema.len()))
        .ok_or("settled product header length overflow")?;
    *bytes.get_mut(payload).ok_or("missing settled product cell")? ^= 1;
    std::fs::write(products, bytes)?;
    // The file schema is admitted once; corrupt a selected cell before creating its immutable mapped reader.
    let reopened = receipt.open(directory, None)?;
    let refusals: Vec<_> = (0..reopened.body_provider().len())
        .filter_map(|position| reopened.body_provider().open(position).err().map(|why| (position, why)))
        .collect();
    assert_eq!(refusals.len(), 1);
    let (position, refusal) = refusals.first().ok_or("missing corrupted-product refusal")?;
    assert_eq!(
        refusal,
        &format!(
            "native body at position {position}: staged frame product differs from the one its frame settled; rebuild the native request"
        )
    );
    let receipt: CheckedNativeReceipt = postcard::from_bytes(&std::fs::read(directory.join("native-receipt"))?)?;
    let settled = directory.join("native-bodies");
    let mut bytes = std::fs::read(&settled)?;
    *bytes.first_mut().ok_or("missing settled body receipt")? ^= 1;
    std::fs::write(settled, bytes)?;
    let refusal = receipt
        .open(directory, None)
        .err()
        .ok_or("the worker accepted a replaced body receipt")?;
    assert_eq!(
        refusal.to_string(),
        "checked native extent differs from its issued bytes"
    );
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

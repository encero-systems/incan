//! Exercise the wire boundary with issued checked receipts and the retired whole-Plan packet.

use std::{
    fs,
    path::{Path, PathBuf},
};

use incan_lowering::PlanModuleSelection;
use incan_mir_plan_native::{PLAN_MODULE_SELECTION_PAGE, Plan, source_span};
use sha2::{Digest, Sha256};

const SELECTION_A: &[u8] = include_bytes!("fixtures/plan_module_selection/selection-a.crumb");
const SELECTION_B: &[u8] = include_bytes!("fixtures/plan_module_selection/selection-b.crumb");
const POSITIONED: &[u8] = include_bytes!("fixtures/plan_module_selection/70726f6265.incnmodule.positioned");

/// Replace both the staged selection and its digest name, as a second valid selection would.
fn stage_selection(products: &Path, bytes: &[u8]) -> std::io::Result<[u8; 32]> {
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    fs::write(products.join(PLAN_MODULE_SELECTION_PAGE), bytes)?;
    fs::write(
        products.join(format!("{PLAN_MODULE_SELECTION_PAGE}.digest")),
        hex::encode(digest),
    )?;
    Ok(digest)
}

/// Exercise ordinary preparation, replace the selection, and refuse before publishing native outputs.
#[test]
fn native_handoff_refuses_a_replaced_named_plan_selection() -> Result<(), Box<dyn std::error::Error>> {
    let locator = internal_models::NativeCheckedStage {
        packet_digest: "packet".into(),
        checked_stage: "checked-unit-probe".into(),
    };
    let encoded = incan_semantics_core::incan_call!(internal_models::encode_native_checked_stage(&locator))
        .map_err(|why| format!("encoding detached locator: {why}"))?;
    let decoded = incan_semantics_core::incan_call!(internal_models::decode_native_checked_stage(&encoded))
        .map_err(|why| format!("decoding detached locator: {why}"))?;
    assert_eq!(decoded.packet_digest, locator.packet_digest);
    assert_eq!(decoded.checked_stage, locator.checked_stage);
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let products = root.join("products");
    let report = root.join("report");
    fs::create_dir(&products)?;
    fs::create_dir(&report)?;
    let selection = stage_selection(&products, SELECTION_A)?;
    let accepted = PlanModuleSelection::read(&products, selection)?;
    assert_eq!(accepted.scope().generation, 1);

    let source = root.join("probe.incn");
    fs::write(&source, "def main() -> int:\n    return 0\n")?;
    let description = root.join("probe.unit.comic");
    fs::write(
        &description,
        crate::adapter::tests::describe_native_fixture(&source, "release")?,
    )?;
    let identity = crate::identity::verify_loaded_test_sysroot()?;
    let output = root.join("probe");
    let arguments = [
        description.to_string_lossy().into_owned(),
        "probe".into(),
        output.to_string_lossy().into_owned(),
        identity.sysroot.to_string_lossy().into_owned(),
        "--plan-record-products".into(),
        products.to_string_lossy().into_owned(),
        "--plan-record-report".into(),
        report.to_string_lossy().into_owned(),
        "--plan-module-selection-digest".into(),
        hex::encode(selection),
    ];
    let crate::frontend::UnitCompiled::HandedOff(packet) = crate::frontend::compile_resident(&arguments, &|| true)
        .map_err(|why| format!("preparing positioned handoff: {why}"))?
    else {
        return Err("the retiring compiler did not issue a checked receipt".into());
    };
    let replacement = stage_selection(&products, SELECTION_B)?;
    let foreign = PlanModuleSelection::read(&products, replacement)?;
    assert_ne!(replacement, selection);
    assert_eq!(foreign.scope().generation, 2);
    let probe = accepted.module("probe").ok_or("selection has no probe module")?;
    assert_eq!(probe.digest, hex::encode(Sha256::digest(POSITIONED)));
    assert_eq!(probe.count, 1);
    assert_eq!(foreign.module("probe"), Some(probe));

    let resident = crate::frontend::compile_resident(&arguments, &|| true);
    assert!(matches!(resident, Err(reason) if reason.to_string().contains("does not name the accepted digest")));
    verify_received_selection_refusal(&identity, &packet, &products)?;
    assert!(!output.exists());
    assert!(!output.with_extension("tests.crumb").exists());
    Ok(())
}

/// A governed Windows link goes through the stable linker with its admitted objects, its store and its own linker,
/// and is refused without that linker; a target with no development link gets no stable-linker argument at all.
#[test]
fn a_governed_windows_link_names_its_store_and_its_linker() -> Result<(), Box<dyn std::error::Error>> {
    use crate::adapter::stable_link::{ADMITTED_OBJECTS_ARGUMENT, NATIVE_LINKER_ARGUMENT, STORE_ARGUMENT};
    let objects = Path::new(r"C:\exchange\in\objects");
    let store = Path::new(r"C:\exchange\out\cache\objects\C\bakery\native-shared");
    let native = Path::new(r"C:\VC\bin\Hostx64\x64\link.exe");
    let arguments = super::governed_link_arguments("x86_64-pc-windows-msvc", objects, store, Some(native))?;
    let linker = crate::adapter::development_linker()?;
    assert_eq!(
        arguments,
        [
            format!("-Clink-arg={ADMITTED_OBJECTS_ARGUMENT}{}", objects.display()),
            format!("-Clinker={}", linker.display()),
            "-Clinker-flavor=msvc".into(),
            format!("-Clink-arg={NATIVE_LINKER_ARGUMENT}{}", native.display()),
            format!("-Clink-arg={STORE_ARGUMENT}{}", store.display()),
        ]
    );
    assert!(super::governed_link_arguments("x86_64-pc-windows-msvc", objects, store, None).is_err());
    let darwin = super::governed_link_arguments("aarch64-apple-darwin", objects, store, None)?;
    assert_eq!(
        darwin,
        [format!("-Clink-arg={ADMITTED_OBJECTS_ARGUMENT}{}", objects.display())]
    );
    assert!(super::governed_link_arguments("x86_64-unknown-freebsd", objects, store, Some(native))?.is_empty());
    Ok(())
}

/// Transfer the issued receipt through the selected placement and check that its refusal precedes codegen.
fn verify_received_selection_refusal(
    identity: &crate::identity::DriverIdentity,
    packet: &Path,
    products: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let issued = fs::read(packet)?;
    assert!(issued.starts_with(crate::frontend::POSITIONED_NATIVE_HANDOFF));
    let macro_reach = packet.with_extension("rustc-macro-reach");
    let governed = macro_reach.is_file();
    let sidecar = if governed {
        macro_reach
    } else {
        packet.with_extension("rustc-checked-stage")
    };
    let encoded = fs::read(&sidecar).map_err(|why| format!("read issued receipt {}: {why}", sidecar.display()))?;
    let (packet_digest, checked_stage) = if governed {
        let stage = incan_semantics_core::incan_call!(internal_models::decode_native_macro_reach(&encoded))?;
        (stage.packet_digest, stage.checked_stage)
    } else {
        let stage = incan_semantics_core::incan_call!(internal_models::decode_native_checked_stage(&encoded))?;
        (stage.packet_digest, Some(stage.checked_stage))
    };
    assert_eq!(packet_digest, hex::encode(Sha256::digest(&issued)));

    let refusal = if governed {
        let exchange = packet.parent().ok_or("test packet has no parent")?.join("exchange");
        let inputs = exchange.join("in");
        let outputs = exchange.join("out/products");
        fs::create_dir_all(&inputs)?;
        fs::create_dir_all(&outputs)?;
        let checked_stage = checked_stage.ok_or("issued receipt omitted its checked stage")?;
        fs::rename(checked_stage, inputs.join("checked"))?;
        fs::rename(products, inputs.join("records"))?;
        let request = inputs.join("request.rustc-handoff");
        fs::rename(packet, &request)?;
        let refusal = super::compile_packet(
            &request,
            Some(crate::frontend::CheckedWorker {
                identity,
                exchange: &exchange,
                link_options: &[],
                session: None,
            }),
        );
        assert_eq!(fs::read_dir(outputs)?.count(), 0);
        refusal
    } else {
        super::serve(&[packet.to_string_lossy().into_owned()])
    };
    match refusal {
        Err(reason) if reason.to_string().contains("does not name the accepted digest") => Ok(()),
        Err(reason) => Err(format!("native receipt refused for a different reason: {reason}").into()),
        Ok(()) => Err("the native reader accepted a different named selection".into()),
    }
}

/// Encode the legacy format with its original field order and empty optional companions.
/// The nested tuples add no framing in Postcard. This fixture has no legacy decoder.
fn legacy_packet(root: &Path) -> Result<Vec<u8>, postcard::Error> {
    let span = source_span("legacy.incn", 1, 1);
    let plan = Plan::new(Vec::new(), Vec::new(), Vec::new(), Vec::new(), span);
    postcard::to_allocvec(&(
        (
            plan,
            "legacy",
            root.join("legacy"),
            root,
            Vec::<String>::new(),
            root.join("sysroot"),
            Vec::<(String, PathBuf)>::new(),
            Vec::<PathBuf>::new(),
            Vec::<String>::new(),
            incan_driver::unit::ToolchainAccess::default(),
            None::<PathBuf>,
            crate::native_shared::InstalledNative::default(),
            incan_driver::unit::UnitKind::Program,
            true,
        ),
        (
            Vec::<crate::library_exports::LibraryFacade>::new(),
            None::<PathBuf>, // Plan report
            None::<super::PlanRecordProducts>,
            None::<Vec<u8>>,                 // Test roster
            None::<Vec<u8>>,                 // Capability catalog
            None::<(PathBuf, ())>,           // Loaf publication
            Vec::<(PathBuf, String)>::new(), // Checked sources
            None::<PathBuf>,                 // Captured sources
        ),
    ))
}

/// Reject a legacy whole-Plan packet at format admission, with no executable or published companions.
#[test]
fn checked_native_handoff_refuses_a_legacy_fixture_packet() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let packet = root.join("legacy.rustc-handoff");
    let bytes = legacy_packet(root)?;
    fs::write(&packet, &bytes)?;
    let refusal = super::serve(&[packet.to_string_lossy().into_owned()]);
    assert!(matches!(refusal, Err(reason) if reason.to_string() == "unsupported checked native handoff format"));
    assert_eq!(fs::read(&packet)?, bytes);
    assert_eq!(fs::read_dir(root)?.count(), 1);
    Ok(())
}

/// A handed-off compile watches the pipe its caller holds: a byte the caller writes changes nothing, and once the
/// caller's end closes, as it does when the caller's process ends, the watch returns, so the orphan exits.
#[test]
fn a_handed_off_compile_sees_its_caller_leave() -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;
    let (reader, mut writer) = std::io::pipe()?;
    let (left, observed) = std::sync::mpsc::channel();
    let watch = std::thread::spawn(move || {
        #[cfg(unix)]
        let caller = std::os::fd::AsRawFd::as_raw_fd(&reader);
        #[cfg(windows)]
        let caller = &reader;
        let _ = left.send(crate::rustc_process::caller_pipe_closed(caller));
        drop(reader);
    });
    writer.write_all(b"x")?;
    assert!(
        observed.recv_timeout(std::time::Duration::from_millis(200)).is_err(),
        "the watch ended while its caller was still there"
    );
    drop(writer);
    assert!(
        observed.recv_timeout(std::time::Duration::from_secs(30))?,
        "the watch missed its caller leaving"
    );
    watch.join().map_err(|_| "the watch panicked")?;
    Ok(())
}

/// The label of the owner's scope is accepted as the hand-off worker's last argument, and is neither one of its two
/// folders nor a link option.
#[test]
fn the_owner_scope_is_not_an_argument_of_the_handoff_worker() -> Result<(), Box<dyn std::error::Error>> {
    const SCOPE: &str = "--owner-scope=my folder:7/a.lock";
    let folder = tempfile::tempdir()?;
    let exchange = folder.path().display().to_string();
    let missing = folder.path().join("missing").display().to_string();
    let refusal = |arguments: &[&str]| -> Result<String, Box<dyn std::error::Error>> {
        let arguments = arguments
            .iter()
            .map(|&argument| argument.to_owned())
            .collect::<Vec<_>>();
        let refused = crate::rustc_process::serve_worker(&arguments);
        Ok(refused.err().ok_or("the worker started")?.to_string())
    };
    assert!(refusal(&[&exchange])?.starts_with("usage: "));
    assert!(refusal(&[&exchange, SCOPE])?.starts_with("usage: "));
    assert!(!refusal(&[&missing, "sysroot"])?.starts_with("usage: "));
    assert!(!refusal(&[&missing, "sysroot", SCOPE])?.starts_with("usage: "));

    let given = ["-Clink-arg=x".to_owned(), SCOPE.to_owned()];
    assert_eq!(crate::owner_scope::without_label(&given), &given[..1]);
    assert_eq!(crate::owner_scope::without_label(&given[..1]), &given[..1]);
    for untouched in [
        [SCOPE, "-Clink-arg=x"],
        ["-Clink-arg=x", "-Clink-arg=--owner-scope=my folder:"],
    ] {
        let untouched = untouched.map(str::to_owned);
        assert_eq!(crate::owner_scope::without_label(&untouched), &untouched);
    }
    Ok(())
}

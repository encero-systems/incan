//! The only rustc-private boundary: Incan declarations enter as AST items and bodies enter as MIR.

use crate::error::PlanError;
use crate::identity::DriverIdentity;
#[cfg(test)]
use crate::native_declarations::{DeclarationIndexes, DeclarationInputs};
use crate::native_macro_reach::NativeMacroReach;
use crate::native_requirements::NativeRequirements;
use crate::plan::{Carrier, Plan, PlanType};
use crate::spans::Sources;
use crate::{bodies, callees, declarations, types, union_debug, validation, value_enum_serde};
use incan_driver::unit::{ToolchainAccess, UnitKind};
use rustc_ast as ast;
use rustc_data_structures::steal::Steal;
use rustc_hir::def_id::LocalDefId;
use rustc_interface::interface;
use rustc_middle::mir::Body;
use rustc_middle::ty::{Ty, TyCtxt};
use rustc_session::config::Input;
use rustc_span::FileName;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

mod active_plan;
mod authored_diagnostics;
mod callbacks;
mod compilation_session;
mod completed_codegen;
mod development_allocator;
mod external_verification;
mod incremental_sessions;
mod late_adoptions;
mod late_clone_groups;
mod late_closure;
mod late_hir;
mod library_inlining;
mod library_verification;
mod location_object;
mod mixed;
mod native_caller_locations;
#[cfg(test)]
mod native_frames;
mod native_object_products;
mod query_inputs;
mod query_report;
mod rustc_queries;
pub(crate) mod stable_link;

pub(crate) use active_plan::PlanReader;
pub(crate) use active_plan::checked_frames::{CheckedNativeCompilation, CheckedNativeInputs, CheckedNativeReceipt};
pub(crate) use compilation_session::{CompilationSession, NativeArchiveReuse, NativePlacement};
pub(crate) use external_verification::{VerifiedExternals, verify_signature};
pub(crate) use late_hir::active as mixed_active;
pub(crate) use late_hir::is_incan as mixed_incan_definition;
pub(crate) use late_hir::item as mixed_plan_item;
use library_verification::{
    add_source_backed_declarations, has_opaque_return_abi, instantiate_generic_externals, native_bridge_items,
    native_static_items, verify_library_argument_profiles, verify_library_enum, verify_library_layouts,
    verify_planned_clone_bounds,
};
pub(crate) use mixed::{MixedArchive, MixedBodies, MixedCompiler, MixedDeclarations, MixedInputs, MixedRustSource};
pub(crate) use native_object_products::PREDECESSOR_LOCATOR;
pub(crate) use query_inputs::ExternalSite;
pub(crate) use rustc_queries::{active_plan, mixed_layout_type, recover};
use rustc_queries::{
    ensure_no_active_plan, install_active_plan, mir_built, native_alias_type, native_function_signature, refuse,
    replace_active_plan,
};

/// Serialize native compiles and the typed failure and extern-binding state they share.
static COMPILATION: Mutex<external_verification::VerifiedExternals> =
    Mutex::new(external_verification::VerifiedExternals::empty());
/// Typed errors raised while loading metadata or source locations survive rustc's fatal-error boundary.
static FAILURE: Mutex<Option<PlanError>> = Mutex::new(None);
/// Qualified development reuse requires tracked plan records and content-addressed Darwin link inputs.
const NATIVE_INCREMENTAL_QUALIFIED: bool = true;

/// Stable name of rustc's empty synthetic input; authored source spans are loaded separately from the native plan.
const SYNTHETIC_SOURCE_NAME: &str = "source";

/// Discard native signature proofs when the worker settles its retained state at the idle boundary.
pub(crate) fn release_external_verification() {
    if let Ok(mut compilation) = COMPILATION.lock() {
        *compilation = external_verification::VerifiedExternals::empty();
    }
}

/// Typed refusals and native compiler failures remain distinct at the executable boundary.
#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    /// The scalar plan violates its preflight contract.
    #[error(transparent)]
    Plan(#[from] PlanError),
    /// rustc refused the compilation after valid preflight input.
    #[error("native compilation failed")]
    Compilation,
    /// A previous failed invocation left synchronization state unusable.
    #[error("driver state is unavailable")]
    State,
    /// Crate or dependency arguments violate the native invocation contract.
    #[error("invalid native invocation: {0}")]
    Invocation(String),
}

/// Inject the prevalidated declarations after parsing an empty Incan crate root.
struct Callbacks {
    /// The unstable features the unit's description declares; this session enables them and no others.
    features: Vec<String>,
    library_facades: Arc<Vec<crate::library_exports::LibraryFacade>>,
    search: Vec<rustc_session::search_paths::SearchPath>,
    shared: Vec<String>,
    development: bool,
    loaded: Vec<(PathBuf, String)>,
    timing: crate::native_timing::Timing,
    rustc_started: std::time::Instant,
    codegen_started: Option<std::time::Instant>,
    /// The link's uniquely issued file and any earlier group admitted under the same private holder.
    completed_objects: Option<(std::fs::File, BTreeMap<String, stable_link::PreviousObject>)>,
    /// A program has no consumers of its item paths, so its callables may live in per-file modules. A library's paths
    /// are published, and a test harness selects each test by its module path.
    partition: bool,
    /// Record-backed definitions and tracked inputs transferred to the compiler thread at session creation.
    reader: Option<Arc<PlanReader>>,
    /// Requirements selected before entering the compiler, shared by AST and metadata readers.
    requirements: Arc<NativeRequirements>,
    /// Optional refined Plan rows, published only once rustc analysis succeeds.
    plan_report: Option<Result<crate::native_plan_report::PlanReport, String>>,
    external_verification: external_verification::VerifiedExternals,
    /// Select native macros after the synthetic root's exact extern declarations exist, before expansion.
    macro_selection: Option<MacroSelection>,
    deferred: Option<NativeMacroReach>,
    native_trace: Option<NativeTrace>,
}

/// Keep the request's trace identity through rustc's process-placement decision.
struct NativeTrace {
    output: PathBuf,
    span: tracing::Span,
}

/// Candidate bindings and the compiler identity from the same native invocation that will use them.
struct MacroSelection {
    retire: bool,
    /// The installed toolchain generation, whose macro libraries a unit may register without a governed compiler.
    toolchain: Option<PathBuf>,
    externs: Vec<(String, PathBuf)>,
    search: Vec<PathBuf>,
    sysroot: PathBuf,
    host: String,
}

/// Run the eager positioned fixture through the common native session for the checked-session comparison.
#[cfg(test)]
pub(crate) fn compile_positioned_fixture(
    plan: Plan,
    requirements: NativeRequirements,
    session: CompilationSession<'_>,
    compact_definitions: Vec<incan_mir_plan_native::AdmittedDefinition>,
    placement: NativePlacement<'_>,
) -> Result<Option<NativeMacroReach>, DriverError> {
    ensure_no_active_plan()?;
    let mut timing = crate::native_timing::Timing::requested();
    force_plan_failure_once()?;
    let features = declared_features(session.access)?;

    // ---- Validated source plan ----
    let indexes = DeclarationIndexes::new(&plan.functions, &plan.externals);
    let kind = session.kind;
    let report = session.plan_record_report;
    validate_compile_plan(&plan, &indexes, kind, session.crate_name)?;
    timing.mark("validated_plan");

    session.compile(requirements, features, timing, placement, |injected_bodies| {
        PlanReader::for_unit(
            plan,
            indexes,
            injected_bodies,
            report,
            compact_definitions,
            kind == UnitKind::Program,
        )
        .map_err(DriverError::Invocation)
    })
}

/// Admit the fixture plan and crate name before acquiring native compilation state.
#[cfg(test)]
fn validate_compile_plan(
    plan: &Plan,
    indexes: &DeclarationIndexes,
    kind: UnitKind,
    crate_name: &str,
) -> Result<(), DriverError> {
    let declarations = DeclarationInputs::from_plan(plan, indexes);
    write_validation_report(&declarations, &plan.functions, kind)?;
    validation::validate(&declarations, &plan.functions, kind != UnitKind::Program)?;
    validate_crate_name(crate_name)
}

/// Observe one completed native unit on the request thread that owns the invocation trace.
fn record_native_codegen(crate_name: &str, kind: UnitKind) {
    let _completed = tracing::trace_span!(
        target: "incan::invocation", "incan_rustc_driver::native_codegen_completed", crate_name, ?kind
    )
    .entered();
}

/// Check the crate spelling before it becomes part of rustc arguments or native artifact names.
fn validate_crate_name(crate_name: &str) -> Result<(), DriverError> {
    if crate_name.is_empty() || !crate_name.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
        return Err(DriverError::Invocation("crate name must be a Rust identifier".into()));
    }
    Ok(())
}

/// Publish the already observed dynamic library generations under the installed native store when it is present.
fn publish_loader_witness(
    output: &Path,
    callbacks: &Callbacks,
    shared: &[(String, PathBuf)],
    store: &Path,
    installed: &crate::native_shared::InstalledNative,
    identity: &DriverIdentity,
) -> Result<(), DriverError> {
    let observations = installed.store.as_deref().unwrap_or(store);
    crate::native_shared::write_witness(
        output,
        &callbacks.loaded,
        shared,
        observations,
        identity.target.ends_with("-apple-darwin"),
    )?;
    Ok(())
}

/// Keep the fixture's optional first-refusal report ahead of the validation result.
#[cfg(test)]
fn write_validation_report(
    declarations: &DeclarationInputs<'_>,
    bodies: &[incan_mir_plan_native::FunctionSlot],
    kind: UnitKind,
) -> Result<(), DriverError> {
    if let Some(path) = incan_driver::invocation_inputs::setting("INCAN_DIRECT_VALIDATION_REPORT") {
        let mut report = String::new();
        for refusal in validation::refusals(declarations, bodies, kind != UnitKind::Program) {
            report.push_str(&refusal.to_string().replace('\n', " "));
            report.push('\n');
        }
        std::fs::write(path, report)
            .map_err(|error| DriverError::Invocation(format!("cannot write native validation report: {error}")))?;
    }
    Ok(())
}

/// Run the ordinary compiler and collect its typed failure while the caller holds the compilation lease.
/// Discovery-only macro handoffs end before code generation; their teardown belongs to the discovery phase.
fn run_plan_compiler(args: &[String], callbacks: &mut Callbacks) -> Result<(), DriverError> {
    let capture = crate::native_timing::Capture::begin();
    let _locations = native_caller_locations::Scope::begin();
    crate::native_crates::release_extern_crates();
    let result = rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(args, callbacks));
    crate::native_crates::release_extern_crates();
    capture.finish(callbacks.codegen_started.map(|started| started.elapsed()));
    let boundary = if callbacks.deferred.is_some() {
        "rustc_macro_reach_teardown"
    } else {
        "rustc_codegen_link_teardown"
    };
    callbacks.timing.mark(boundary);
    if let Some(error) = FAILURE.lock().map_err(|_| DriverError::State)?.take() {
        return Err(DriverError::Plan(error));
    }
    result.map_err(|_| DriverError::Compilation)
}

/// Append the selected development and toolchain link flags in their ordinary rustc argument order.
fn append_native_linkage(
    args: &mut Vec<String>,
    shared: &[(String, PathBuf)],
    identity: &DriverIdentity,
    shared_store: Option<&Path>,
    links_sysroot: bool,
) -> Result<(), DriverError> {
    if let Some(store) = shared_store {
        // Rustc's relative `-Crpath` entries would name the store from the staged output, not from the viewed copy.
        args.push("-Cprefer-dynamic".into());
        // Rustc already constructs the native Darwin invocation; bypass the C driver's extra process for edits.
        // The development linker gives every object a content-derived store path before forwarding the otherwise
        // unchanged argument vector to ld. Darwin records those paths in the debug map.
        let darwin = identity.target.ends_with("-apple-darwin");
        if darwin {
            let linker = development_linker().map_err(|error| {
                DriverError::Invocation(format!("cannot locate stable development linker: {error}"))
            })?;
            args.push(format!("-Clinker={}", linker.display()));
            args.push("-Clinker-flavor=ld".into());
            args.push(format!("-Clink-arg={}{}", stable_link::STORE_ARGUMENT, store.display()));
        }
        // The executable is linked in the bakery and run from a copy elsewhere, so its carriers are found through
        // absolute search paths into the carrier store of the installation that provided them.
        args.extend(absolute_rpaths(shared, identity, darwin));
    }
    if links_sysroot {
        args.extend(sysroot_linkage(identity));
    }
    Ok(())
}

/// The linker option by which Oven names the directory that Darwin's linker leaves out of a debug map.
const OBJECT_PREFIX_ARGUMENT: &str = "-Clink-arg=-Wl,-oso_prefix,";

/// Use a stable crate identity for a program or library whose every function has a record input: the content
/// metadata a unit otherwise carries (`incan-unit-`, or a library's whole-plan `incan-library-plan-` digest that the
/// archive-reuse receipt keeps) would make rustc start a new incremental crate directory on every edit. Only the
/// holder of its private output uses the associated incremental session. A contender still compiles to its requested
/// output. The session is named by the crates the unit links (`linked`) as well, see [`incremental_session`].
/// `state` is the directory that keeps the unit's native state between builds. A compile that was given none, such as
/// a contained one without a session of its own, takes the stable identity and keeps nothing.
fn native_incremental(
    args: &mut Vec<String>,
    crate_name: &str,
    toolchain: &str,
    target: &str,
    state: Option<&Path>,
    linked: &[(String, PathBuf)],
) -> Result<Option<PrivateOutput>, DriverError> {
    args.retain(|argument| !argument.starts_with("-Cmetadata=incan-"));
    let compiler = native_objects_generation(toolchain)?;
    let compiler = compiler.trim_start_matches("sha256:");
    let mut private = match state {
        Some(state) => PrivateOutput::acquire(state, crate_name, compiler)?,
        None => None,
    };
    let metadata = incan_semantics_core::semantic_digest::semantic_digest(&vec![
        crate_name.to_owned(),
        toolchain.to_owned(),
        target.to_owned(),
    ])
    .map_err(|error| DriverError::Invocation(format!("cannot fingerprint crate identity: {error}")))?;
    args.push("-C".into());
    args.push(format!("metadata={}", metadata.trim_start_matches("sha256:")));
    if let Some((held, state)) = private.as_mut().zip(state) {
        let incremental = held.incremental_session(state, crate_name, compiler, linked)?;
        args.push("-C".into());
        args.push(format!("incremental={}", incremental.display()));
        held.session = Some(incremental);
        held.redirect(args);
    }
    Ok(private)
}

/// Name the native objects one compiler writes. Older writers must not populate or retire the receipt-compatible
/// session, its private link output or its frame headers.
fn native_objects_generation(toolchain: &str) -> Result<String, DriverError> {
    incan_semantics_core::semantic_digest::semantic_digest(&("incan.native-objects/1", toolchain))
        .map_err(|error| DriverError::Invocation(format!("cannot fingerprint compiler identity: {error}")))
}

/// The directory beside a unit's plan report that keeps the native state of one crate and compiler between builds.
pub(crate) fn native_state_directory(
    report: &Path,
    crate_name: &str,
    toolchain: &str,
) -> Result<Option<PathBuf>, DriverError> {
    let Some(parent) = report.parent() else {
        return Ok(None);
    };
    let compiler = native_objects_generation(toolchain)?;
    let compiler = compiler.trim_start_matches("sha256:");
    Ok(Some(private_output_directory(parent, crate_name, compiler)))
}

/// Name a crate's private output directory beside its unit's incremental session.
fn private_output_directory(parent: &Path, crate_name: &str, compiler: &str) -> PathBuf {
    parent.join(format!(".{crate_name}.{compiler}.rustc-output"))
}

/// The private output of a program compiled with native incremental reuse, named by its crate and compiler alone.
/// rustc's output filenames are an input of every codegen unit, so compiling to the build's own staging path would
/// make every unit's code stale on every edit; the executable is published to the requested output afterwards. The
/// lock keeps a concurrent compilation of the same crate on its own requested output.
struct PrivateOutput {
    path: PathBuf,
    _lock: std::fs::File,
    session: Option<PathBuf>,
}

impl PrivateOutput {
    /// Hold the private output beside the unit's incremental directory, or none while another compilation holds it.
    fn acquire(parent: &Path, crate_name: &str, compiler: &str) -> Result<Option<Self>, DriverError> {
        let failed =
            |error: std::io::Error| DriverError::Invocation(format!("cannot hold private native output: {error}"));
        let directory = private_output_directory(parent, crate_name, compiler);
        std::fs::create_dir_all(&directory).map_err(failed)?;
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(directory.join(".lock"))
            .map_err(failed)?;
        match lock.try_lock() {
            Ok(()) => Ok(Some(Self {
                path: directory.join(crate_name),
                _lock: lock,
                session: None,
            })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(error)) => Err(failed(error)),
        }
    }

    /// Point rustc's output argument at the private output. A debug map leaves out the directory its objects were
    /// written in, so the prefix that Darwin's linker removes from their names follows the output.
    fn redirect(&self, args: &mut [String]) {
        if let Some(position) = args.iter().position(|argument| argument == "-o")
            && let Some(slot) = args.get_mut(position + 1)
        {
            *slot = self.path.to_string_lossy().into_owned();
        }
        if let Some(state) = self.path.parent().and_then(Path::parent) {
            for prefix in args
                .iter_mut()
                .filter(|argument| argument.starts_with(OBJECT_PREFIX_ARGUMENT))
            {
                *prefix = format!("{OBJECT_PREFIX_ARGUMENT}{}/", state.display());
            }
        }
    }

    /// Atomically publish the executable, staging a copy beside the output when the incremental session is on another
    /// volume. When the development link has stored every unit object by its content, the objects are removed: each
    /// is a hard link to a work product the incremental session keeps, which the next build's codegen would
    /// otherwise write over in place.
    fn publish(&self, output: &Path, objects_stored: bool) -> Result<(), DriverError> {
        let failed = |error: std::io::Error| {
            DriverError::Invocation(format!(
                "cannot publish private native output {} at {}: {error}",
                self.path.display(),
                output.display()
            ))
        };
        match std::fs::rename(&self.path, output) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => {
                let parent = output.parent().ok_or_else(|| {
                    failed(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "output has no directory",
                    ))
                })?;
                let staged = tempfile::NamedTempFile::new_in(parent).map_err(failed)?;
                std::fs::copy(&self.path, staged.path()).map_err(failed)?;
                staged.persist(output).map_err(|error| failed(error.error))?;
                std::fs::remove_file(&self.path).map_err(failed)?;
            }
            Err(error) => return Err(failed(error)),
        }
        let Some(directory) = self.path.parent().filter(|_| objects_stored) else {
            return Ok(());
        };
        for entry in std::fs::read_dir(directory).map_err(failed)? {
            let path = entry.map_err(failed)?.path();
            if path.extension().is_some_and(|extension| extension == "o") {
                std::fs::remove_file(&path).map_err(failed)?;
            }
        }
        Ok(())
    }
}

/// Force one malformed-plan failure for the end-to-end refusal-retention contract, consuming the named sentinel.
/// An absent sentinel leaves ordinary compilation unchanged; a sentinel that cannot be consumed is a host failure.
fn force_plan_failure_once() -> Result<(), DriverError> {
    let Some(path) = incan_driver::invocation_inputs::setting("INCAN_TEST_PLAN_FAILURE_ONCE") else {
        return Ok(());
    };
    match std::fs::remove_file(&path) {
        Ok(()) => Err(DriverError::Plan(PlanError::Invalid {
            function: "test seam".into(),
            reason: "forced toolchain plan failure".into(),
        })),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(DriverError::Invocation(format!(
            "cannot consume one-shot plan failure {}: {error}",
            Path::new(&path).display()
        ))),
    }
}

/// The program a development link runs as its linker: the dedicated `incan-link` installed beside this driver under
/// the same suffix, or this driver itself where none is installed. The dedicated program is small and never relinked,
/// so a link pays neither the driver's start nor a first-run check.
pub(crate) fn development_linker() -> std::io::Result<PathBuf> {
    let driver = std::env::current_exe()?;
    if let Some(suffix) = driver
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("incan-rustc-driver"))
    {
        let linker = driver.with_file_name(format!("incan-link{suffix}"));
        if linker.is_file() {
            return Ok(linker);
        }
    }
    Ok(driver)
}

/// Preserve the ordinary native argument sequence; optional development linkage is appended only by its caller.
/// Overflow checks follow the unit profile: on in debug, off in release.
fn compilation_arguments(
    crate_name: &str,
    output: &Path,
    identity: &DriverIdentity,
    kind: UnitKind,
    overflow_checks: bool,
    externs: &[(String, PathBuf)],
    edition: &str,
    source: &str,
) -> Vec<String> {
    let overflow = if overflow_checks { "yes" } else { "no" };
    let optimization = optimization_level(overflow_checks);
    let debuginfo = debuginfo(kind, overflow_checks);
    let mut args = vec![
        "incan-rustc-driver".into(),
        "--sysroot".into(),
        identity.sysroot.to_string_lossy().into_owned(),
        "--crate-name".into(),
        crate_name.into(),
        "--edition".into(),
        edition.into(),
        "--cap-lints".into(),
        "allow".into(),
        "-C".into(),
        format!("overflow-checks={overflow}"),
        "-C".into(),
        format!("opt-level={optimization}"),
        "-C".into(),
        format!("debuginfo={debuginfo}"),
        "-o".into(),
        output.to_string_lossy().into_owned(),
        // A named input is never read: the callback installs the source-free root without consuming stdin. Its name
        // is stable because authored spans are loaded from the plan and remapped independently.
        source.into(),
    ];
    if kind == UnitKind::Library {
        args.extend(["--crate-type".into(), "lib".into()]);
    }
    if kind == UnitKind::Test {
        args.push("--test".into());
        if overflow_checks && identity.target.contains("-linux-") {
            // Compress the debug metadata linked from dependencies as well as that emitted for this unit.
            args.push("-Clink-arg=-Wl,--compress-debug-sections=zlib".into());
        }
    }
    if let Some(split) = split_debuginfo(kind, debuginfo, &identity.target) {
        args.push(format!("-Csplit-debuginfo={split}"));
    }
    args.extend(crate::cross_target::extern_arguments(externs));
    args
}

/// Leave a development executable's debug information in its objects, except on Apple targets, whose debug map names
/// the objects the development link keeps. Elsewhere a split writes each codegen unit's `.dwo` under a name carrying
/// rustc's per-invocation suffix, which the executable records, so a warm and a cold build of one source would differ.
fn split_debuginfo(kind: UnitKind, debuginfo: &str, target: &str) -> Option<&'static str> {
    (kind != UnitKind::Library && debuginfo != "0" && target.ends_with("-apple-darwin")).then_some("unpacked")
}

/// Select unoptimized native code for the debug profile and optimized native code for the release profile.
fn optimization_level(overflow_checks: bool) -> &'static str {
    if overflow_checks { "0" } else { "3" }
}

/// Keep source locations for debug tests, full debugger metadata for other debug units, and none for release.
fn debuginfo(kind: UnitKind, overflow_checks: bool) -> &'static str {
    match (kind, overflow_checks) {
        (_, false) => "0",
        (UnitKind::Test, true) => "line-tables-only",
        (_, true) => "2",
    }
}

/// The unstable features a unit's description declares, each a Rust identifier the crate root enables.
fn declared_features(access: &ToolchainAccess) -> Result<Vec<String>, DriverError> {
    let identifier = |name: &str| {
        name.chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
            && name.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    };
    access
        .unstable_features
        .iter()
        .map(|name| {
            if identifier(name) {
                Ok(name.clone())
            } else {
                Err(DriverError::Invocation(format!(
                    "unit declares unstable feature `{name}`, which is not a Rust identifier"
                )))
            }
        })
        .collect()
}

/// An executable that links declared toolchain libraries loads them from the verified sysroot at run time, with the
/// standard library they were built with. Rustc links every crate it has as a shared library dynamically, and the
/// runtime search path names the sysroot's `lib` before its target libraries, so a toolchain library loaded from `lib`
/// finds the libraries it loads itself.
fn sysroot_linkage(identity: &DriverIdentity) -> Vec<String> {
    let libraries = identity.sysroot.join("lib");
    let target = identity.sysroot.join("lib/rustlib").join(&identity.target).join("lib");
    let mut args = vec![
        "-Cprefer-dynamic".to_owned(),
        format!("-Lnative={}", libraries.display()),
    ];
    for directory in [&libraries, &target] {
        args.push(format!("-Clink-arg=-Wl,-rpath,{}", directory.display()));
    }
    args
}

/// Absolute run-time search paths for a shared-linkage executable: the directory of each shared carrier, in its
/// installation's carrier store, and the toolchain's standard library directory. A viewed copy of the executable loads
/// them wherever it is placed. Proc-macro and other compile-time libraries are never loaded at run time, so their
/// directories are not searched.
pub(crate) fn absolute_rpaths(linked: &[(String, PathBuf)], identity: &DriverIdentity, darwin: bool) -> Vec<String> {
    let mut directories: Vec<PathBuf> = vec![identity.sysroot.join("lib/rustlib").join(&identity.target).join("lib")];
    for (_, path) in linked {
        let shared = matches!(path.extension().and_then(|e| e.to_str()), Some("dylib" | "so"));
        if let (true, Some(parent)) = (shared, path.parent()) {
            if !directories.iter().any(|known| known == parent) {
                directories.push(parent.to_path_buf());
            }
        }
    }
    let mut args = Vec::new();
    for directory in directories {
        if darwin {
            args.push("-Clink-arg=-rpath".into());
            args.push(format!("-Clink-arg={}", directory.display()));
        } else {
            args.push(format!("-Clink-arg=-Wl,-rpath,{}", directory.display()));
        }
    }
    args
}

#[cfg(test)]
mod callable_fixture;
#[cfg(test)]
#[path = "adapter/fixture_prelude.rs"]
mod fixture_prelude;

#[cfg(test)]
pub(crate) mod tests;

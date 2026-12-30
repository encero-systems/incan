//! Shared CLI-session source-to-Body-IR glue. All Body-IR-to-plan decisions belong to the Incan lowering Loaf.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::dependency_report::RootOrigin;
use crate::rustc_process::PlanRecordProducts;
use incan_driver::body_ir::{load_loaf_modules, required_loaf_identities};
use incan_driver::diagnostics::{CliDiagnosticFailure, capture_warning_output};
use incan_driver::loaf_publication::{
    LoafSurfaceFragments, PublicationFacts, prepare_executable_fragments, prepare_loaf_publication,
    publish_native_unions, report_uncovered_declarations, write_loaf,
};
use incan_driver::modules::collect_modules_detailed_with_session;
use incan_driver::session::{CompilationAnalysis, CompilationSession, RustFactsSetup};
use incan_driver::unit::{UnitDescription, UnitKind, UnitLoaf};
use incan_frontend::ast::{DecoratorArg, DecoratorArgValue, Expr, Literal};
use incan_frontend::library_manifest::LibraryManifest;
use incan_frontend::library_manifest::package_internal::MissingProgramEntry;
use incan_frontend::loaf_index::{LoafIndex, LoafNativeClosure, NativeAnchors};
use incan_frontend::parsed_module::ParsedModule;
use incan_lang::lang::derives::{self, DeriveId};
use incan_lowering::{
    PlanAdmissions, RecordedLayouts, RefusalPlanning, RuntimeInputs, RuntimeRequirement, SourceInputs, UnitAttempt,
    layout_runtime_requirements, program_refusals, resume_selected_runtime_plan, start_unit_plan,
};
use incan_semantics_core::body_ir::{
    BodyIrModule, LinkedStaticAccessors, LoafCallable, NativeUnionDeclaration, NominalDeclaration,
};
use incan_semantics_core::executable_representation::PreparedSurface;
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolOrigin};

mod callable_crumb;
mod callable_products;
mod check_failure;
pub(crate) mod check_observation;
#[cfg(test)]
pub(crate) mod checked_module_archive;
pub(crate) mod checked_program;
mod declaration_validation;
pub(crate) mod decoded_pages;
mod graph_body_output;
mod graph_body_pages;
mod graph_scope_access;
mod namespace_admission;
mod namespace_auxiliary;
mod namespace_crumb;
mod namespace_executable;
mod namespace_layout_pages;
pub(crate) mod namespace_pages;
mod namespace_preparation;
mod native_body_reads;
mod native_loaf_receipt;
mod signature_documentation;
pub(crate) mod source_keys;
mod unit_compilation;

pub(crate) use check_failure::CheckFailure;
use checked_program::{
    RuntimeDependencyContext, apply_runtime_requirements, checked_modules, prepare_runtime_layouts,
    prepare_runtime_requirements, satisfy_runtime_requirements,
};
use declaration_validation::{validate_module_declarations, validate_retained_storage};
use graph_body_pages::read_graph_body_records;
use unit_compilation::compile_unit;
#[cfg(test)]
pub(crate) use unit_compilation::qualify_positioned_packet;
pub(crate) use unit_compilation::{CheckedWorker, POSITIONED_NATIVE_HANDOFF, compile_positioned_handoff};
#[cfg(test)]
pub(crate) use unit_compilation::{prepare_fixture_native, prepare_fixture_sibling_scalar};

/// Environment variable naming the file where the census receives every refusal of one compilation, one per line.
///
/// Unset, compilation reports only its first refusal, as it always has. Set, the driver also lowers every body on its
/// own and writes each body's first refusal there before compiling as usual, so one refused body cannot hide another.
const REFUSAL_REPORT: &str = "INCAN_DIRECT_REFUSAL_REPORT";

/// An optional side channel for semantic CLI failures, distinct from unsupported lowering or malformed plans.
const SEMANTIC_REPORT: &str = "INCAN_DIRECT_SEMANTIC_REPORT";

/// The receipt `--unit --certify PATH` writes when unchanged inputs reproduce the compilation's refusal exactly.
const REFUSAL_CERTIFICATE: &str = "incan.compiler-refusal/1\n";

/// Where a compilation certifies a known deterministic refusal, which permits Oven to retain it; never an arbitrary
/// failure. Without `--certify PATH` it certifies nothing. The path travels with the request, so a short-lived process
/// and the resident worker certify the same outcomes, and it crosses a rustc handoff to the process that runs rustc.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct RefusalReceipt(Option<PathBuf>);

impl RefusalReceipt {
    /// Certify a refusal that unchanged inputs reproduce. A receipt that cannot be written only means the next
    /// unchanged compilation runs again.
    pub(crate) fn deterministic(&self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::write(path, REFUSAL_CERTIFICATE);
        }
    }

    /// Certify refusals derived from checked source, excluding selected product or report I/O failures.
    fn lowering(&self, error: &incan_lowering::LoweringError) {
        use incan_lowering::LoweringError::{Loaf, Refused};
        if matches!(error, Refused(_) | Loaf(_)) {
            self.deterministic();
        }
    }

    /// Keep resource and source-reading failures retryable; only source diagnostics authorize replay. The failure
    /// stays whole for the command that renders it.
    fn diagnostic(&self, failure: CliDiagnosticFailure) -> CheckFailure {
        if failure.reproducible() {
            self.deterministic();
        }
        CheckFailure::Diagnostics(Box::new(failure))
    }

    /// Report, certify and name the one refusal a program without a selected main receives on every lowering route. A
    /// report that cannot be written is its own failure, which certifies nothing.
    fn missing_entrypoint(&self, source: &Path) -> Box<dyn std::error::Error> {
        if let Err(error) = report_missing_entrypoint(source) {
            return error;
        }
        self.deterministic();
        SourceFailure::from(MissingProgramEntry).into()
    }

    /// Append the warnings of a successful stage to this invocation's private companion. An empty companion
    /// certifies silent stages. The caller admits it only after normal compilation and input validation.
    fn checked_warnings<T, E>(&self, check: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
        let Some(certificate) = self.0.as_ref().filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "warning-certificate")
        }) else {
            return check();
        };
        let (result, warnings) = capture_warning_output(check);
        let warnings = warnings.concat();
        eprint!("{warnings}");
        if result.is_ok() {
            let mut companion = certificate.as_os_str().to_os_string();
            companion.push(".warnings");
            let _ = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(companion)
                .and_then(|mut file| std::io::Write::write_all(&mut file, warnings.as_bytes()));
        }
        result
    }
}

/// A checked program failure that occurs before an executable can exist.
#[derive(Debug, thiserror::Error)]
enum SourceFailure {
    /// Feature projection and checked lowering completed, but the selected entry module declares no main. The words
    /// are the library program-entry list's own refusal.
    #[error(transparent)]
    MissingEntrypoint(#[from] MissingProgramEntry),
}

/// Bind a genuine missing-entrypoint outcome to the exact input, keeping both program streams free of report bytes.
fn report_missing_entrypoint(source: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let Some(path) = incan_driver::invocation_inputs::setting(SEMANTIC_REPORT) else {
        return Ok(());
    };
    let source = std::fs::read_to_string(source)?;
    let report = serde_json::json!({
        "schema_version": 1,
        "kind": "missing_entrypoint",
        "source_digest": format!("sha256:{}", hex::encode(Sha256::digest(source.as_bytes()))),
    });
    std::fs::write(path, serde_json::to_vec(&report)?)?;
    Ok(())
}

/// Write refusals to the file [`REFUSAL_REPORT`] names, one per line; without the variable this does nothing.
fn write_refusal_report(refusals: &[String]) -> Result<(), std::io::Error> {
    let Some(path) = incan_driver::invocation_inputs::setting(REFUSAL_REPORT) else {
        return Ok(());
    };
    let mut text = String::new();
    for refusal in refusals {
        text.push_str(&refusal.replace('\n', " "));
        text.push('\n');
    }
    std::fs::write(path, text)
}

/// Checked owning modules and their source provenance, with one explicit native entry module.
struct CheckedProgram {
    /// Encoded exact documentation reads, for the native fact and checker graph publication.
    signature_documentation: Option<Vec<u8>>,
    /// Pure Incan library source spans to normalize after all checked diagnostics complete.
    native_documentation: Arc<crate::spans::NativeDocumentation>,
    /// Authored files admitted by Oven and identified by the module that checks their exact bytes.
    authored_declaration_sources: incan_frontend::library_manifest::compiler_records::AuthoredDeclarationSources,
    /// The concrete callable bodies checked across this activation's actual attempts.
    body_evaluations: usize,
    /// Invocation-local producer evidence for self-contained scalar native function products.
    cacheable_bodies: Vec<(incan_semantics_core::CompilerNodeId, String)>,
    /// Existing checker authority for selected generic methods, without source positions in their stable names.
    member_owners: BTreeMap<CanonicalSymbolId, String>,
    retained_namespaces: Vec<checked_program::RetainedNamespaceBody>,
    /// Preparation facts for restored editable sources, shared with the selected namespace's Plan reader.
    namespace_planning: namespace_preparation::SelectedNamespaces,
    /// Checked locator updates to apply to the retained planning records for each authored source.
    rebound_calls: incan_driver::body_ir::NamespaceRebindings,
    /// Exact selected executable payloads of authored modules whose declarations are already prepared.
    deferred_namespaces: BTreeMap<String, incan_driver::session::DeferredNamespace>,
    /// Position of the original authored callables in the entry module's current linked catalog.
    authored_callable_start: Option<usize>,
    dependencies: RuntimeDependencyContext,
    modules: Vec<BodyIrModule>,
    sources: Vec<String>,
    files: Vec<String>,
    captured_source_paths: BTreeSet<String>,
    entry: usize,
    /// The first of the program's own modules; the Loaf declarations it reaches come before it.
    own: usize,
    /// Number of reached dependency modules at the front; prepared layout modules between this and `own` survive
    /// retries.
    dependency_modules: usize,
    /// Standard native closures constrain linking only when this checked declaration closure reaches their package.
    /// Each reached package keeps the requester chains of the declarations that entered it.
    reached_loaves: BTreeMap<String, Vec<Vec<CanonicalSymbolId>>>,
    /// A library unit's manifest, which its executable representation completes once the unit compiles (DD-0007).
    manifest: Option<LibraryManifest>,
    /// Compatibility graph bytes for a caller that has not opted into separate requested publication.
    graph: Option<Vec<u8>>,
    /// Session-collected test cases; lowering receives their entries and Oven receives their outcome policy.
    tests: Vec<crate::test_unit::CollectedTest>,
    /// Checked capability declarations for this executable's launch policy resolution.
    capabilities: Vec<incan_semantics_core::authority::CapabilityGrantDeclaration>,
}

/// Exact caller-declared native libraries and their dependency search directories.
pub(crate) struct Dependencies {
    /// The native libraries the unit links, as `--extern CRATE=RLIB` pairs.
    pub(crate) externs: Vec<(String, PathBuf)>,
    /// The directories that resolve those libraries' own dependencies.
    pub(crate) directories: Vec<PathBuf>,
    /// The ABI caches Oven names in the unit description: the toolchain's standard crates and each compiled unit's.
    pub(crate) rust_abi: Vec<PathBuf>,
    /// Compatibility for bootstrap invocations that select a library with `--library`.
    library: bool,
    /// Compatibility for a compiler generation whose Oven still requires graphs in native publications.
    collect_codegraph: bool,
    /// Describe a source interface for inspection: keep private registries, named by their source modules
    /// (`--inspection`). Ordinary publication and compilation leave it unset.
    pub(crate) inspection: bool,
    /// Arguments Oven passes to rustc unchanged (`--rustc-arg`): the pinned target's link policy (DD-0008).
    rustc_args: Vec<String>,
    /// The native reuse candidate and exact input scope Oven authenticated for this library.
    native_library_reuse: Option<crate::library_native_reuse::Request>,
    /// The authored Rust root resolved with this unit's Incan declarations.
    mixed_rust: Option<crate::adapter::MixedRustSource>,
    /// A development executable may link exact native carriers from this immutable store.
    shared_native: Option<PathBuf>,
    /// The installation's carrier store, home, crates and search-path link tools, which Oven selects.
    installed_native: crate::native_shared::InstalledNative,
    /// Separate graph-selected checker values supplied by the engine; these bytes never enter the unit description.
    graph_body_records: incan_frontend::checker_records::GraphBodyRecords,
    /// The same project namespaces used by the checker, available for layout publication after checking ends.
    namespace_pages: Option<Arc<namespace_pages::NamespacePages>>,
    /// Optional invocation output for freshly produced checker values; it is not a compilation input.
    graph_body_output: Option<PathBuf>,
    /// The native library activation's private checked-body count companion.
    compile_body_count_report: Option<PathBuf>,
    /// Enable declaring-library publication of open native callables.
    open_native_callables: bool,
    /// Cold-library paths to match against the checked declarations in the same compiler activation.
    caller_activation: Option<crate::rust_caller_demand::Activation>,
    /// Request-local directory for actual plan-function producer evaluations and reuses.
    plan_record_report: Option<PathBuf>,
    /// Bakery-selected plan-function products; private target caches are never record authority.
    plan_record_products: Option<PlanRecordProducts>,
    /// The current home's toolchain and bakery roots, which anchor native-closure references (`--toolchain-root`,
    /// `--bakery-root`). A root Oven does not name leaves paths under it absolute.
    pub(crate) anchors: NativeAnchors,
}

impl Dependencies {
    /// Select the frozen Rust record sets from this unit's authenticated native dependencies.
    pub(crate) fn rust_facts(&self) -> RustFactsSetup {
        RustFactsSetup {
            caches: self.rust_abi.clone(),
            local_headers: None,
        }
    }

    /// The target Oven selects in the forwarded rustc arguments, when it is not the compiler's host.
    pub(crate) fn compilation_target(&self) -> Option<String> {
        let mut arguments = self.rustc_args.iter();
        while let Some(argument) = arguments.next() {
            if let Some(target) = argument.strip_prefix("--target=") {
                return Some(target.to_owned());
            }
            if argument == "--target" {
                return arguments.next().cloned();
            }
        }
        None
    }

    /// The products the current invocation keeps live through Plan publication and native compilation.
    fn plan_products(&self) -> Option<&Path> {
        self.plan_record_products
            .as_ref()
            .map(|products| products.root.as_path())
    }

    /// The engine's graph-selected checker values, which a check installs exactly as a build does.
    pub(crate) fn graph_body_records(&self) -> incan_frontend::checker_records::GraphBodyRecords {
        self.graph_body_records.clone()
    }

    /// Whether the unit compiles its own Rust crate together with its Incan sources.
    pub(crate) fn mixes_rust(&self) -> bool {
        self.mixed_rust.is_some()
    }

    /// Whether this activation must publish checker products as well as diagnostics.
    pub(crate) fn requests_graph_body_output(&self) -> bool {
        self.graph_body_output.is_some()
    }
}

/// Read exact artifacts from Oven's unit description and parse compilation options. Native inputs cannot be
/// overridden by command-line flags, so checking, facts extraction, and compilation share one source.
pub(crate) fn dependencies(unit: &UnitDescription, arguments: &[String]) -> Result<Dependencies, String> {
    dependencies_with_check_products(unit, arguments, false)
}

/// Also retain authenticated namespaces when a check is publishing the graph products of a program.
pub(crate) fn dependencies_with_check_products(
    unit: &UnitDescription,
    arguments: &[String],
    checking: bool,
) -> Result<Dependencies, String> {
    parse_dependencies(unit, arguments, checking, false)
}

/// Read the same native options for an original compile and its checker-product readers.
fn parse_dependencies(
    unit: &UnitDescription,
    arguments: &[String],
    checking: bool,
    allow_provider_body_count: bool,
) -> Result<Dependencies, String> {
    let externs = exact_unit_externs(unit, crate::cross_target::selects_other_target(arguments))?;
    let mut options = ParsedNativeOptions {
        collect_codegraph: true,
        ..Default::default()
    };
    let mut remaining = arguments.iter();
    while let Some(option) = remaining.next() {
        if option == "--library" {
            options.library = true;
            continue;
        }
        if option == "--inspection" {
            options.inspection = true;
            continue;
        }
        if option == "--no-codegraph" {
            options.collect_codegraph = false;
            continue;
        }
        if option == "--open-native-callables" && !checking {
            options.open_native_callables = true;
            continue;
        }
        let value = remaining.next().ok_or_else(|| format!("missing value for {option}"))?;
        match option.as_str() {
            "--rustc-arg" => options.rustc_args.push(value.clone()),
            "--rust-caller-activation" if allow_provider_body_count && options.caller_activation.is_none() => {
                options.caller_activation = Some(crate::rust_caller_demand::Activation::read(Path::new(value))?);
            }
            "--native-library-reuse-request"
                if options.native_library_reuse.is_none() && unit.kind == UnitKind::Library =>
            {
                options.native_library_reuse = Some(crate::library_native_reuse::Request::read(Path::new(value))?);
            }
            "--mixed-rust-request" if options.mixed_rust.is_none() => {
                options.mixed_rust = Some(crate::adapter::read_mixed_request(Path::new(value))?);
            }
            "--shared-native" => options.shared_native = Some(PathBuf::from(value)),
            "--installed-native" => options.installed_native.store = Some(PathBuf::from(value)),
            "--installed-home" => options.installed_native.home = Some(PathBuf::from(value)),
            "--installed-extern" => {
                options.installed_native.externs.insert(value.clone());
            }
            "--link-tool" => options.installed_native.tools.push(PathBuf::from(value)),
            "--graph-body-records" => options.graph_body_directory = Some(Path::new(value)),
            "--graph-body-output" => options.graph_body_output = Some(PathBuf::from(value)),
            "--checked-body-counts" => {
                if !allow_provider_body_count {
                    return Err("the compilation count companion requires --unit".into());
                }
                if options.compile_body_count_report.is_some() {
                    return Err("checked-body count report was supplied more than once".into());
                }
                options.compile_body_count_report = Some(PathBuf::from(value));
            }
            "--plan-record-report" => options.plan_record_report = Some(PathBuf::from(value)),
            "--plan-record-products" => options.plan_record_products = Some(PathBuf::from(value)),
            "--plan-module-selection-digest" => {
                if options.plan_module_selection.is_some() {
                    return Err("plan module selection digest was supplied more than once".into());
                }
                options.plan_module_selection = Some(canonical_sha256(value)?);
            }
            "--toolchain-root" => options.anchors.toolchain = Some(PathBuf::from(value)),
            "--bakery-root" => options.anchors.bakery = Some(PathBuf::from(value)),
            _ => return Err(format!("unknown native source option {option}")),
        }
    }
    options.admit(unit, externs, checking)
}

/// Read one request file once within the shared Crumb envelope's 64 MiB boundary, including a growing file.
pub(crate) fn native_request_bytes(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    const LIMIT: u64 = 64 * 1024 * 1024;
    let file = std::fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if u64::try_from(bytes.len()).map_err(|error| error.to_string())? > LIMIT {
        return Err("native compile request exceeds its byte boundary".into());
    }
    Ok(bytes)
}

/// Decoded native command options before checking cross-option constraints and opening any graph pages.
#[derive(Default)]
struct ParsedNativeOptions<'a> {
    library: bool,
    collect_codegraph: bool,
    inspection: bool,
    rustc_args: Vec<String>,
    native_library_reuse: Option<crate::library_native_reuse::Request>,
    mixed_rust: Option<crate::adapter::MixedRustSource>,
    shared_native: Option<PathBuf>,
    installed_native: crate::native_shared::InstalledNative,
    graph_body_directory: Option<&'a Path>,
    graph_body_output: Option<PathBuf>,
    compile_body_count_report: Option<PathBuf>,
    open_native_callables: bool,
    caller_activation: Option<crate::rust_caller_demand::Activation>,
    plan_record_report: Option<PathBuf>,
    plan_record_products: Option<PathBuf>,
    plan_module_selection: Option<[u8; 32]>,
    anchors: NativeAnchors,
}

impl ParsedNativeOptions<'_> {
    /// Check relationships before opening the unit's selected graph pages.
    fn admit(
        self,
        unit: &UnitDescription,
        externs: Vec<(String, PathBuf)>,
        checking: bool,
    ) -> Result<Dependencies, String> {
        let Self {
            library,
            collect_codegraph,
            inspection,
            rustc_args,
            native_library_reuse,
            mixed_rust,
            shared_native,
            installed_native,
            graph_body_directory,
            graph_body_output,
            compile_body_count_report,
            open_native_callables,
            caller_activation,
            plan_record_report,
            plan_record_products,
            plan_module_selection,
            anchors,
        } = self;
        if plan_module_selection.is_some() && (plan_record_products.is_none() || plan_record_report.is_none()) {
            return Err("plan module selection requires both native report and products directories".into());
        }
        // A library is compiled with records as a whole or not at all: its graph output reads the body records, its
        // plan pages and incremental session the products, so the two name one fact. A report alone only observes.
        // A check stops before planning, so it reads the body records alone.
        let recorded = plan_record_products.is_some();
        if (library || unit.kind == UnitKind::Library)
            && !checking
            && (graph_body_directory.is_some() != recorded || recorded && plan_record_report.is_none())
        {
            return Err(
                "a library takes its graph body records, plan record products and plan record report together".into(),
            );
        }
        if caller_activation.is_some() && (open_native_callables || !library && unit.kind != UnitKind::Library) {
            return Err("caller activation requires an Incan library whose native identity is still open".into());
        }
        if shared_native.is_some() && (unit.profile != "debug" || unit.kind == UnitKind::Library || library) {
            return Err("shared native linking requires a debug executable".into());
        }
        // Toolchain libraries carry the standard library they were built with; shared carriers would link another copy.
        if shared_native.is_some() && unit.toolchain_access.links_sysroot() {
            return Err("shared native linking cannot link the toolchain's own libraries".into());
        }
        let (graph_body_records, namespace_pages) = graph_body_inputs(
            unit,
            graph_body_directory,
            anchors.bakery.clone(),
            graph_body_output.as_deref(),
            checking || plan_record_products.is_some(),
        )?;
        Ok(Dependencies {
            externs,
            directories: unit.search.clone(),
            rust_abi: unit.rust_abi.clone(),
            library,
            collect_codegraph,
            inspection,
            rustc_args,
            native_library_reuse,
            mixed_rust,
            shared_native,
            installed_native,
            graph_body_records,
            namespace_pages,
            graph_body_output,
            compile_body_count_report,
            open_native_callables,
            caller_activation,
            plan_record_report,
            plan_record_products: plan_record_products.map(|root| PlanRecordProducts {
                root,
                selection: plan_module_selection,
            }),
            anchors,
        })
    }
}

/// The 32 bytes of a canonical lowercase SHA-256 spelling.
fn canonical_sha256(value: &str) -> Result<[u8; 32], String> {
    let mut digest = [0; 32];
    if !value.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        || hex::decode_to_slice(value, &mut digest).is_err()
    {
        return Err("plan module selection digest must be a canonical SHA-256".into());
    }
    Ok(digest)
}

/// The selected graph body records and their namespace pages, or none without a records directory. A program that
/// writes graph output and lowers keeps the namespace pages it restores.
fn graph_body_inputs(
    unit: &UnitDescription,
    directory: Option<&Path>,
    bakery: Option<PathBuf>,
    output: Option<&Path>,
    lowers: bool,
) -> Result<
    (
        incan_frontend::checker_records::GraphBodyRecords,
        Option<Arc<namespace_pages::NamespacePages>>,
    ),
    String,
> {
    let Some(path) = directory else {
        return Ok((incan_frontend::checker_records::GraphBodyRecords::default(), None));
    };
    let (records, pages) = read_graph_body_records(
        path,
        bakery,
        &unit.project_root,
        output.is_some() && unit.kind.is_executable() && lowers,
    )?;
    Ok((records, Some(pages)))
}

/// Validate the exact externs in declaration order before reading compiler options. A unit compiled for another
/// target names a procedural macro twice: the build that runs here and the target's build it records.
fn exact_unit_externs(unit: &UnitDescription, cross: bool) -> Result<Vec<(String, PathBuf)>, String> {
    let allowed = if cross { 2 } else { 1 };
    let mut names = std::collections::BTreeMap::new();
    let mut externs = Vec::new();
    for native in &unit.externs {
        let named = names.entry(&native.name).or_insert(0);
        *named += 1;
        if *named > allowed {
            return Err(format!("unit names more than one exact `{}` artifact", native.name));
        }
        if !native.path.is_file() {
            return Err(format!(
                "unit's `{}` artifact does not exist: {}",
                native.name,
                native.path.display()
            ));
        }
        externs.push((native.name.clone(), native.path.clone()));
    }
    Ok(externs)
}

#[cfg(test)]
mod plan_record_option_tests {
    use super::{UnitDescription, dependencies};

    /// A program unit with no inputs beyond its options.
    fn probe_unit(root: &std::path::Path) -> Result<UnitDescription, incan_driver::error::CliError> {
        let record = internal_models_native::UnitRecord {
            kind: "program".into(),
            source: root.join("main.incn").to_string_lossy().into_owned(),
            project_root: root.to_string_lossy().into_owned(),
            source_root: root.to_string_lossy().into_owned(),
            package: "selection_probe".into(),
            version: "0.1.0".into(),
            profile: "debug".into(),
            ..Default::default()
        };
        UnitDescription::from_record(record, &root.join("main.unit"))
    }

    /// The independent digest is a single canonical capability option on a native report and products request.
    #[test]
    fn plan_selection_digest_requires_one_canonical_option_and_a_report() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let unit = probe_unit(root.path())?;
        let products = root.path().join("products");
        let report = root.path().join("report");
        let scalar = [
            "--plan-record-products".to_owned(),
            products.to_string_lossy().into_owned(),
            "--plan-record-report".to_owned(),
            report.to_string_lossy().into_owned(),
        ];
        let legacy = dependencies(&unit, &scalar)?;
        assert_eq!(legacy.plan_products(), Some(products.as_path()));
        assert_eq!(legacy.plan_record_report.as_deref(), Some(report.as_path()));

        let digest = "ab".repeat(32);
        let option = "--plan-module-selection-digest";
        let mut pinned = scalar.to_vec();
        pinned.extend([option.to_owned(), digest.clone()]);
        let outcome = dependencies(&unit, &pinned);
        assert!(
            outcome.is_ok(),
            "native compiler refused the canonical selection option: {:?}",
            outcome.as_ref().err()
        );

        let authority = outcome?.plan_record_products.ok_or("lost plan record authority")?;
        assert_eq!(authority.root, products);
        assert_eq!(authority.selection, Some([0xab; 32]));
        let mut repeated = pinned.clone();
        repeated.extend([option.to_owned(), digest.clone()]);
        assert!(dependencies(&unit, &repeated).is_err());
        assert!(dependencies(&unit, &pinned[2..]).is_err());
        assert!(dependencies(&unit, &[&scalar[..2], &pinned[4..]].concat()).is_err());
        assert!(dependencies(&unit, &pinned[..5]).is_err());
        for malformed in [
            "ab".repeat(31),
            "AB".repeat(32),
            format!("sha256:{digest}"),
            "zz".repeat(32),
        ] {
            pinned[5] = malformed;
            assert!(dependencies(&unit, &pinned).is_err());
        }
        Ok(())
    }

    /// A library is compiled with records as a whole: neither its graph body records nor its plan record products
    /// come without the other and the report, so its gates read one fact. A report alone observes a compile without
    /// records, of a library as of a program. `--library` compiles the probe as a library.
    #[test]
    fn a_library_takes_its_record_inputs_together() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let unit = probe_unit(root.path())?;
        let directory = |name: &str| root.path().join(name).to_string_lossy().into_owned();
        let report = ["--plan-record-report".to_owned(), directory("report")];
        let products = ["--plan-record-products".to_owned(), directory("products")];
        let bodies = ["--graph-body-records".to_owned(), directory("products")];
        std::fs::create_dir(root.path().join("products"))?;
        let library = ["--library".to_owned()];
        assert!(dependencies(&unit, &report).is_ok());
        for complete in [
            library.to_vec(),
            [&library[..], &report].concat(),
            [&library[..], &report, &products, &bodies].concat(),
        ] {
            dependencies(&unit, &complete).map_err(|refusal| format!("{complete:?}: {refusal}"))?;
        }
        for partial in [
            [&library[..], &products].concat(),
            [&library[..], &bodies].concat(),
            [&library[..], &report, &products].concat(),
            [&library[..], &report, &bodies].concat(),
            [&library[..], &products, &bodies].concat(),
        ] {
            let refused = dependencies(&unit, &partial)
                .err()
                .ok_or("a library took part of its records")?;
            assert!(refused.contains("together"), "{partial:?}: {refused}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod checked_archive_count_tests;
#[cfg(test)]
mod library_check_tests;
#[cfg(test)]
mod library_record_tests;
#[cfg(test)]
mod provider_count_tests;

/// Run one reader against its declaration environment and settled summaries, or name the missing summary keys.
pub(crate) fn check_ranked_reader(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [unit, sysroot, demand_path, output, options @ ..] = arguments else {
        return Err("usage: --check-ranked-reader UNIT SYSROOT DEMAND DIRECTORY [compiler options]".into());
    };
    crate::identity::verify(Path::new(sysroot))?;
    let path = Path::new(demand_path);
    if !path.is_file() || path.metadata()?.len() > 65536 {
        return Err("ranked reader requires a bounded work page".into());
    }
    let demand = internal_models::decode_demand_page(&std::fs::read(path)?)?;
    let [owner, summaries @ ..] = demand.keys.as_slice() else {
        return Err("empty ranked reader work".into());
    };
    if owner.family != "ranked-reader"
        || summaries.iter().any(|key| {
            key.origin != owner.origin
                || key.identity == owner.identity
                || !matches!(key.family.as_str(), "local" | "final")
        })
    {
        return Err("ranked reader demand has incomplete authority".into());
    }
    if Path::new(&owner.facet)
        .components()
        .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err("ranked reader module is not project-relative".into());
    }
    let unit = UnitDescription::read(Path::new(unit)).map_err(|error| error.message)?;
    let _linked_crates = unit.enter_linked_crates();
    let deps = dependencies(&unit, options)?;
    let rust = deps.rust_facts();
    let records = deps.graph_body_records();
    let output = PathBuf::from(output);
    let missing = summaries
        .iter()
        .filter(|key| !records.offers_summary(&key.identity))
        .cloned()
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        let page = internal_models::encode_demand_page(&internal_models::DemandPage { keys: missing })?;
        std::fs::write(output.join("prerequisites.crumb"), page)?;
        return Ok(());
    }
    let summaries = summaries.iter().map(|key| key.identity.clone()).collect();
    let module = owner.facet.clone();
    let identity = owner.identity.clone();
    let fields = incan_frontend::compiler_stack::run_on_compiler_stack(move || {
        incan_driver::check::ranked_reader(&unit, &rust, records, &module, &identity, summaries)
    })
    .map_err(|error| error.message)?;
    if graph_body_output::uses_method_dispatch(&fields) {
        let exact_project_modules = graph_body_output::requests_exact_project_modules(path);
        let mut rows = graph_body_output::method_lookup_rows(&fields, exact_project_modules)
            .filter(|rows| !rows.is_empty())
            .ok_or("ranked reader has no complete method lookup evidence")?;
        rows.sort_unstable();
        rows.dedup();
        let encoded = internal_models::encode_method_lookups(&rows)?;
        std::fs::write(output.join(internal_models_native::LOOKUP_FILE), encoded)?;
    }
    let records =
        graph_body_output::encoded_body_value(&owner.facet, &fields, false).map_err(|refusal| refusal.reason)?;
    if !fields.rust_witnesses.is_empty() {
        crate::rust_record_export::write_witnesses(
            &output.join(crate::rust_record_export::rust_read_witnesses_filename()),
            &fields.rust_witnesses,
            &[],
        )?;
    }
    std::fs::write(output.join("declaration.crumb"), &records.declaration)?;
    std::fs::write(output.join("local.crumb"), &records.local)?;
    std::fs::write(output.join("final.crumb"), &records.final_value)?;
    tracing::debug!(target: "incan::invocation", owner = %owner.identity, family = "reader",
        declaration = %hex::encode(Sha256::digest(&records.declaration)),
        local = %hex::encode(Sha256::digest(&records.local)), root = %hex::encode(Sha256::digest(&records.final_value)),
        "completed ranked checking producer");
    Ok(())
}

/// Run source, frontend, canonical Body IR, Incan lowering, plan validation, adapter, and pinned native compilation.
/// Adapter errors cross the executable boundary as their display text so named unsupported gaps retain the CLI's
/// refusal classification instead of appearing as debug-form plan errors.
/// An exact-body census selection reports only that diagnostic lowering pass and returns without compiling an artifact.
pub fn compile(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    compile_unit(arguments, false, None).map(|_| ())
}

/// Where a compiled unit's native compilation ran.
pub(crate) enum UnitCompiled {
    /// rustc ran in this process, or the unit needed no native compilation.
    InProcess,
    /// This worker wrote the rustc handoff at this path for its caller to run in a fresh process.
    HandedOff(PathBuf),
}

include!("frontend/report_commands.rs");

/// Compile through the same native pipeline with a full canonical session, borrowing only generation-guarded
/// immutable readings. A resident worker has no use for a persisted unchanged-source lookup footprint. After lowering,
/// `hands_off` decides whether this worker writes the rustc handoff for its caller instead of running rustc.
pub(crate) fn compile_resident(
    arguments: &[String],
    hands_off: &dyn Fn() -> bool,
) -> Result<UnitCompiled, Box<dyn std::error::Error>> {
    compile_unit(arguments, true, Some(hands_off))
}

/// Check owned invocation inputs on the compiler stack and preserve the source refusal report on failure. The
/// returned product owns checked facts; no invocation descriptor is copied across the stack boundary. A build
/// receives its executable program, while a check receives only its requested planning inputs and observation.
fn check_compilation_source(
    unit: UnitDescription,
    rust: RustFactsSetup,
    resident: bool,
    receipt: RefusalReceipt,
    graph_body_records: incan_frontend::checker_records::GraphBodyRecords,
    graph_body_output: Option<PathBuf>,
    collect_codegraph: bool,
    collected: Option<checked_program::CollectedAttempt>,
    test_layout: Option<crate::test_unit::TestLayout>,
    observation: Option<check_observation::CheckObservation>,
) -> CheckedSource {
    let parent = tracing::Span::current();
    let check = incan_frontend::loaf_index::InstalledRecordReads::on_current_activation(move || {
        let _parent = parent.enter();
        let observation = observation.map(std::cell::RefCell::new);
        let result = receipt.checked_warnings(|| {
            checked_program::check_collected_modules(
                &unit,
                &rust,
                resident,
                &receipt,
                graph_body_records,
                graph_body_output,
                collect_codegraph,
                false,
                collected,
                test_layout.as_ref(),
                observation.as_ref(),
            )
        });
        (result, observation.map(std::cell::RefCell::into_inner))
    });
    let (result, observation) = incan_frontend::compiler_stack::run_on_compiler_stack(check);
    let result = match result {
        Ok(program) => Ok(program),
        Err(error) => match write_refusal_report(&[error.render()]) {
            Ok(()) => Err(error),
            Err(written) => Err(CheckFailure::Refused(written.to_string())),
        },
    };
    CheckedSource { result, observation }
}

/// What the one checking route returns: the checked program or why checking stopped, and a check command's
/// observation.
struct CheckedSource {
    result: Result<checked_program::CheckedProduct, CheckFailure>,
    observation: Option<check_observation::CheckObservation>,
}

/// Select the same executable publication for a library build and its dependency report.
/// Only a checked inheritance request with authenticated receiver bodies lends dependency frames to publication.
fn prepare_native_executable_surface(program: &CheckedProgram) -> Result<Option<LoafSurfaceFragments>, String> {
    program
        .manifest
        .as_ref()
        .map(|manifest| {
            let (dependencies, authored) = program.modules.split_at(program.own);
            let retained = if dependencies
                .iter()
                .any(|module| !module.inherited_receiver_bodies.is_empty())
            {
                program.modules.as_slice()
            } else {
                authored
            };
            prepare_executable_fragments(manifest, retained, true)
        })
        .transpose()
        .map_err(|error| error.to_string())
}

/// The published name of each checked file: its key below `project_root`, or a relative file's own path with `/`.
/// `None` for a file outside the project, which publishes no source.
fn publication_keys(files: &[String], project_root: &Path) -> Vec<Option<String>> {
    files
        .iter()
        .map(|file| {
            let file = Path::new(file);
            crate::frontend::source_keys::source_key(project_root, file)
                .or_else(|| file.is_relative().then(|| incan_loaf_names::portable(file)))
        })
        .collect()
}

/// Lend each publishing fragment the exact source that the check retained for its module, under the published name
/// [`publication_keys`] gave its file.
fn publication_sources<'a>(
    authored: &'a [BodyIrModule],
    keys: &'a [Option<String>],
    sources: &'a [String],
    files: &'a [String],
    positions: &'a crate::spans::NativeDocumentation,
) -> Result<BTreeMap<&'a str, incan_semantics_core::executable_representation::PublicationSource<'a>>, String> {
    use incan_semantics_core::executable_representation::PublicationSource;

    authored
        .iter()
        .zip(keys.iter().zip(sources).zip(files))
        .filter_map(|(module, ((key, text), file))| {
            let key = key.as_deref()?;
            Some(
                positions
                    .get(file)
                    .ok_or_else(|| format!("published source has no native position map: {file}"))
                    .map(|positions| {
                        (
                            module.module_id.path(),
                            PublicationSource {
                                file: key,
                                text,
                                positions,
                            },
                        )
                    }),
            )
        })
        .collect()
}

/// Preserve ordinary-frame lowering while resolving only the authenticated runtime declarations it selects.
/// Mark planning and runtime settlement before their respective heap releases so traces attribute each interval to
/// its owner. Source refusals and a missing program entry receive deterministic certificates.
/// The unit descriptor supplies the native crate names used to admit retained Plan products.
fn lower_compilation_plan(
    program: &mut CheckedProgram,
    kind: UnitKind,
    overflow_checks: bool,
    source: &Path,
    receipt: &RefusalReceipt,
    loaves: &[UnitLoaf],
    published_unions: &mut Vec<NativeUnionDeclaration>,
    linked_static_exports: &Arc<BTreeMap<CanonicalSymbolId, LinkedStaticAccessors>>,
    native_products: Option<String>,
    recorded_layouts: Arc<RecordedLayouts>,
    plan_record_report: Option<String>,
    admissions: &mut PlanAdmissions,
    records: &incan_frontend::checker_records::GraphBodyRecords,
    externs: &[(String, PathBuf)],
    open_callables: &mut crate::rust_caller_open::OpenCallables,
) -> Result<crate::plan::Plan, Box<dyn std::error::Error>> {
    tracing::debug!(target: "incan::invocation", modules = program.modules.len(),
        module_body_entries = program.modules.iter().map(|module| module.bodies.len()).sum::<usize>(),
        "checked Body IR inventory");
    let kind_name = kind.as_str().to_owned();
    let file = program
        .files
        .get(program.entry)
        .ok_or("selected Body IR entry source is missing")?;
    // Install the reached dependencies before the first attempt, with the binding layouts only a decorated unit needs.
    let layout_requirements = layout_runtime_requirements(&program.modules, file.clone());
    prepare_runtime_layouts(program, layout_requirements)?;
    let mut timing = crate::native_timing::Timing::requested();
    let mut continuation = None;
    let mut retry_indices: Option<Vec<usize>> = None;
    let tests: Vec<_> = program.tests.iter().map(|test| test.entry.clone()).collect();
    let request = LoweringRequest {
        kind_name: &kind_name,
        tests: &tests,
        overflow_checks,
        plan_record_report,
        linked_static_exports,
        native_products,
        recorded_layouts,
        receipt,
        loaves,
        externs,
    };
    loop {
        let _invocation = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::lower_program", modules = program.modules.len()).entered();
        tracing::debug!(target: "incan::invocation", held = %held_modules(&program.modules), "lowering Body IR modules");
        let planning = plan_lowering_attempt(program, &request, continuation.take(), retry_indices.take(), admissions)?;
        timing.mark("plan_attempt_finished");
        match planning {
            UnitAttempt::NeedsRuntime(preserved, requirements) => {
                // The attempt's worker contexts and temporaries are freed; return their pages before runtime
                // resolution and the resumed attempt allocate.
                incan_platform_clock::release_free_heap();
                timing.mark("lowering_attempt_heap_released");
                let prepared = prepare_runtime_requirements(program, &program.dependencies.loaves, &requirements)?;
                retry_indices = Some(apply_runtime_requirements(program, &requirements, prepared)?);
                timing.mark("runtime_requirements_resolved");
                continuation = Some(preserved);
            }
            UnitAttempt::Ready(mut ready) => {
                let own = program.own..;
                open_callables.lower(
                    &mut ready,
                    &program.modules[own.clone()],
                    &program.sources[own.clone()],
                    &program.files[own],
                )?;
                program.dependencies.retire_runtime_resolver(program.manifest.is_some());
                if program.manifest.is_none() {
                    checked_program::return_retained_namespaces(program, records);
                    records.settle_namespace_retention();
                    drop(std::mem::take(&mut program.modules));
                }
                incan_platform_clock::release_free_heap();
                timing.mark("runtime_resolution_heap_released");
                let plan = ready
                    .finish(&tests, linked_static_exports, published_unions)
                    .map_err(|error| {
                        receipt.lowering(&error);
                        checked_program::executable_diagnostics::LoweringDiagnostics::from_program(program, loaves)
                            .render(error)
                    })?;
                if let Some(plan) = plan {
                    return Ok(plan);
                }
                break;
            }
        }
    }
    Err(receipt.missing_entrypoint(source))
}

/// The inputs every lowering attempt of one unit shares.
struct LoweringRequest<'a> {
    kind_name: &'a str,
    tests: &'a [String],
    overflow_checks: bool,
    plan_record_report: Option<String>,
    linked_static_exports: &'a Arc<BTreeMap<CanonicalSymbolId, LinkedStaticAccessors>>,
    native_products: Option<String>,
    recorded_layouts: Arc<RecordedLayouts>,
    receipt: &'a RefusalReceipt,
    loaves: &'a [UnitLoaf],
    externs: &'a [(String, PathBuf)],
}

/// One lowering attempt: resume a preserved continuation over the modules its runtime requirements changed, or plan
/// the whole checked program, lending it the program's source buffers for the call.
fn plan_lowering_attempt(
    program: &mut CheckedProgram,
    request: &LoweringRequest<'_>,
    continuation: Option<incan_lowering::UnitContinuation>,
    retry_indices: Option<Vec<usize>>,
    admissions: &mut PlanAdmissions,
) -> Result<UnitAttempt, Box<dyn std::error::Error>> {
    let planned = match continuation {
        Some(preserved) => {
            let selected = retry_indices.ok_or("lowering continuation has no resolved module delta")?;
            let inputs = RuntimeInputs {
                modules: &program.modules,
                sources: &program.sources,
                files: &program.files,
                selected: Some(&selected),
                entry: program.entry,
                kind: request.kind_name,
                package_versions: &program.dependencies.package_versions,
                dependency_diagnostics: &program.dependencies.diagnostics,
            };
            resume_selected_runtime_plan(preserved, &inputs, admissions)
        }
        None => {
            let entry = program.entry.try_into()?;
            // SourceInputs owns its buffers. Lend those already in the checked program for this call.
            let inputs = SourceInputs {
                scalar_products: request.native_products.clone(),
                scalar_bodies: std::mem::take(&mut program.cacheable_bodies),
                linked_native_crates: request.externs.iter().map(|(name, _)| name.clone()).collect(),
                open_native_layouts: false,
                member_owners: Arc::new(std::mem::take(&mut program.member_owners)),
                sources: std::mem::take(&mut program.sources),
                files: std::mem::take(&mut program.files),
                tests: request.tests.to_vec(),
                package_versions: std::mem::take(&mut program.dependencies.package_versions),
                dependency_diagnostics: Arc::clone(&program.dependencies.diagnostics),
                overflow_checks: request.overflow_checks,
                record_report: request.plan_record_report.clone(),
                linked_static_exports: Arc::clone(request.linked_static_exports),
                recorded_layouts: Arc::clone(&request.recorded_layouts),
            };
            let planned = start_unit_plan(&program.modules, &inputs, entry, request.kind_name, admissions);
            program.sources = inputs.sources;
            program.files = inputs.files;
            program.dependencies.package_versions = inputs.package_versions;
            planned
        }
    };
    planned.map_err(|error| {
        request.receipt.lowering(&error);
        checked_program::executable_diagnostics::LoweringDiagnostics::from_program(program, request.loaves)
            .render(error)
            .into()
    })
}

/// Name each Body IR module one lowering attempt holds, with its body count, for an invocation trace.
fn held_modules(modules: &[BodyIrModule]) -> String {
    modules
        .iter()
        .map(|module| format!("{}:{}", module.module_id.path(), module.bodies.len()))
        .collect::<Vec<_>>()
        .join(",")
}

/// Lower authored modules from their checked facts and the canonical provider catalog. Dependency bodies already
/// present in `bodies` supply context for admitted namespaces and freshly checked sources.
fn lower_authored_modules(
    modules: &[ParsedModule],
    analysis: &mut CompilationAnalysis,
    session: &CompilationSession,
    bodies: &mut Vec<BodyIrModule>,
    files: &mut Vec<String>,
    receipt: &RefusalReceipt,
    defer_executables: bool,
    keep_source_facts: bool,
) -> Result<incan_driver::body_ir::CompilationNamespacePlan, CheckFailure> {
    let _invocation =
        tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::build_body_ir", modules = modules.len())
            .entered();
    let own = bodies.len();
    let rebound = incan_driver::body_ir::lower_compilation_modules(
        modules,
        analysis,
        session,
        bodies,
        defer_executables,
        keep_source_facts,
    )
    .map_err(|error| match error {
        incan_driver::body_ir::BodyIrError::CallableInputs(failure)
        | incan_driver::body_ir::BodyIrError::NamespaceBody(failure) => receipt.diagnostic(*failure),
        error => error.to_string().into(),
    })?;
    for (module, body_ir) in modules.iter().zip(&bodies[own..]) {
        validate_retained_storage(&module.ast, &body_ir)
            .map_err(|error| format!("{}: {error}", module.file_path.display()))?;
        files.push(module.file_path.to_string_lossy().into_owned());
    }
    Ok(rebound)
}

/// Report an optional exact-body census and decide whether it completed the invocation without native compilation.
/// Ordinary invocations retain their current checked program and proceed through the single lowering path.
fn census_complete(
    program: &mut CheckedProgram,
    kind: UnitKind,
    overflow_checks: bool,
) -> Result<bool, Box<dyn std::error::Error>> {
    if incan_driver::invocation_inputs::setting(REFUSAL_REPORT).is_none() {
        return Ok(false);
    }
    let selection = incan_driver::invocation_inputs::setting("INCAN_DIRECT_CENSUS_BODY")
        .and_then(|value| value.into_string().ok())
        .unwrap_or_default();
    let kind_name = kind.as_str().to_owned();
    let selected = !selection.is_empty();
    let refusals = loop {
        let outcome = program_refusals(
            &program.modules,
            &SourceInputs {
                scalar_products: None,
                scalar_bodies: Vec::new(),
                linked_native_crates: BTreeSet::new(),
                open_native_layouts: false,
                member_owners: Arc::default(),
                sources: program.sources.clone(),
                files: program.files.clone(),
                tests: Vec::new(),
                package_versions: program.dependencies.package_versions.clone(),
                dependency_diagnostics: Arc::clone(&program.dependencies.diagnostics),
                overflow_checks,
                record_report: None,
                linked_static_exports: Arc::default(),
                recorded_layouts: Arc::default(),
            },
            program.entry.try_into()?,
            false,
            &selection,
            &kind_name,
        );
        match outcome {
            RefusalPlanning::NeedsRuntime(requirements) => {
                let _ = satisfy_runtime_requirements(program, requirements)?;
            }
            RefusalPlanning::Complete(refusals) => break refusals,
        }
    };
    // Progress belongs to the settled attempt; dependency discovery never publishes a partial census report.
    if incan_driver::invocation_inputs::setting("INCAN_DIRECT_CENSUS_PROGRESS").is_some() {
        match program_refusals(
            &program.modules,
            &SourceInputs {
                scalar_products: None,
                scalar_bodies: Vec::new(),
                linked_native_crates: BTreeSet::new(),
                open_native_layouts: false,
                member_owners: Arc::default(),
                sources: program.sources.clone(),
                files: program.files.clone(),
                tests: Vec::new(),
                package_versions: program.dependencies.package_versions.clone(),
                dependency_diagnostics: Arc::clone(&program.dependencies.diagnostics),
                overflow_checks,
                record_report: None,
                linked_static_exports: Arc::default(),
                recorded_layouts: Arc::default(),
            },
            program.entry.try_into()?,
            true,
            &selection,
            &kind_name,
        ) {
            RefusalPlanning::Complete(reported) if reported == refusals => {}
            _ => return Err("settled census changed during progress reporting".into()),
        }
    }
    write_refusal_report(&refusals)?;
    if selected && let Some(refusal) = refusals.first() {
        return Err(refusal.clone().into());
    }
    Ok(selected)
}

/// The crates a consumer must name directly when this library publicly reexports an attribute macro, else none.
///
/// The checked identity graph names the exact `rust::` target and the ABI payload proves it is an attribute macro.
/// rustc expands that macro in the consuming crate, so the producer's non-Loaf links must remain available there.
fn macro_externs(
    manifest: &LibraryManifest,
    externs: &[(String, PathBuf)],
    loaf_links: &BTreeSet<String>,
) -> Vec<(String, PathBuf)> {
    let exports_attribute_macro = manifest.contract_metadata.identity_graph.exports.iter().any(|export| {
        let Some([namespace, _crate_name, rest @ ..]) = export.target_path() else {
            return false;
        };
        if namespace != "rust" || rest.is_empty() {
            return false;
        }
        let path = export.target_path().map(|segments| segments[1..].join("::"));
        let Some(metadata) = path
            .as_deref()
            .and_then(|path| manifest.rust_abi.as_ref().and_then(|abi| abi.get(path)))
        else {
            return false;
        };
        matches!(&metadata.kind, incan_lang::interop::RustItemKind::Macro(info) if info.is_attribute())
    });
    if !exports_attribute_macro {
        return Vec::new();
    }
    externs
        .iter()
        .filter(|(name, _)| !loaf_links.contains(name))
        .cloned()
        .collect()
}

//! Exercise a checked spool through the stock MIR boundary in the driver's native query harness.

use super::super::{COMPILATION, Callbacks, active_plan, compilation_arguments, external_verification};
use super::{
    NativeBodyError, NativeBodySource, PlanReader,
    checked_frames::{CheckedBodyProvider, CheckedNativeInputs},
};
use crate::frontend::checked_declaration_archive::CheckedDeclarationArchive;
use crate::frontend::checked_unit_spool::CheckedUnitSpool;
use crate::native_declarations::{
    CallableHeader, DeclarationIndexes, DeclarationInputs, NativeBodyDeclarations, NativeUnitDeclarations,
};
use crate::native_requirements::NativeRequirements;
use incan_driver::unit::UnitKind;
use incan_frontend::body_ir::{BodyIrContext, ContextModules, ProviderOperationCatalog, build_body_ir_module};
use incan_frontend::typechecker::executable_frames::ExecutableScopeRecords;
use incan_frontend::typechecker::executable_frames::nominal_planning::encode_nominal_frames;
use incan_frontend::{lexer, parser, typechecker::TypeChecker};
use incan_lowering::{
    CheckedExecutableIdentity, ClosureConstructor, NamespaceBodyDemand, NamespaceExecutableSource, PlanAdmissions,
    PreparedOrdinaryFrames, RecordedLayouts, SourceInputs, SpooledExecutables, UnitPlanning, namespace_nominal_frames,
    unit_plan,
};
use incan_mir_plan_native::{Plan, PlanType, PositionedFunction, fold_native_frame, source_span};
use incan_semantics_core::body_ir::{Body, BodyIrModule, DefaultComputation};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId};
use rustc_driver::{Callbacks as RustcCallbacks, Compilation};
use rustc_hir::def::DefKind;
use rustc_interface::interface;
use rustc_middle::ty::TyCtxt;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex, Weak};

#[path = "active_plan_checked_edits_tests.rs"]
mod edits;

const OWNERS: [&str; 3] = ["zeta", "__incan_async_body_alpha", "alpha"];
const SOURCE: &str = "enum Shade:\n    Low\n\ndef zeta() -> int:\n    return 17\n\nasync def alpha() -> Option[int]:\n    return Some(23)\n";
const FRESH_FIXTURE: &str = "INCAN_CHECKED_MIR_TEST_FIXTURE";

#[path = "active_plan_checked_runtime_layout_tests.rs"]
mod runtime_layout_tests;

#[path = "active_plan_checked_session_tests.rs"]
mod session_tests;

#[path = "active_plan_checked_program_tests.rs"]
mod program_tests;

/// Test transport of existing declaration records and the checked archive's independently issued receipt.
#[derive(Serialize, Deserialize)]
struct CheckedFixtureReceipt {
    declarations: CheckedDeclarationArchive,
    executables: CheckedUnitSpool,
}

type CheckedScope = Weak<BTreeMap<String, CanonicalSymbolId>>;

/// Observe only allocations the real checked reader materializes. Weak references leave ownership with the reader.
#[derive(Debug)]
struct ObservedSpool {
    source: Arc<SpooledExecutables<File>>,
    scopes: Mutex<BTreeMap<(CheckedBodyRole, CompilerNodeId), CheckedScope>>,
}

impl NamespaceExecutableSource for ObservedSpool {
    /// Route the exact checked role using the observed archive's admitted catalog.
    fn includes(&self, frame: &Body, role: CheckedBodyRole) -> Result<bool, String> {
        self.source.includes(frame, role)
    }

    /// Lend the same authenticated input as the underlying selected archive.
    fn identity<'a>(&'a self, body: &Body) -> Result<Option<CheckedExecutableIdentity<'a>>, String> {
        self.source.identity(body)
    }

    /// Lend the exact checked input of an initializer or callable from the selected spool catalog.
    fn identity_for_role<'a>(
        &'a self,
        body: &Body,
        role: CheckedBodyRole,
    ) -> Result<Option<CheckedExecutableIdentity<'a>>, String> {
        self.source.identity_for_role(body, role)
    }

    /// Register the actual checked scope of the demanded frame while its executable is still owned.
    fn demand(&self, frame: &Body, demand: NamespaceBodyDemand) -> Result<Body, String> {
        let body = self.source.demand(frame, demand)?;
        let observed = self.scopes.lock().map_err(|why| why.to_string())?.insert(
            (demand.role(), body.direct_call_id.clone()),
            Arc::downgrade(&body.named_type_identities),
        );
        if observed.is_some() {
            return Err("fixture opened a checked owner twice".into());
        }
        Ok(body)
    }

    /// Lend the original checked declaration's separate default.
    fn source_default<'a>(&'a self, body: &'a Body, slot: usize) -> Result<Cow<'a, DefaultComputation>, String> {
        self.source.source_default(body, slot)
    }
}

/// One fixture activation with only checked bodies pending when rustc enters the provider.
struct CheckedFrames {
    native: CheckedBodyProvider,
    spool: Arc<ObservedSpool>,
    local_types: Vec<Option<Vec<PlanType>>>,
    requested: Mutex<Vec<usize>>,
}

impl CheckedFrames {
    /// Request a product directly when a fixture compares checked frame bytes without opening a native session.
    fn claim_from(&self, position: usize, plan: &Plan) -> Result<Arc<PositionedFunction>, NativeBodyError> {
        let indexes = DeclarationIndexes::new(&plan.functions, &plan.externals);
        self.claim(position, &DeclarationInputs::from_plan(plan, &indexes))
    }
}

impl NativeBodySource for CheckedFrames {
    /// Lend the same checked identity as the native provider.
    fn checked_input(&self, position: usize) -> Result<Option<String>, String> {
        self.native.checked_input(position)
    }

    /// Observe the requested order and declared locals after the native provider releases the selected checked body.
    fn claim(
        &self,
        position: usize,
        declarations: &DeclarationInputs<'_>,
    ) -> Result<Arc<PositionedFunction>, NativeBodyError> {
        let function = self.native.claim(position, declarations)?;
        if let Some(types) = &self.local_types[position] {
            assert!(function.locals.len() >= types.len());
            for (slot, (local, declared)) in function.locals.iter().zip(types).enumerate() {
                assert_eq!(&local.ty, declared, "native storage at {} slot {slot}", function.name);
            }
        }
        self.requested.lock().map_err(|why| why.to_string())?.push(position);
        Ok(function)
    }
}

/// Produce the fixture's single checked namespace before either executable reader starts.
fn check_fixture(source: &str) -> Result<BodyIrModule, Box<dyn std::error::Error>> {
    check_fixture_for(source, None)
}

/// Check a fixture under the selected authored package when it publishes a library.
fn check_fixture_for(source: &str, library: Option<&str>) -> Result<BodyIrModule, Box<dyn std::error::Error>> {
    check_fixture_in(source, library, vec!["lease".into()])
}

/// Check a synthetic authored source in the canonical module that owns its declared runtime carrier.
fn check_fixture_in(
    source: &str,
    library: Option<&str>,
    owner: Vec<String>,
) -> Result<BodyIrModule, Box<dyn std::error::Error>> {
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let parsed = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(owner.clone()));
    checker.set_current_package_identity(library.map(str::to_owned));
    checker.check_program(&parsed).map_err(|errors| format!("{errors:?}"))?;
    let providers = ProviderOperationCatalog::new();
    Ok(build_body_ir_module(
        &parsed,
        &owner,
        checker.type_info(),
        &BodyIrContext {
            modules: ContextModules::default(),
            provider_operations: &providers,
            registry_package: None,
            library_package: library,
            include_inline_tests: false,
        },
    ))
}

/// Check the fixture once and issue its selected declaration records and checked archive.
fn issue_fixture(directory: &Path, source: &str) -> Result<(), Box<dyn std::error::Error>> {
    issue_fixture_module(directory, source, check_fixture(source)?)
}

/// Issue the same native preparation records for program and library fixtures.
fn issue_fixture_module(
    directory: &Path,
    source: &str,
    mut module: BodyIrModule,
) -> Result<(), Box<dyn std::error::Error>> {
    let frames = namespace_nominal_frames(&module);
    let nominal = encode_nominal_frames(&frames)?;
    let mut layouts = RecordedLayouts::default();
    layouts.record_plan_frames(module.module_id.path(), Vec::new(), frames, "test".into())?;
    let executables = CheckedUnitSpool::issue(directory, &mut layouts, std::slice::from_mut(&mut module))?
        .ok_or("checked fixture had no selected spool bodies")?;
    assert!(
        module.executable_roles().all(|(frame, _)| {
            frame.block.stmts.is_empty() && frame.scopes.is_empty() && frame.panic_facts.is_empty()
        })
    );
    let declarations = CheckedDeclarationArchive::stage(directory, "lease", module, &nominal)?;
    let receipt = CheckedFixtureReceipt {
        declarations,
        executables,
    };
    std::fs::write(directory.join("lease.incn"), source)?;
    std::fs::write(directory.join("receipt"), postcard::to_allocvec(&receipt)?)?;
    Ok(())
}

/// Choose producer bindings from the checked storage declarations without opening the checked rows.
fn fixture_static_exports(
    kind: &str,
    module: &BodyIrModule,
) -> Arc<BTreeMap<incan_semantics_core::CanonicalSymbolId, incan_semantics_core::body_ir::LinkedStaticAccessors>> {
    use incan_semantics_core::body_ir::LinkedStaticAccessors;

    if kind != "library" {
        return Arc::default();
    }
    Arc::new(
        module
            .static_declarations
            .iter()
            .filter_map(|declaration| {
                LinkedStaticAccessors::for_declaration(declaration)
                    .map(|accessors| (declaration.canonical.clone(), accessors))
            })
            .collect(),
    )
}

/// Reopen the same checked owners and layouts without running the checker or decoding an executable frame.
fn prepare_frames(
    directory: &Path,
    kind: &str,
    tests: &[&str],
) -> Result<(Plan, Vec<CallableHeader>, Arc<CheckedFrames>), Box<dyn std::error::Error>> {
    let receipt = std::fs::read(directory.join("receipt"))?;
    let receipt: CheckedFixtureReceipt = postcard::from_bytes(&receipt)?;
    let (module, nominal) = receipt.declarations.open(directory)?;
    let mut layouts = RecordedLayouts::default();
    layouts.record_plan_frames(
        module.module_id.path(),
        Vec::new(),
        nominal,
        "test".into(),
    )?;
    let mut admitted = layouts.clone();
    let source = receipt.executables.install(directory, &mut admitted)?;
    drop(admitted);
    let spool = Arc::new(ObservedSpool {
        source,
        scopes: Mutex::default(),
    });
    layouts.select_executable(module.module_id.path().into(), spool.clone())?;
    let file = directory.join("lease.incn");
    let source = std::fs::read_to_string(&file)?;
    let file = file.to_str().ok_or("invalid checked fixture path")?;
    let inputs = SourceInputs {
        sources: vec![source],
        files: vec![file.to_owned()],
        recorded_layouts: Arc::new(layouts),
        linked_static_exports: fixture_static_exports(kind, &module),
        tests: tests.iter().map(|name| (*name).to_owned()).collect(),
        ..Default::default()
    };
    let (pending, tables) = PreparedOrdinaryFrames::prepare(&[module], inputs, 0, kind)?;
    let CheckedNativeInputs {
        declarations: plan,
        callables,
        locals: local_types,
        bodies: native,
    } = CheckedNativeInputs::prepare(pending, tables, source_span(file, 1, 1))?
        .ok_or("checked fixture has no program entry")?;
    let encoded = postcard::to_allocvec(&callables)?;
    Ok((
        plan,
        postcard::from_bytes(&encoded)?,
        Arc::new(CheckedFrames {
            native,
            spool,
            local_types,
            requested: Mutex::new(Vec::new()),
        }),
    ))
}

/// Request the declared fixture owners in a controlled order after the normal callbacks finish expansion.
struct CheckedQueries {
    native: Callbacks,
    checked: Arc<CheckedFrames>,
    order: [usize; 2],
}

impl RustcCallbacks for CheckedQueries {
    /// Install the actual MIR provider and active declaration lease.
    fn config(&mut self, config: &mut interface::Config) {
        self.native.config(config);
    }

    /// Inject native declarations without opening the checked source.
    fn after_crate_root_parsing(
        &mut self,
        compiler: &interface::Compiler,
        krate: &mut rustc_ast::Crate,
    ) -> Compilation {
        self.native.after_crate_root_parsing(compiler, krate)
    }

    /// Ensure each independent owner remains pending until rustc requests that owner's MIR.
    fn after_expansion(&mut self, compiler: &interface::Compiler, tcx: TyCtxt<'_>) -> Compilation {
        let outcome = self.native.after_expansion(compiler, tcx);
        let reader = active_plan().unwrap_or_else(|why| tcx.dcx().fatal(why.to_string()));
        for (requested, position) in self.order.into_iter().enumerate() {
            {
                let observed = self
                    .checked
                    .requested
                    .lock()
                    .unwrap_or_else(|why| tcx.dcx().fatal(why.to_string()));
                assert_eq!(&*observed, &self.order[..requested]);
            }
            let owner = reader
                .item(tcx, OWNERS[position])
                .and_then(|owner| owner.as_local())
                .unwrap_or_else(|| tcx.dcx().fatal("ordinary checked fixture owner is not declared"));
            let body = if position == 1 {
                tcx.hir_body_owners()
                    .find(|candidate| {
                        tcx.def_kind(*candidate) == DefKind::Closure
                            && tcx.parent(candidate.to_def_id()).as_local() == Some(owner)
                    })
                    .unwrap_or_else(|| tcx.dcx().fatal("async evaluator coroutine is not declared"))
            } else {
                owner
            };
            tcx.mir_built(body);
            let scopes = self
                .checked
                .spool
                .scopes
                .lock()
                .unwrap_or_else(|why| tcx.dcx().fatal(why.to_string()));
            assert_eq!(scopes.len(), requested + 1);
            assert!(scopes.values().all(|scope| scope.upgrade().is_none()));
        }
        let boxed = reader
            .item(tcx, OWNERS[2])
            .and_then(|owner| owner.as_local())
            .unwrap_or_else(|| tcx.dcx().fatal("async export constructor is not declared"));
        tcx.mir_built(boxed);
        let observed = self
            .checked
            .requested
            .lock()
            .unwrap_or_else(|why| tcx.dcx().fatal(why.to_string()));
        assert_eq!(&*observed, &self.order);
        outcome
    }
}

/// Prepare the native session's declarations and tracked inputs from a sealed checked fixture.
fn checked_fixture_callbacks(directory: &Path) -> Result<(Callbacks, Arc<CheckedFrames>), Box<dyn std::error::Error>> {
    let (plan, declarations, checked) = prepare_frames(directory, "library", &[])?;
    let mut requirements = NativeRequirements::from_declarations(
        NativeUnitDeclarations::from(&plan),
        declarations
            .iter()
            .zip(&checked.local_types)
            .map(|(header, locals)| NativeBodyDeclarations::from_header(header, locals.as_deref())),
    );
    let mut reader = PlanReader::for_checked_unit(
        plan,
        declarations,
        checked.clone(),
        std::mem::take(&mut requirements.injected_bodies),
        UnitKind::Library,
        None,
        None,
    )?;
    reader.issue_query_inputs()?;
    let callbacks = Callbacks {
        features: Vec::new(),
        library_facades: Vec::new(),
        search: Vec::new(),
        shared: Vec::new(),
        development: false,
        loaded: Vec::new(),
        timing: crate::native_timing::Timing::requested(),
        rustc_started: std::time::Instant::now(),
        codegen_started: None,
        completed_objects: None,
        partition: false,
        reader: Some(Arc::new(reader)),
        requirements,
        plan_report: None,
        external_verification: external_verification::VerifiedExternals::empty(),
    };
    Ok((callbacks, checked))
}

/// Compile the checked receipt using the actual rustc query provider and return the product for comparison.
fn checked_fixture_archive(
    directory: &Path,
    output: &Path,
    order: [usize; 2],
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let _compilation = COMPILATION.lock().map_err(|why| why.to_string())?;
    let identity = crate::identity::verify_loaded_test_sysroot()?;
    let args = compilation_arguments("checked_queries", output, &identity, UnitKind::Library, false, &[]);
    let (native, checked) = checked_fixture_callbacks(directory)?;
    assert_eq!(checked.native.source_enums, 1, "fixture has no declared enum prefix");
    let pending = checked.native.pending.lock().map_err(|why| why.to_string())?;
    assert!(pending.owners().eq(OWNERS));
    drop(pending);
    let mut callbacks = CheckedQueries { native, checked, order };
    rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(&args, &mut callbacks))
        .map_err(|_| "native checked body demand test failed")?;
    Ok(std::fs::read(output)?)
}

/// Prove one checked receipt serves either request order and a fresh rustc process without checking again.
#[test]
fn native_checked_spool_frames_can_lower_at_mir_built() -> Result<(), Box<dyn std::error::Error>> {
    if let Some(directory) = std::env::var_os(FRESH_FIXTURE) {
        let directory = Path::new(&directory);
        checked_fixture_archive(directory, &directory.join("fresh/libchecked_queries.rlib"), [1, 0])?;
        return Ok(());
    }
    let directory = tempfile::tempdir()?;
    let directory = directory.path();
    issue_fixture(directory, SOURCE)?;
    let output = directory.join("libchecked_queries.rlib");
    let first = checked_fixture_archive(directory, &output, [0, 1])?;
    let reverse = checked_fixture_archive(directory, &output, [1, 0])?;
    assert!(
        first == reverse,
        "request order changed the checked fixture's rlib bytes"
    );
    std::fs::create_dir(directory.join("fresh"))?;
    let child = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "adapter::active_plan::checked_source_tests::native_checked_spool_frames_can_lower_at_mir_built",
            "--nocapture",
        ])
        .env(FRESH_FIXTURE, directory)
        .output()?;
    assert!(
        child.status.success(),
        "fresh checked fixture refused\n{}\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    let fresh = std::fs::read(directory.join("fresh/libchecked_queries.rlib"))?;
    assert!(
        first == fresh,
        "fresh placement changed the checked fixture's rlib bytes"
    );
    compare_checked_refusal_order()
}

/// A checked request observes the ordinary first lowering refusal even when it opens a later owner first.
fn compare_checked_refusal_order() -> Result<(), Box<dyn std::error::Error>> {
    use incan_semantics_core::body_ir::StatementKind;

    let source = "pub def first() -> int:\n    return 17\n\npub def second() -> int:\n    return 23\n";
    let directory = tempfile::tempdir()?;
    let mut module = check_fixture_for(source, Some("proof"))?;
    for frame in &mut module.bodies {
        let statement = frame
            .block
            .stmts
            .first_mut()
            .ok_or("fixture has no executable statement")?;
        statement.kind = StatementKind::Unsupported {
            description: format!("fixture refusal in {}", frame.name),
        };
    }
    let ordinary = eager_fixture_plan_for(directory.path(), source, "library", &[], module.clone())
        .err()
        .ok_or("ordinary lowering did not refuse the fixture")?;
    assert!(ordinary.to_string().contains("fixture refusal in first"));
    issue_fixture_module(directory.path(), source, module)?;
    for order in [[0, 1], [1, 0]] {
        let (callbacks, checked) = checked_fixture_callbacks(directory.path())?;
        let reader = callbacks.reader.ok_or("fixture has no native declaration reader")?;
        for position in order {
            let owner = reader
                .query_owners
                .get(position)
                .ok_or("fixture has no requested owner")?;
            let refusal = reader
                .take_body(position, owner)
                .err()
                .ok_or("checked lowering did not refuse")?;
            let crate::error::PlanError::CheckedLowering { owner: refused, reason } = refusal else {
                return Err(format!("unexpected checked refusal {refusal}").into());
            };
            assert_eq!(refused, 0);
            assert_eq!(reason.to_string(), ordinary.to_string());
        }
        assert!(checked.requested.lock().map_err(|why| why.to_string())?.is_empty());
    }
    Ok(())
}

/// Compare an independently selected generator wrapper to the eager ABI and byte product before demanding its producer.
#[test]
fn generator_wrapper_supplies_injected_declaration_without_its_producer() -> Result<(), Box<dyn std::error::Error>> {
    let source =
        "def numbers(value: int) -> Generator[int]:\n    for item in [value, value + 1]:\n        yield item\n";
    let directory = tempfile::tempdir()?;
    let directory = directory.path();
    issue_fixture(directory, source)?;
    let (tables, headers, checked) = prepare_frames(directory, "library", &[])?;
    let eager = eager_fixture_plan(directory, source, "library", &[])?;
    assert!(
        headers
            .iter()
            .map(|frame| frame.name.as_str())
            .eq(["__incan_generator_producer_numbers", "numbers"])
    );
    let declarations = NativeRequirements::from_declarations(
        NativeUnitDeclarations::from(&tables),
        headers
            .iter()
            .zip(&checked.local_types)
            .map(|(header, locals)| NativeBodyDeclarations::from_header(header, locals.as_deref())),
    );
    let old_declarations = NativeRequirements::from_plan(&eager);
    let spawn = declarations
        .injected_bodies
        .get("numbers")
        .and_then(|frame| frame.generator.as_ref());
    let prior = old_declarations
        .injected_bodies
        .get("numbers")
        .and_then(|frame| frame.generator.as_ref());
    assert!(spawn.is_some() && spawn == prior);

    let wrapper = checked.claim_from(1, &tables)?;
    assert!(headers[1].matches(&wrapper));
    assert_eq!(
        postcard::to_allocvec(&**wrapper)?,
        postcard::to_allocvec(&*eager.functions[1])?,
    );
    assert_eq!(&*checked.requested.lock().map_err(|why| why.to_string())?, &[1]);
    assert!(
        checked.checked_input(0)?.is_some(),
        "generator producer's checked frame was consumed by its wrapper"
    );
    let mut pending = checked.native.pending.lock().map_err(|why| why.to_string())?;
    let (mut producer, _, _, _) = pending.lower(
        0,
        NamespaceBodyDemand::OrdinaryFrame {
            page_miss: "checked fixture",
        },
    )?;
    fold_native_frame(&mut producer, checked.native.source_enums)?;
    let carried = checked.local_types[0]
        .as_deref()
        .ok_or("missing generator local declarations")?;
    assert!(
        carried
            .iter()
            .any(|ty| matches!(ty, PlanType::ListRef(..) | PlanType::ListIntoIter(..)))
    );
    assert!(
        producer
            .locals
            .iter()
            .take(carried.len())
            .map(|local| &local.ty)
            .eq(carried)
    );
    assert_eq!(
        postcard::to_allocvec(&producer)?,
        postcard::to_allocvec(&*eager.functions[0])?
    );
    Ok(())
}

/// Demand a generated process entry before the checked integer evaluator, without changing either product.
#[test]
fn integer_entry_wrapper_keeps_its_checked_evaluator_pending() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def main() -> int:\n    return 17\n";
    let directory = tempfile::tempdir()?;
    let directory = directory.path();
    issue_fixture(directory, source)?;
    let (tables, headers, checked) = prepare_frames(directory, "program", &[])?;
    let eager = eager_fixture_plan(directory, source, "program", &[])?;
    assert_eq!(tables.programs, eager.programs);
    assert!(
        tables.externals == eager.externals,
        "checked prologue changed the native runtime declarations"
    );
    assert!(
        headers
            .iter()
            .map(|frame| frame.name.as_str())
            .eq(["__incan_integer_main", "main"])
    );
    let wrapper = checked.claim_from(1, &tables)?;
    assert!(headers[1].matches(&wrapper));
    assert_eq!(
        postcard::to_allocvec(&**wrapper)?,
        postcard::to_allocvec(&*eager.functions[1])?
    );
    assert_eq!(&*checked.requested.lock().map_err(|why| why.to_string())?, &[1]);
    assert!(checked.checked_input(0)?.is_some());

    let mut pending = checked.native.pending.lock().map_err(|why| why.to_string())?;
    let (mut evaluator, _, _, helpers) = pending.lower(
        0,
        NamespaceBodyDemand::OrdinaryFrame {
            page_miss: "checked fixture",
        },
    )?;
    assert!(
        helpers.is_empty(),
        "the evaluator emitted an already declared entry wrapper"
    );
    fold_native_frame(&mut evaluator, checked.native.source_enums)?;
    assert_eq!(
        postcard::to_allocvec(&evaluator)?,
        postcard::to_allocvec(&*eager.functions[0])?
    );
    Ok(())
}

/// Inject boxed closure callbacks from checked capture declarations without any Plan block input.
#[test]
fn declared_closure_constructors_supply_the_native_callback_abi() -> Result<(), Box<dyn std::error::Error>> {
    let span = source_span("closed.incn", 3, 5);
    let shared = ClosureConstructor::new(
        "shared",
        "shared_body",
        &[PlanType::Int],
        &[PlanType::Int],
        false,
        &span,
        false,
        false,
        false,
    );
    let exclusive = ClosureConstructor::new(
        "exclusive",
        "exclusive_body",
        &[PlanType::ModelMutRef(0, "State".into())],
        &[PlanType::Unit],
        false,
        &span,
        false,
        false,
        true,
    );
    let declarations = [
        CallableHeader::try_from((shared.signature(), 0))?,
        CallableHeader::try_from((exclusive.signature(), 0))?,
    ];
    let plan = Plan::new(
        Vec::new(),
        Vec::new(),
        vec![shared.lower(), exclusive.lower()],
        Vec::new(),
        span,
    );
    let check = NativeRequirements::from_declarations(
        NativeUnitDeclarations::from(&plan),
        declarations
            .iter()
            .map(|header| NativeBodyDeclarations::from_header(header, None)),
    );
    assert!(check.injected_bodies.values().all(|body| body.closure.is_some()));
    assert_eq!(check.injected_bodies.len(), declarations.len());
    assert_eq!(
        postcard::to_allocvec(&check)?,
        postcard::to_allocvec(&NativeRequirements::from_plan(&plan))?
    );
    Ok(())
}

/// Keep callback identities when an unrelated branch allocates more checked locals.
#[test]
fn callback_symbols_use_checked_sites_instead_of_local_slots() -> Result<(), Box<dyn std::error::Error>> {
    let source = concat!(
        "def apply(callback: Callable[int, int], value: int) -> int:\n",
        "    return callback(value)\n\n",
        "def answer(value: int) -> int:\n",
        "    if False:\n        pass\n",
        "    first = apply((item) => item + value, 2)\n",
        "    return apply((item) => item + first, 3)\n",
    );
    let moved_source = source.replace("        pass", "        discarded = 37");
    let original = check_fixture_for(source, Some("probe"))?;
    let moved = check_fixture_for(&moved_source, Some("probe"))?;
    let locals = |module: &BodyIrModule| {
        module
            .bodies
            .iter()
            .find(|body| body.name == "answer")
            .map(|body| body.locals.len())
    };
    assert!(locals(&moved) > locals(&original));
    let directory = tempfile::tempdir()?;
    let original = eager_fixture_plan_for(directory.path(), source, "library", &[], original)?;
    let moved = eager_fixture_plan_for(directory.path(), &moved_source, "library", &[], moved)?;
    let callbacks = |plan: &Plan| {
        plan.functions
            .iter()
            .filter_map(|function| {
                function
                    .name
                    .starts_with("__incan_closure_answer")
                    .then(|| function.name.clone())
            })
            .collect::<Vec<_>>()
    };
    let original = callbacks(&original);
    assert_eq!(original.len(), 4);
    assert_eq!(original, callbacks(&moved));
    Ok(())
}

/// Recover an exact verified foreign declaration from the checked prefix before opening the executable.
#[test]
fn checked_foreign_preflight_selects_the_authorized_literal_branch() -> Result<(), Box<dyn std::error::Error>> {
    use incan_semantics_core::IncanPrimitiveType;
    use incan_semantics_core::body_ir::{
        ArgumentElement, Block, Callee, CheckedForeignCall, Constant, Operand, Statement, StatementKind,
        UnsafeAcknowledgment,
    };
    use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId, HirSourceSpan, IncanType, SemanticSourceTargetKind};

    let source = "def answer() -> None:\n    return None\n";
    let checked = || -> Result<BodyIrModule, Box<dyn std::error::Error>> {
        let mut module = check_fixture_for(source, Some("probe"))?;
        let body = module
            .bodies
            .first_mut()
            .ok_or("missing checked foreign fixture callable")?;
        let owner = body
            .canonical
            .as_ref()
            .and_then(incan_semantics_core::canonical_module_identity)
            .ok_or("missing checked foreign fixture module owner")?;
        let ty = IncanType::Primitive(IncanPrimitiveType::Float);
        let scope = body.block.scope;
        let call = |member: &str, position| Statement {
            kind: StatementKind::Call {
                callee: Callee::CheckedForeign(Box::new(CheckedForeignCall {
                    binding: CanonicalSymbolId::module_declaration(
                        vec!["lease".into()],
                        "Arithmetic",
                        SemanticSourceTargetKind::Function,
                        HirSourceSpan::new(0, 3),
                    ),
                    member: member.into(),
                    symbol: member.into(),
                    library: "m".into(),
                    configuration: String::new(),
                    clove: String::new(),
                    framework: false,
                    header: "math.h".into(),
                    parameters: vec![ty.clone()],
                    return_type: ty.clone(),
                })),
                args: vec![ArgumentElement::One(Operand::Constant(Constant::Float("3.0".into())))],
                destination: None,
                may_panic: false,
            },
            span: HirSourceSpan::new(position, position + 1),
        };
        let span = HirSourceSpan::new(6, 18);
        let branch = Statement {
            kind: StatementKind::If {
                cond: Operand::Constant(Constant::Bool(false)),
                then_block: Block {
                    scope,
                    stmts: vec![call("ceil", 10)],
                },
                else_block: Some(Block {
                    scope,
                    stmts: vec![call("fabs", 15)],
                }),
            },
            span,
        };
        body.block.stmts.insert(
            0,
            Statement {
                kind: StatementKind::UnsafeRegion {
                    acknowledgment: UnsafeAcknowledgment {
                        receipt: CompilerNodeId::statement_at(&owner, span),
                        span,
                        scope,
                    },
                    body: Block {
                        scope,
                        stmts: vec![branch],
                    },
                },
                span,
            },
        );
        Ok(module)
    };
    let directory = tempfile::tempdir()?;
    let directory = directory.path();
    issue_fixture_module(directory, source, checked()?)?;
    let (plan, headers, checked_frames) = prepare_frames(directory, "library", &[])?;
    assert!(
        checked_frames
            .spool
            .scopes
            .lock()
            .map_err(|why| why.to_string())?
            .is_empty()
    );
    let requirements = NativeRequirements::from_declarations(
        NativeUnitDeclarations::from(&plan),
        headers
            .iter()
            .map(|header| NativeBodyDeclarations::from_header(header, None)),
    );
    let [foreign] = requirements.foreign.as_slice() else {
        return Err("preflight did not retain the single selected foreign call".into());
    };
    assert_eq!(foreign.declaration.symbol, "fabs");
    let eager = eager_fixture_plan_for(directory, source, "library", &[], checked()?)?;
    assert_eq!(
        postcard::to_allocvec(&requirements)?,
        postcard::to_allocvec(&NativeRequirements::from_plan(&eager))?
    );
    Ok(())
}

/// Check one pure field-table selection independently of the executable row that later calls the native accessor.
#[test]
fn checked_preflight_declares_the_selected_field_table() -> Result<(), Box<dyn std::error::Error>> {
    use incan_semantics_core::body_ir::{
        Block, Callee, Constant, Operand, Statement, StatementKind, TypeMetadataOperation, TypeMetadataTarget,
    };
    use incan_semantics_core::{HirSourceSpan, IncanType, SemanticSourceTargetKind};

    let source = "model Entry:\n    value: int\nmodel Other:\n    value: int\nmodel FieldInfo:\n    name: str\ndef inspect_entry() -> None:\n    pass\n";
    let mut module = check_fixture_in(
        source,
        Some("incan_stdlib_primitives"),
        vec!["primitives".into(), "reflection".into()],
    )?;
    let mut selected = None;
    let mut discarded = None;
    for model in &mut module.nominal_declarations {
        match model.canonical.declaration_name.as_str() {
            "Entry" => {
                model.reflection_fields = Some(Vec::new());
                model.reflection_metadata = Some(Vec::new());
                selected = Some((model.canonical.clone(), model.carrier_name()));
            }
            "Other" => {
                model.reflection_fields = Some(Vec::new());
                model.reflection_metadata = Some(Vec::new());
                discarded = Some((model.canonical.clone(), model.carrier_name()));
            }
            _ => {}
        }
    }
    let body = module
        .bodies
        .iter_mut()
        .find(|body| body.name == "inspect_entry")
        .ok_or("missing checked field-table caller")?;
    let operation = |(identity, receiver_type): (CanonicalSymbolId, String), start| Statement {
        kind: StatementKind::Call {
            callee: Callee::TypeMetadata(TypeMetadataTarget {
                member: identity.generated_member("__fields__", SemanticSourceTargetKind::Method),
                owner: identity,
                receiver_type: IncanType::Named(receiver_type),
                operation: TypeMetadataOperation::Fields,
            }),
            args: Vec::new(),
            destination: None,
            may_panic: false,
        },
        span: HirSourceSpan::new(start, start + 1),
    };
    let scope = body.block.scope;
    body.block.stmts.insert(
        0,
        Statement {
            kind: StatementKind::If {
                cond: Operand::Constant(Constant::Bool(false)),
                then_block: Block {
                    scope,
                    stmts: vec![operation(discarded.ok_or("missing discarded model")?, 5)],
                },
                else_block: Some(Block {
                    scope,
                    stmts: vec![operation(selected.ok_or("missing selected model")?, 10)],
                }),
            },
            span: HirSourceSpan::new(1, 15),
        },
    );
    let directory = tempfile::tempdir()?;
    let path = directory.path();
    issue_fixture_module(path, source, module.clone())?;
    let (plan, mut headers, checked_frames) = prepare_frames(path, "library", &[])?;
    let requirements = NativeRequirements::from_declarations(
        NativeUnitDeclarations::from(&plan),
        headers
            .iter()
            .map(|header| NativeBodyDeclarations::from_header(header, None)),
    );
    let [(owner, carrier)] = requirements.field_metadata.as_slice() else {
        return Err("preflight must declare one field table for the selected branch".into());
    };
    assert_eq!(plan.models[usize::try_from(*owner)?].source_name, "Entry");
    assert_eq!(plan.models[usize::try_from(*carrier)?].source_name, "FieldInfo");
    assert!(
        checked_frames
            .spool
            .scopes
            .lock()
            .map_err(|why| why.to_string())?
            .is_empty()
    );
    let (position, header) = headers
        .iter_mut()
        .enumerate()
        .find(|(_, header)| !header.native_effects.is_empty())
        .ok_or("missing native field-table declaration")?;
    let placed = checked_frames.claim_from(position, &plan)?;
    header.verify_effects(&placed)?;
    header.native_effects.clear();
    let refusal = header.verify_effects(&placed);
    assert!(matches!(refusal, Err(reason) if reason.contains("undeclared native operation FieldMetadata")));
    let eager = eager_fixture_plan_for(path, source, "library", &[], module)?;
    assert_eq!(
        requirements.field_metadata,
        NativeRequirements::from_plan(&eager).field_metadata
    );
    Ok(())
}

/// Compare the checked handoff with the current eager unit contract using the same physical source.
fn eager_fixture_plan(
    directory: &Path,
    source: &str,
    kind: &str,
    tests: &[&str],
) -> Result<Plan, Box<dyn std::error::Error>> {
    eager_fixture_plan_for(directory, source, kind, tests, check_fixture(source)?)
}

/// Use the eager reader with the exact selected package ownership of a checked fixture.
fn eager_fixture_plan_for(
    directory: &Path,
    source: &str,
    kind: &str,
    tests: &[&str],
    module: BodyIrModule,
) -> Result<Plan, Box<dyn std::error::Error>> {
    let source_file = directory.join("lease.incn");
    let inputs = SourceInputs {
        sources: vec![source.to_owned()],
        files: vec![source_file.to_str().ok_or("invalid checked fixture path")?.to_owned()],
        tests: tests.iter().map(|name| (*name).to_owned()).collect(),
        linked_static_exports: fixture_static_exports(kind, &module),
        ..Default::default()
    };
    let UnitPlanning::Complete(Some(plan)) = unit_plan(
        &[module],
        &inputs,
        0,
        kind,
        &mut Vec::new(),
        &mut PlanAdmissions::default(),
    )?
    else {
        return Err("eager fixture did not produce its Plan".into());
    };
    Ok(plan)
}

/// Public canonical exports and generic layouts settle before a library opens its checked callable.
#[test]
fn checked_library_declares_exact_native_templates_and_exports() -> Result<(), Box<dyn std::error::Error>> {
    let source = concat!(
        "pub model Holder[T]:\n    pub value: T\n\n",
        "pub enum Packet[T]:\n    Present(T)\n\n",
        "pub def answer(value: int) -> int:\n    return value\n",
    );
    let directory = tempfile::tempdir()?;
    let directory = directory.path();
    let check = || check_fixture_for(source, Some("probe"));
    issue_fixture_module(directory, source, check()?)?;
    let (plan, headers, checked) = prepare_frames(directory, "library", &[])?;
    let eager = eager_fixture_plan_for(directory, source, "library", &[], check()?)?;
    assert_eq!(plan.exports.len(), 3);
    assert_eq!(plan.exports, eager.exports);
    assert_eq!(plan.generic_models, eager.generic_models);
    assert_eq!(plan.generic_enums, eager.generic_enums);
    assert!(checked.spool.scopes.lock().map_err(|why| why.to_string())?.is_empty());
    let [header] = headers.as_slice() else {
        return Err("fixture does not have one public native callable".into());
    };
    let function = checked.claim_from(0, &plan)?;
    assert!(header.matches(&function));
    assert_eq!(
        postcard::to_allocvec(&**function)?,
        postcard::to_allocvec(&*eager.functions[0])?
    );
    Ok(())
}

/// Describe producer storage aliases and wrappers before any native Loaf body opens.
#[test]
fn checked_library_declares_static_aliases_and_scalar_wrappers() -> Result<(), Box<dyn std::error::Error>> {
    let source = concat!(
        "pub static COUNT: int = 17\n",
        "pub static NAME: str = \"incan\"\n",
        "pub static MEMBERS: set[int] = {1, 2}\n",
        "pub static ITEMS: list[int] = [3]\n",
        "pub def answer(value: int) -> int:\n    return value\n",
    );
    let directory = tempfile::tempdir()?;
    let directory = directory.path();
    let check = || check_fixture_for(source, Some("probe"));
    issue_fixture_module(directory, source, check()?)?;
    let (plan, headers, checked) = prepare_frames(directory, "library", &[])?;
    let eager = eager_fixture_plan_for(directory, source, "library", &[], check()?)?;
    assert_eq!(plan.exports.len(), 11);
    assert_eq!(plan.exports, eager.exports);
    assert_eq!(plan.statics, eager.statics);
    assert_eq!(plan.externals, eager.externals);
    let accessors: Vec<_> = headers
        .iter()
        .enumerate()
        .filter(|(_, header)| header.name.starts_with("__incan_cell_body_"))
        .collect();
    assert_eq!(accessors.len(), 6);
    for (position, header) in accessors.into_iter().rev() {
        assert!(checked.checked_input(position)?.is_some());
        let product = checked.claim_from(position, &plan)?;
        assert!(header.matches(&product));
        let expected = eager
            .functions
            .iter()
            .find(|frame| frame.name == header.name)
            .ok_or("missing eager static accessor")?;
        assert_eq!(postcard::to_allocvec(&**product)?, postcard::to_allocvec(&**expected)?);
    }
    assert!(checked.spool.scopes.lock().map_err(|why| why.to_string())?.is_empty());

    let moved_source = format!("pub static ADDED: int = 0\n{source}");
    let moved = tempfile::tempdir()?;
    let moved_module = check_fixture_for(&moved_source, Some("probe"))?;
    issue_fixture_module(moved.path(), &moved_source, moved_module)?;
    let (shifted, shifted_headers, shifted_bodies) = prepare_frames(moved.path(), "library", &[])?;
    for export in plan
        .exports
        .iter()
        .filter(|export| export.path.starts_with("crate::__incan_cell_body_"))
    {
        assert!(shifted.exports.contains(export));
    }
    assert!(shifted_headers.len() > headers.len());
    assert!(
        shifted_bodies
            .spool
            .scopes
            .lock()
            .map_err(|why| why.to_string())?
            .is_empty()
    );
    Ok(())
}

/// Declare the native executor and future wrapper before either variant of the checked async main opens.
#[test]
fn async_entry_declares_its_executor_and_constructor_without_mir() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        "async def main() -> None:\n    return None\n",
        "async def main() -> Result[None, str]:\n    return Ok(None)\n",
    ] {
        let directory = tempfile::tempdir()?;
        let directory = directory.path();
        issue_fixture(directory, source)?;
        let (tables, headers, checked) = prepare_frames(directory, "program", &[])?;
        let eager = eager_fixture_plan(directory, source, "program", &[])?;
        assert_eq!(tables.programs, eager.programs);
        assert_eq!(tables.externals, eager.externals);
        assert!(headers.iter().map(|frame| frame.name.as_str()).eq([
            "__incan_async_body_main",
            "main",
            "__incan_main_future",
        ]));
        for position in [2, 1] {
            let product = checked.claim_from(position, &tables)?;
            assert!(headers[position].matches(&product));
            assert_eq!(
                postcard::to_allocvec(&**product)?,
                postcard::to_allocvec(&*eager.functions[position])?
            );
            assert!(checked.checked_input(0)?.is_some());
        }
        assert_eq!(&*checked.requested.lock().map_err(|why| why.to_string())?, &[2, 1]);
        let mut pending = checked.native.pending.lock().map_err(|why| why.to_string())?;
        let (mut evaluator, externals, requests, helpers) = pending.lower(
            0,
            NamespaceBodyDemand::OrdinaryFrame {
                page_miss: "checked fixture",
            },
        )?;
        assert!(requests.is_empty() && helpers.is_empty());
        assert_eq!(externals.as_slice(), &tables.externals[1..]);
        fold_native_frame(&mut evaluator, checked.native.source_enums)?;
        assert!(headers[0].matches(&evaluator));
        assert_eq!(
            postcard::to_allocvec(&evaluator)?,
            postcard::to_allocvec(&*eager.functions[0])?
        );
    }
    Ok(())
}

/// Resolve requested sync and coroutine tests in collection order without opening their executable rows.
#[test]
fn checked_test_roster_uses_only_declared_entry_signatures() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def zeta() -> None:\n    return None\n\nasync def alpha() -> Result[None, str]:\n    return Ok(None)\n\ndef invalid() -> int:\n    return 17\n";
    let directory = tempfile::tempdir()?;
    let directory = directory.path();
    issue_fixture(directory, source)?;
    let tests = ["alpha", "zeta"];
    let (plan, headers, checked) = prepare_frames(directory, "test", &tests)?;
    let eager = eager_fixture_plan(directory, source, "test", &tests)?;
    assert_eq!(plan.tests, ["__incan_test_alpha", "zeta"]);
    assert_eq!(plan.tests, eager.tests);
    assert!(plan.programs.is_empty());
    assert!(headers.iter().any(|frame| frame.name == "__incan_test_alpha"));
    assert!(checked.spool.scopes.lock().map_err(|why| why.to_string())?.is_empty());

    let tests = ["invalid", "omitted"];
    let prepared = prepare_frames(directory, "test", &tests)
        .err()
        .ok_or("prepared test roster accepted int output")?;
    let eager = eager_fixture_plan(directory, source, "test", &tests)
        .err()
        .ok_or("eager test roster accepted int output")?;
    assert_eq!(prepared.to_string(), eager.to_string());
    Ok(())
}

/// Publish a fixture's checked namespace with separately addressable executable fields.
fn graph_fixture_body_view(
    file: &str,
    module: &mut BodyIrModule,
) -> Result<(internal_models::MappedView, ExecutableScopeRecords), Box<dyn std::error::Error>> {
    use incan_frontend::typechecker::executable_frames::encode_graph_executable_namespace;
    use internal_models_native::checker_records::{decode_owned_namespace_view, encode_graph_namespace_value};

    let scopes = ExecutableScopeRecords::pack(file, module)?;
    let bytes = encode_graph_executable_namespace(file, module, &scopes.digests, &scopes.slots)?;
    let graph = internal_models::GraphNamespaceValue {
        module: file.into(),
        interface: vec![1],
        body_ir: bytes,
        lowering_inputs: Vec::new(),
        package_roots: Vec::new(),
        call_reads: Vec::new(),
        call_reads_known: true,
        identity_proof: Vec::new(),
    };
    let encoded = encode_graph_namespace_value(&graph).map_err(|why| format!("{why:?}"))?;
    let backing = decode_owned_namespace_view(&encoded).map_err(|why| format!("{why:?}"))?;
    Ok((backing.body_ir, scopes))
}

/// The selected planning roster leaves computed statics in the indexed executable value.
#[test]
fn checked_graph_reads_only_the_selected_static_initializer() -> Result<(), Box<dyn std::error::Error>> {
    use incan_frontend::typechecker::executable_frames::{
        GraphExecutableBodyRows, encode_namespace_plan_roster, open_namespace_plan_roster,
    };
    use incan_semantics_core::body_ir::StaticInitializer;

    let source = "class Counter:\n    pub value: int\n\nstatic FIRST: Counter = Counter(value=2)\n\nstatic SECOND: Counter = Counter(value=3)\n\ndef total() -> int:\n    return FIRST.value + SECOND.value\n";
    let file = "lease.incn";
    let mut module = check_fixture(source)?;
    let (body_view, scopes) = graph_fixture_body_view(file, &mut module)?;
    let facts = namespace_nominal_frames(&module);
    let planning = encode_namespace_plan_roster(file, &mut module, &scopes, &facts)?;
    let mut layouts = RecordedLayouts::default();
    layouts.record_plan_frames("lease", Vec::new(), facts, "test".into())?;
    let mut spool = Vec::new();
    let leased = layouts
        .spool_selected_modules(&mut spool, [&module])?
        .ok_or("missing checked static lease")?;
    let spool = leased.install(&mut layouts, std::io::Cursor::new(spool))?;
    let declarations = open_namespace_plan_roster(&planning, file, None, |_, _, _| {
        Err("static placement opened an ordinary declaration scope".into())
    })?;
    let reader = internal_models::prepare_executable_namespace_reader()?;
    let rows = GraphExecutableBodyRows::open(
        &reader,
        &body_view,
        file,
        &module.module_id,
        module.bodies.len(),
        scopes.slots.len(),
    )?;
    assert_eq!(declarations.static_declarations.len(), 2);
    for position in [1, 0] {
        let StaticInitializer::Computed(declaration) = &declarations.static_declarations[position].initial else {
            return Err("missing computed initializer declaration".into());
        };
        let StaticInitializer::Computed(executable) = &module.static_declarations[position].initial else {
            return Err("missing computed initializer body".into());
        };
        assert!(declaration.block.stmts.is_empty() && declaration.scopes.is_empty());
        assert!(!executable.block.stmts.is_empty());
        assert_eq!(rows.static_initializer(position, declaration)?, **executable);
        assert_eq!(
            incan_lowering::NamespaceExecutableSource::demand(
                &*spool,
                declaration,
                NamespaceBodyDemand::StaticInitializer
            )?,
            **executable
        );
        assert!(rows.static_initializer(1 - position, declaration).is_err());
    }
    Ok(())
}

/// The two checked consumers can separately restore the original and the generic decorator computation.
#[test]
fn checked_graph_and_spool_restore_independent_decorator_roles() -> Result<(), Box<dyn std::error::Error>> {
    use incan_frontend::typechecker::executable_frames::{
        GraphExecutableBodyRows, encode_namespace_plan_roster, open_namespace_plan_roster,
    };

    let source =
        "def decorate[F](func: F) -> F:\n    return func\n\n@decorate\ndef echo[T](value: T) -> T:\n    return value\n";
    let file = "lease.incn";
    let mut module = check_fixture(source)?;
    let (body_view, scopes) = graph_fixture_body_view(file, &mut module)?;
    let facts = namespace_nominal_frames(&module);
    let planning = encode_namespace_plan_roster(file, &mut module, &scopes, &facts)?;
    let mut layouts = RecordedLayouts::default();
    layouts.record_plan_frames("lease", Vec::new(), facts, "test".into())?;
    let mut archive = Vec::new();
    let lease = layouts
        .spool_selected_modules(&mut archive, [&module])?
        .ok_or("missing checked decorator lease")?;
    let spool = lease.install(&mut layouts, std::io::Cursor::new(archive))?;
    let declarations = open_namespace_plan_roster(&planning, file, None, |_, _, _| {
        Err("decorator placement opened an ordinary declaration scope".into())
    })?;
    let reader = internal_models::prepare_executable_namespace_reader()?;
    let rows = GraphExecutableBodyRows::open(
        &reader,
        &body_view,
        file,
        &module.module_id,
        module.bodies.len(),
        scopes.slots.len(),
    )?;
    let [retained] = module.decorated_bindings.as_slice() else {
        return Err("missing checked decorator fixture".into());
    };
    let [declared] = declarations.decorated_bindings.as_slice() else {
        return Err("missing checked decorator declarations".into());
    };
    let original = &declared.original_body;
    let initializer = declared
        .initializer
        .as_deref()
        .ok_or("missing checked decorator initializer")?;
    let expected_initializer = retained
        .initializer
        .as_deref()
        .ok_or("missing executable decorator initializer")?;
    assert!(initializer.block.stmts.is_empty() && original.block.stmts.is_empty());
    assert_eq!(rows.decorator_initializer(0, initializer)?, *expected_initializer);
    assert_eq!(rows.decorator_original(0, original)?, retained.original_body);
    assert_eq!(
        spool.demand(initializer, NamespaceBodyDemand::DecoratorInitializer)?,
        *expected_initializer
    );
    assert_eq!(
        spool.demand(original, NamespaceBodyDemand::DecoratorOriginal)?,
        retained.original_body
    );
    assert_eq!(
        spool.demand(initializer, NamespaceBodyDemand::DecoratorInitializer)?,
        *expected_initializer
    );
    Ok(())
}

/// Demand a decorated overload's initializer and original without opening either visible wrapper.
#[test]
fn module_decorator_declares_distinct_checked_frames_before_demand() -> Result<(), Box<dyn std::error::Error>> {
    let source = concat!(
        "def pass_int(func: (int) -> int) -> (int) -> int:\n    return func\n\n",
        "def pass_bool(func: (bool) -> bool) -> (bool) -> bool:\n    return func\n\n",
        "@pass_int\ndef echo(value: int) -> int:\n    return value\n\n",
        "@pass_bool\ndef echo(value: bool) -> bool:\n    return value\n",
    );
    let directory = tempfile::tempdir()?;
    let directory = directory.path();
    issue_fixture(directory, source)?;
    let (tables, headers, checked) = prepare_frames(directory, "library", &[])?;
    let eager = eager_fixture_plan(directory, source, "library", &[])?;
    assert_eq!(tables.statics, eager.statics);
    let selected = headers
        .iter()
        .enumerate()
        .filter(|(_, header)| {
            header.name.ends_with("__incan_original") || header.name.starts_with("__incan_static_init_")
        })
        .map(|(position, _)| position)
        .rev()
        .collect::<Vec<_>>();
    assert_eq!(selected.len(), 4);
    for (count, position) in selected.into_iter().enumerate() {
        assert!(checked.checked_input(position)?.is_some());
        let header = &headers[position];
        let mut pending = checked.native.pending.lock().map_err(|why| why.to_string())?;
        let (mut function, _, _, _) = pending.lower(
            position,
            NamespaceBodyDemand::OrdinaryFrame {
                page_miss: "checked fixture",
            },
        )?;
        fold_native_frame(&mut function, checked.native.source_enums)?;
        assert!(header.matches(&function));
        let eager = eager
            .functions
            .iter()
            .find(|frame| frame.name == header.name)
            .ok_or("missing eager decorator frame")?;
        assert_eq!(postcard::to_allocvec(&function)?, postcard::to_allocvec(&**eager)?);
        let scopes = checked.spool.scopes.lock().map_err(|why| why.to_string())?;
        assert_eq!(scopes.len(), count + 1);
        assert!(scopes.values().all(|scope| scope.upgrade().is_none()));
    }
    Ok(())
}

/// Literal cells, the computed runner, and a checked runtime call declare their inputs before executable demand.
#[test]
fn static_runner_and_initializer_are_independent_checked_recipes() -> Result<(), Box<dyn std::error::Error>> {
    let source = concat!(
        "def seed() -> int:\n    print()\n    return 17\n\nstatic VALUE: int = seed()\n",
        "static ITEMS: list[int] = [1, 2]\n",
        "static COUNTS: dict[str, int] = {\"row\": 2}\n",
    );
    let directory = tempfile::tempdir()?;
    let directory = directory.path();
    issue_fixture(directory, source)?;
    let (tables, headers, checked) = prepare_frames(directory, "library", &[])?;
    let eager = eager_fixture_plan(directory, source, "library", &[])?;
    assert_eq!(tables.statics, eager.statics);
    assert_eq!(tables.externals, eager.externals);
    assert_eq!(headers.len(), 5);
    assert!(
        headers
            .iter()
            .map(|header| header.name.as_str())
            .eq(eager.functions.iter().map(|frame| frame.name.as_str()))
    );
    for (position, count) in [(4, 0), (3, 0), (1, 0), (2, 1), (0, 2)] {
        assert!(checked.checked_input(position)?.is_some());
        let function = checked.claim_from(position, &tables)?;
        assert!(headers[position].matches(&function));
        assert_eq!(
            postcard::to_allocvec(&**function)?,
            postcard::to_allocvec(&*eager.functions[position])?
        );
        let scopes = checked.spool.scopes.lock().map_err(|why| why.to_string())?;
        assert_eq!(scopes.len(), count);
        assert!(scopes.values().all(|scope| scope.upgrade().is_none()));
    }
    assert_eq!(
        &*checked.requested.lock().map_err(|why| why.to_string())?,
        &[4, 3, 1, 2, 0]
    );
    Ok(())
}

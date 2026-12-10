//! Exercise a checked spool through the stock MIR boundary in the driver's native query harness.

use super::super::{COMPILATION, Callbacks, active_plan, compilation_arguments, external_verification};
use super::{NativeBodySource, NativeQueryOwner, PlanReader};
use crate::native_declarations::{CallableHeader, DeclarationIndexes};
use incan_driver::unit::UnitKind;
use incan_frontend::body_ir::{BodyIrContext, ContextModules, ProviderOperationCatalog, build_body_ir_module};
use incan_frontend::{lexer, parser, typechecker::TypeChecker};
use incan_lowering::{
    NamespaceBodyDemand, PreparedOrdinaryFrames, RecordedLayouts, SourceInputs, UnitBodySpool, namespace_nominal_frames,
};
use incan_mir_plan_native::{FunctionSlot, Plan, PositionedFunction, source_span};
use rustc_driver::{Callbacks as RustcCallbacks, Compilation};
use rustc_interface::interface;
use rustc_middle::ty::TyCtxt;
use std::fs::File;
use std::path::Path;
use std::sync::{Arc, Mutex};

const OWNERS: [&str; 2] = ["first", "second"];
const SOURCE: &str = "def first() -> int:\n    return 17\n\ndef second() -> int:\n    return 23\n";

/// One fixture activation with only checked bodies pending when rustc enters the provider.
struct CheckedFrames {
    pending: Mutex<PreparedOrdinaryFrames>,
    requested: Mutex<Vec<usize>>,
}

impl NativeBodySource for CheckedFrames {
    /// Supply the fixture's checked digest before any native body is materialized.
    fn checked_input(&self, position: usize) -> Result<Option<String>, String> {
        let owner = OWNERS
            .get(position)
            .ok_or("native query selected an unrelated fixture owner")?;
        self.pending.lock().map_err(|why| why.to_string())?.body_input(owner)
    }

    /// Demand one fixture frame, recording successful claims after the lowerer drops its checked lease.
    fn claim(&self, position: usize) -> Result<Arc<PositionedFunction>, String> {
        let owner = OWNERS
            .get(position)
            .ok_or("native query selected an unrelated fixture owner")?;
        let (function, externals, instances, helpers) = self
            .pending
            .lock()
            .map_err(|why| why.to_string())?
            .lower(
                owner,
                NamespaceBodyDemand::OrdinaryFrame {
                    page_miss: "checked fixture",
                },
            )
            .map_err(String::from)?;
        assert!(externals.is_empty() && instances.is_empty() && helpers.is_empty());
        self.requested.lock().map_err(|why| why.to_string())?.push(position);
        Ok(FunctionSlot::from(function).share_body())
    }
}

/// Issue the checked archive and prepare the native declarations from the same checked owner roster.
fn prepare_frames(
    file: &Path,
    spool: &Path,
) -> Result<(Vec<CallableHeader>, Arc<CheckedFrames>), Box<dyn std::error::Error>> {
    let tokens = lexer::lex(SOURCE).map_err(|errors| format!("{errors:?}"))?;
    let parsed = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let owner = vec!["lease".into()];
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(owner.clone()));
    checker.check_program(&parsed).map_err(|errors| format!("{errors:?}"))?;
    let providers = ProviderOperationCatalog::new();
    let mut module = build_body_ir_module(
        &parsed,
        &owner,
        checker.type_info(),
        &BodyIrContext {
            modules: ContextModules::default(),
            provider_operations: &providers,
            registry_package: None,
            library_package: None,
            include_inline_tests: false,
        },
    );
    let mut layouts = RecordedLayouts::default();
    layouts.record_plan_frames("lease", Vec::new(), namespace_nominal_frames(&module), "test".into())?;
    let receipt = layouts
        .spool_selected_authored(File::create(spool)?, &module.bodies)?
        .ok_or("checked fixture had no selected spool bodies")?;
    let encoded = postcard::to_allocvec(&receipt)?;
    let received: UnitBodySpool = postcard::from_bytes(&encoded)?;
    received.install(&mut layouts, File::open(spool)?)?;
    for body in &mut module.bodies {
        body.block.stmts.clear();
        body.scopes.clear();
        body.panic_facts.clear();
    }
    let file = file.to_str().ok_or("invalid checked fixture path")?;
    let inputs = SourceInputs {
        sources: vec![SOURCE.to_owned()],
        files: vec![file.to_owned()],
        recorded_layouts: Arc::new(layouts),
        ..Default::default()
    };
    let pending = PreparedOrdinaryFrames::prepare(&[module], inputs, 0, "library")?;
    let mut declarations = Vec::new();
    for name in OWNERS {
        declarations.push(CallableHeader::from(pending.signature(name)?));
    }
    let encoded = postcard::to_allocvec(&declarations)?;
    Ok((
        postcard::from_bytes(&encoded)?,
        Arc::new(CheckedFrames {
            pending: Mutex::new(pending),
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
            tcx.mir_built(owner);
        }
        let observed = self
            .checked
            .requested
            .lock()
            .unwrap_or_else(|why| tcx.dcx().fatal(why.to_string()));
        assert_eq!(&*observed, &self.order);
        outcome
    }
}

/// Prove real rustc queries can consume ordinary checked frames from a file in either request order.
#[test]
fn native_checked_spool_frames_can_lower_at_mir_built() -> Result<(), Box<dyn std::error::Error>> {
    let _compilation = COMPILATION.lock().map_err(|why| why.to_string())?;
    let identity = crate::identity::verify_loaded_test_sysroot()?;
    let directory = tempfile::tempdir()?;
    let file = directory.path().join("lease.incn");
    let output = directory.path().join("libchecked_queries.rlib");
    let spool = directory.path().join("checked.incnbody");
    std::fs::write(&file, SOURCE)?;
    let args = compilation_arguments("checked_queries", &output, &identity, UnitKind::Library, false, &[]);
    let mut previous = None;
    for order in [[0, 1], [1, 0]] {
        let (declarations, checked) = prepare_frames(&file, &spool)?;
        let source = file.to_str().ok_or("invalid checked fixture path")?;
        let plan = Plan::new(
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            source_span(source, 1, 1),
        );
        let indexes = DeclarationIndexes::for_names(
            declarations.iter().map(|declaration| declaration.name.as_str()),
            &plan.externals,
        );
        let mut reader = PlanReader::for_unit(plan, indexes, Default::default(), None, Vec::new(), false)?;
        reader.query_owners = declarations.iter().map(NativeQueryOwner::from).collect();
        reader.headers = Some(declarations.into());
        reader.executable = checked.clone();
        reader.issue_query_inputs()?;
        let mut callbacks = CheckedQueries {
            native: Callbacks {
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
                requirements: Default::default(),
                plan_report: None,
                external_verification: external_verification::VerifiedExternals::empty(),
            },
            checked,
            order,
        };
        rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(&args, &mut callbacks))
            .map_err(|_| "native checked body demand test failed")?;
        let archive = std::fs::read(&output)?;
        if let Some(first) = &previous {
            assert!(
                &archive == first,
                "request order changed the checked fixture's rlib bytes"
            );
        } else {
            previous = Some(archive);
        }
    }
    Ok(())
}

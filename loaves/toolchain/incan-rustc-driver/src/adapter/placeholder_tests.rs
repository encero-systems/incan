//! Exercise rustc's native MIR query with a closure declaration and an empty native reader.

use super::PlanReader;
use crate::adapter::{COMPILATION, FAILURE, rustc_queries};
use crate::plan::Plan;
use incan_mir_plan_native::source_span;
use rustc_ast as ast;
use rustc_driver::Compilation;
use rustc_interface::interface::{Compiler, Config};
use rustc_middle::ty::TyCtxt;
use std::sync::Arc;

const CONSTRUCTOR: &str = "probe_constructor";

struct MissingClosureReader {
    empty_reader: Option<Arc<PlanReader>>,
}

impl rustc_driver::Callbacks for MissingClosureReader {
    /// Use the same query override as a normal native compilation.
    fn config(&mut self, config: &mut Config) {
        config.override_queries = Some(|_, providers| providers.queries.mir_built = rustc_queries::mir_built);
    }

    /// Admit the fixture's constructor through the production placeholder inventory.
    fn after_crate_root_parsing(&mut self, _: &Compiler, krate: &mut ast::Crate) -> Compilation {
        for item in &krate.items {
            rustc_queries::placeholders::record_ast(item, None);
        }
        Compilation::Continue
    }

    /// Request the constructor callback's MIR without executing the resulting code.
    fn after_expansion(&mut self, _: &Compiler, tcx: TyCtxt<'_>) -> Compilation {
        let Some(reader) = self.empty_reader.take() else {
            tcx.dcx().fatal("test reader already installed");
        };
        if let Err(error) = rustc_queries::install_active_plan(reader) {
            tcx.dcx().fatal(error.to_string());
        }
        let closure = tcx
            .hir_body_owners()
            .find(|def| tcx.def_kind(*def) == rustc_hir::def::DefKind::Closure);
        let Some(closure) = closure else {
            tcx.dcx().fatal("test constructor did not declare a closure");
        };
        let _ = tcx.mir_built(closure);
        Compilation::Stop
    }
}

/// A missing native closure reader must refuse the injected placeholder.
#[test]
fn missing_closure_mir_refuses_the_placeholder() -> Result<(), Box<dyn std::error::Error>> {
    let span = source_span("probe.rs", 1, 1);
    let empty = Plan::new(Vec::new(), Vec::new(), Vec::new(), Vec::new(), span);
    let mut callbacks = MissingClosureReader {
        empty_reader: Some(Arc::new(PlanReader::for_unit(
            empty,
            crate::native_declarations::DeclarationIndexes::new(&[], &[]),
            Default::default(),
            None,
            Vec::new(),
            false,
        )?)),
    };
    let source = "pub fn probe_constructor() -> Box<dyn Fn()> { Box::new(move || loop {}) }\n";
    assert_missing_mir(source, &mut callbacks, CONSTRUCTOR, "closure constructor")
}

/// Check the typed refusal and verify that it carries the owner and the declaration's role.
pub(super) fn assert_missing_mir(
    source: &str,
    callbacks: &mut (impl rustc_driver::Callbacks + Send),
    owner: &str,
    kind: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let identity = crate::identity::verify_loaded_test_sysroot()?;
    let directory = tempfile::tempdir()?;
    let root = directory.path().join("probe.rs");
    std::fs::write(&root, source)?;
    let args = vec![
        "rustc".into(),
        "--crate-type=lib".into(),
        "--emit=metadata".into(),
        "--sysroot".into(),
        identity.sysroot.to_string_lossy().into_owned(),
        root.to_string_lossy().into_owned(),
    ];
    let _lease = COMPILATION.lock().map_err(|error| error.to_string())?;
    let result = rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(&args, callbacks));
    let failure = FAILURE.lock().map_err(|error| error.to_string())?.take();
    let message = failure.map(|error| error.to_string());
    assert!(result.is_err(), "rustc compiled the placeholder for `{owner}`");
    assert!(
        message
            .as_ref()
            .is_some_and(|text| text.contains(owner) && text.contains(kind)),
        "expected the owner and placeholder kind, got {message:?}"
    );
    Ok(())
}

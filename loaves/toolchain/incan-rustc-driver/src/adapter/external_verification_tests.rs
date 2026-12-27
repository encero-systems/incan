//! Check borrowed callback admission against real Rust declarations, including their escape constraints.

use rustc_driver::{Callbacks, Compilation};
use rustc_middle::ty::TyCtxt;

use crate::plan::{ExternalFunction, PlanType};

const DECLARATIONS: &str = r#"
pub fn once<R, F: FnOnce() -> R>(_: u8, callback: F) -> R { callback() }
pub fn mutable<R, F: FnMut() -> R>(_: u8, mut callback: F) -> R { callback() }
pub fn shared<R, F: Fn() -> R>(_: u8, callback: F) -> R { callback() }
pub fn nested<F: Fn()>(callback: F, _: &mut Option<F>) { callback() }
pub fn repeated<F: Fn()>(callback: F, again: F) { callback(); again(); }
pub fn retained<F: Fn() + 'static>(callback: F) { callback() }
pub unsafe fn unchecked<F: Fn()>(callback: F) { callback() }
"#;

/// Retain each declaration's owned-result and borrowed-result admission for assertions outside rustc.
#[derive(Default)]
struct Observe {
    results: Vec<(String, bool, bool)>,
}

impl Callbacks for Observe {
    /// Check exact declaration binders and predicates before their regions can be erased by native lowering.
    fn after_analysis(&mut self, _: &rustc_interface::interface::Compiler, tcx: TyCtxt<'_>) -> Compilation {
        let signature = vec![PlanType::Unit];
        for def in tcx.hir_body_owners() {
            let name = tcx.item_name(def.to_def_id()).to_string();
            let callback = PlanType::BorrowingClosure(signature.clone());
            let generic_result = matches!(name.as_str(), "once" | "mutable" | "shared");
            let arguments = if generic_result {
                vec![PlanType::Int, callback]
            } else {
                vec![callback]
            };
            let mut external = ExternalFunction {
                path: name.clone(),
                type_arguments: arguments,
                parameters: Vec::new(),
                return_type: PlanType::Int,
                span: incan_mir_plan_native::source_span("callbacks.rs", 1, 1),
            };
            let owned = super::verify_borrowed_callback(tcx, def.to_def_id(), &external).is_ok();
            external.return_type = PlanType::ScalarRef(vec![PlanType::Int]);
            let borrowed = super::verify_borrowed_callback(tcx, def.to_def_id(), &external).is_ok();
            self.results.push((name, owned, borrowed));
        }
        Compilation::Stop
    }
}

/// FnOnce, FnMut and Fn binders accept independent inputs and owned results; nested, duplicate, retained and unsafe
/// inputs remain refused, and no declaration can lend a result after the callback's erased loan expires.
#[test]
fn borrowed_native_callbacks_keep_their_call_scope() -> Result<(), Box<dyn std::error::Error>> {
    let _lease = crate::adapter::COMPILATION.lock().map_err(|error| error.to_string())?;
    let identity = crate::identity::verify_loaded_test_sysroot()?;
    let scratch = tempfile::tempdir()?;
    let root = scratch.path().join("callbacks.rs");
    std::fs::write(&root, DECLARATIONS)?;
    let args = vec![
        "rustc".into(),
        "--crate-type=lib".into(),
        "--emit=metadata".into(),
        "--out-dir".into(),
        scratch.path().to_string_lossy().into_owned(),
        "--sysroot".into(),
        identity.sysroot.to_string_lossy().into_owned(),
        root.to_string_lossy().into_owned(),
    ];
    let mut callbacks = Observe::default();
    assert!(rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(&args, &mut callbacks)).is_ok());
    callbacks.results.sort_by(|left, right| left.0.cmp(&right.0));
    assert_eq!(callbacks.results.len(), 7);
    for (name, owned, borrowed) in callbacks.results {
        assert_eq!(owned, matches!(name.as_str(), "once" | "mutable" | "shared"), "{name}");
        assert!(!borrowed, "{name} admitted a borrowed result");
    }
    Ok(())
}

//! Check borrowed callback admission against real Rust declarations, including their escape constraints.

use rustc_driver::{Callbacks, Compilation};
use rustc_middle::ty::TyCtxt;

use crate::plan::{ExternalFunction, ListLeaf, PlanType};

const DECLARATIONS: &str = r#"
pub fn once<R, F: FnOnce() -> R>(_: u8, callback: F) -> R { callback() }
pub fn mutable<R, F: FnMut() -> R>(_: u8, mut callback: F) -> R { callback() }
pub fn shared<R, F: Fn() -> R>(_: u8, callback: F) -> R { callback() }
pub fn nested<F: Fn()>(callback: F, _: &mut Option<F>) { callback() }
pub fn repeated<F: Fn()>(callback: F, again: F) { callback(); again(); }
pub fn retained<F: Fn() + 'static>(callback: F) { callback() }
pub unsafe fn unchecked<F: Fn()>(callback: F) { callback() }
pub fn container_length<F>(_: &Vec<F>) -> i64 { 0 }
pub fn container_empty<F>() -> Vec<F> { Vec::new() }
pub fn container_view<F>(values: &mut Vec<F>) -> &mut F { &mut values[0] }
pub fn container_static<F: 'static>(_: &Vec<F>) -> i64 { 0 }
pub fn container_result<F, R>(_: &Vec<F>, result: R) -> R { result }
pub fn unrelated_view<'a, 'b, F>(_: &'a mut Vec<F>, value: &'b mut F) -> &'b mut F { value }
pub unsafe fn unchecked_container<F>(_: &Vec<F>) -> i64 { 0 }
"#;

/// Retain each declaration's owned-result and borrowed-result admission for assertions outside rustc.
#[derive(Default)]
struct Observe {
    results: Vec<(String, bool, bool)>,
    payload_results: Vec<(String, bool, bool)>,
    direct_payloads: Vec<(String, bool)>,
}

impl Callbacks for Observe {
    /// Check exact declaration binders and predicates before their regions can be erased by native lowering.
    fn after_analysis(&mut self, _: &rustc_interface::interface::Compiler, tcx: TyCtxt<'_>) -> Compilation {
        let signature = vec![PlanType::Unit];
        for def in tcx.hir_body_owners() {
            let name = tcx.item_name(def.to_def_id()).to_string();
            if name.starts_with("container_") || name == "unrelated_view" || name == "unchecked_container" {
                self.container(tcx, def.to_def_id(), name);
                continue;
            }
            let callback = PlanType::BorrowingClosure(signature.clone());
            let generic_result = matches!(name.as_str(), "once" | "mutable" | "shared");
            let arguments = if generic_result {
                vec![PlanType::Int, callback]
            } else {
                vec![callback]
            };
            let mut external = ExternalFunction {
                loan_contract: Default::default(),
                path: name.clone(),
                type_arguments: arguments,
                parameters: Vec::new(),
                return_type: PlanType::Int,
                span: incan_mir_plan_native::source_span("callbacks.rs", 1, 1),
            };
            let owned = super::verify_borrowed_callback(tcx, def.to_def_id(), &external).is_ok();
            external.return_type = PlanType::ScalarRef(vec![PlanType::Int]);
            let borrowed = super::verify_borrowed_callback(tcx, def.to_def_id(), &external).is_ok();
            external.loan_contract.container_payloads = vec![if generic_result { 1 } else { 0 }];
            external.return_type = PlanType::Int;
            external.parameters = vec![PlanType::U8, PlanType::BorrowingClosure(signature.clone())];
            self.direct_payloads.push((
                name.clone(),
                super::container_loans::verify(tcx, def.to_def_id(), &external).is_ok(),
            ));
            self.results.push((name, owned, borrowed));
        }
        Compilation::Stop
    }
}

impl Observe {
    /// Exercise storage witnesses and receiver-linked views without changing the existing callback refusal matrix.
    fn container(&mut self, tcx: TyCtxt<'_>, def: rustc_hir::def_id::DefId, name: String) {
        let signature = vec![PlanType::Unit];
        let leaf = ListLeaf::ExclusiveClosure(signature.clone());
        let view = name == "container_view" || name == "unrelated_view";
        let parameters = match name.as_str() {
            "container_empty" => Vec::new(),
            "container_view" => vec![PlanType::ListMutRef(leaf.clone(), 1)],
            "container_result" => vec![
                PlanType::ListRef(leaf.clone(), 1),
                PlanType::ScalarRef(vec![PlanType::Int]),
            ],
            "unrelated_view" => vec![
                PlanType::ListMutRef(leaf.clone(), 1),
                PlanType::ExclusiveClosureRef(signature.clone()),
            ],
            _ => vec![PlanType::ListRef(leaf.clone(), 1)],
        };
        let mut external = ExternalFunction {
            loan_contract: incan_mir_plan_native::ExternalLoanContract {
                container_payloads: vec![0],
                result_source: view.then_some(0),
            },
            path: name.clone(),
            type_arguments: if name == "container_result" {
                vec![
                    PlanType::ExclusiveClosure(signature.clone()),
                    PlanType::ScalarRef(vec![PlanType::Int]),
                ]
            } else {
                vec![PlanType::ExclusiveClosure(signature.clone())]
            },
            parameters,
            return_type: match name.as_str() {
                "container_empty" => PlanType::List(leaf, 1),
                "container_result" => PlanType::ScalarRef(vec![PlanType::Int]),
                _ if view => PlanType::ExclusiveClosureRef(signature),
                _ => PlanType::Int,
            },
            span: incan_mir_plan_native::source_span("callbacks.rs", 1, 1),
        };
        let admitted = super::container_loans::verify(tcx, def, &external).is_ok();
        let args = tcx.mk_args(&[]);
        let key = super::signature_key(tcx, def, args, &[], tcx.types.unit, Some(&external.loan_contract));
        external.loan_contract.result_source = Some(42);
        assert_ne!(
            key,
            super::signature_key(tcx, def, args, &[], tcx.types.unit, Some(&external.loan_contract))
        );
        let wrong_source = super::container_loans::verify(tcx, def, &external).is_ok();
        self.payload_results.push((name, admitted, wrong_source));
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
    assert_eq!(callbacks.direct_payloads.len(), 7);
    for (name, admitted) in callbacks.direct_payloads {
        assert!(!admitted, "{name} admitted a direct callback as a container payload");
    }
    assert_eq!(callbacks.payload_results.len(), 7);
    for (name, admitted, wrong_source) in callbacks.payload_results {
        assert_eq!(
            admitted,
            matches!(name.as_str(), "container_length" | "container_empty" | "container_view"),
            "{name}"
        );
        assert!(!wrong_source, "{name} invented a result source");
    }
    Ok(())
}

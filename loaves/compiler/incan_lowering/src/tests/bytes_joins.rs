//! `a + b` on bytes lends each operand as a byte slice, owned bytes and frozen bytes alike, and joins them in one
//! runtime call that allocates the result once; no operand is copied on the way.

use std::sync::Arc;

use incan_mir_plan_native::{CalleeKind, ListLeaf, Local, PlanType, SourceSpan, TerminatorKind, source_span};
use incan_semantics_core::body_ir::{
    ArgumentElement, BodyIrModule, Constant, HelperOp, LocalId, Operand, OwnershipFact, Place as SourcePlace,
};

use crate::builtin_calls::lower_runtime_helper;
use crate::program_context::synthetic_program_context;
use crate::string_input::{SyntheticFrame, synthetic_builder};

/// The source position every operation of these frames is attributed to.
fn span() -> SourceSpan {
    source_span("bytes_joins.incn", 1, 1)
}

/// The runtime paths the frame calls, in block order.
fn called_paths(blocks: &[incan_mir_plan_native::BasicBlock]) -> Vec<String> {
    blocks
        .iter()
        .filter_map(|block| match &block.terminator.kind {
            TerminatorKind::Call(callee, ..) => match &callee.kind {
                CalleeKind::External(path) | CalleeKind::Instantiated(path, _) => Some(path.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// Lower `left + right` over a bytes local and `right`, an operand of the frame's frozen bytes local or a literal,
/// into the frame's result local, and return the paths it calls.
fn joined(right: Operand) -> Result<Vec<String>, String> {
    let span = span();
    let bytes = PlanType::List(ListLeaf::U8, 1);
    let module = BodyIrModule::declarations_only("bytes_joins".into());
    let local = |ty: PlanType| Local { ty, span: span.clone() };
    let mut builder = synthetic_builder(
        synthetic_program_context(&module, Arc::default()),
        SyntheticFrame {
            locals: vec![local(bytes.clone()), local(bytes), local(PlanType::FrozenBytes)],
            parameter_count: 2,
            file: "bytes_joins.incn".into(),
            module_identity: "bytes_joins".into(),
            unions: Vec::new(),
            intrinsics: Vec::new(),
            name: "join".into(),
            owned: Vec::new(),
        },
    );
    let _ = builder.new_block(&span);
    let left = Operand::place(SourcePlace::from_local(LocalId(1)), OwnershipFact::Borrow, false);
    let arguments = [ArgumentElement::One(left), ArgumentElement::One(right)];
    lower_runtime_helper(
        &mut builder,
        HelperOp::BytesConcat,
        &arguments,
        &Some(SourcePlace::from_local(LocalId(0))),
        &span,
    )?;
    Ok(called_paths(&builder.blocks))
}

/// Owned bytes beside frozen bytes or a literal join in one call: frozen bytes are viewed in place, never copied.
#[test]
fn bytes_join_lends_both_operands_and_calls_the_join_once() -> Result<(), String> {
    let frozen = Operand::place(SourcePlace::from_local(LocalId(2)), OwnershipFact::Borrow, false);
    let paths = joined(frozen)?;
    let joins = paths
        .iter()
        .filter(|path| *path == "incan_native_runtime::concat_bytes")
        .count();
    assert_eq!(joins, 1, "{paths:?}");
    assert!(
        paths
            .iter()
            .any(|path| path == "incan_native_runtime::frozen_bytes_view"),
        "{paths:?}"
    );
    assert!(
        !paths
            .iter()
            .any(|path| path.contains("copy_frozen_bytes") || path.contains("clone_list")),
        "{paths:?}"
    );
    let literal = joined(Operand::Constant(Constant::Bytes(b"!".to_vec())))?;
    assert_eq!(
        literal
            .iter()
            .filter(|path| *path == "incan_native_runtime::concat_bytes")
            .count(),
        1,
        "{literal:?}"
    );
    Ok(())
}

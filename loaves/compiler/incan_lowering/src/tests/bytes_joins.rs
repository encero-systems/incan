//! `a + b` and `a in b` on bytes lend each operand as a byte slice, owned bytes and frozen bytes alike, and join or
//! search them in one runtime call; the join allocates its result once, the search nothing, and no operand is copied
//! on the way.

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

/// Lower `needle in haystack` (`not in` when `negate`) with the frame's frozen bytes local as the haystack and its
/// owned bytes parameter as the needle into a boolean local, and return the paths it calls.
fn contained(negate: bool) -> Result<Vec<String>, String> {
    let span = span();
    let bytes = PlanType::List(ListLeaf::U8, 1);
    let module = BodyIrModule::declarations_only("bytes_joins".into());
    let local = |ty: PlanType| Local { ty, span: span.clone() };
    let mut builder = synthetic_builder(
        synthetic_program_context(&module, Arc::default()),
        SyntheticFrame {
            // The plan's slot 0 is the frame's own result; Body IR local `n` is plan slot `n + 1`.
            locals: vec![
                local(PlanType::Unit),
                local(PlanType::Bool),
                local(bytes),
                local(PlanType::FrozenBytes),
            ],
            parameter_count: 2,
            file: "bytes_joins.incn".into(),
            module_identity: "bytes_joins".into(),
            unions: Vec::new(),
            intrinsics: Vec::new(),
            name: "contain".into(),
            owned: Vec::new(),
        },
    );
    let _ = builder.new_block(&span);
    let read = |local: u32| Operand::place(SourcePlace::from_local(LocalId(local)), OwnershipFact::Borrow, false);
    let arguments = [ArgumentElement::One(read(2)), ArgumentElement::One(read(1))];
    let helper = if negate {
        HelperOp::BytesNotContains
    } else {
        HelperOp::BytesContains
    };
    lower_runtime_helper(
        &mut builder,
        helper,
        &arguments,
        &Some(SourcePlace::from_local(LocalId(0))),
        &span,
    )?;
    Ok(called_paths(&builder.blocks))
}

/// Membership lends the frozen haystack through its view and the owned needle as its slice, and calls the runtime
/// search once, copying and allocating nothing.
#[test]
fn bytes_membership_lends_both_operands_and_searches_once() -> Result<(), String> {
    for (negate, search) in [
        (false, "incan_native_runtime::contains_bytes"),
        (true, "incan_native_runtime::not_contains_bytes"),
    ] {
        let paths = contained(negate)?;
        assert_eq!(paths.iter().filter(|path| *path == search).count(), 1, "{paths:?}");
        assert!(
            paths
                .iter()
                .any(|path| path == "incan_native_runtime::frozen_bytes_view"),
            "{paths:?}"
        );
        assert!(
            !paths.iter().any(|path| path.contains("copy_frozen_bytes")
                || path.contains("clone_list")
                || path.contains("concat_bytes")),
            "{paths:?}"
        );
    }
    Ok(())
}

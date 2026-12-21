//! A list spread moves the elements of its owned source onto the literal it splices into, copying none.

use std::sync::Arc;

use incan_mir_plan_native::{
    CalleeKind, ListLeaf, Local, OperandKind, PlanType, SourceSpan, TerminatorKind, source_span,
};
use incan_semantics_core::body_ir::{
    AggregateKind, ArgumentElement, BodyIrModule, LocalId, Operand, OwnershipFact, Place as SourcePlace, Rvalue,
    SpreadElement, SpreadKind,
};

use crate::assignments::lower_assignment;
use crate::program_context::synthetic_program_context;
use crate::string_input::{SyntheticFrame, synthetic_builder};

fn span() -> SourceSpan {
    source_span("list_spreads.incn", 1, 1)
}

/// `[*source]` over a list the frame owns and reads no more passes that list to the splice by value, so its elements
/// move and their type needs no copy.
#[test]
fn a_spread_moves_its_owned_source_elements() -> Result<(), String> {
    let span = span();
    let numbers = PlanType::List(ListLeaf::Int, 1);
    let module = BodyIrModule::declarations_only("list_spreads".into());
    let mut builder = synthetic_builder(
        synthetic_program_context(&module, Arc::default()),
        SyntheticFrame {
            locals: vec![
                Local {
                    ty: PlanType::Unit,
                    span: span.clone(),
                },
                Local {
                    ty: numbers.clone(),
                    span: span.clone(),
                },
                Local {
                    ty: numbers.clone(),
                    span: span.clone(),
                },
            ],
            parameter_count: 0,
            file: "list_spreads.incn".into(),
            module_identity: "list_spreads".into(),
            unions: Vec::new(),
            intrinsics: Vec::new(),
            name: "splice".into(),
            owned: vec![2],
        },
    );
    let _ = builder.new_block(&span);
    let source = Operand::place(SourcePlace::from_local(LocalId(1)), OwnershipFact::Move, true);
    let literal = Rvalue::Aggregate(
        AggregateKind::List,
        vec![ArgumentElement::Spread(SpreadElement {
            source,
            kind: SpreadKind::Sequence,
        })],
    );
    lower_assignment(
        &module,
        &mut builder,
        &SourcePlace::from_local(LocalId(0)),
        &literal,
        &span,
    )?;
    let splices = builder
        .blocks
        .iter()
        .filter_map(|block| match &block.terminator.kind {
            TerminatorKind::Call(callee, arguments, ..) => match &callee.kind {
                CalleeKind::Instantiated(path, _) if path == "incan_native_runtime::extend_list" => {
                    Some(Err(format!("the spread copied its source through {path}")))
                }
                CalleeKind::Instantiated(path, _) if path == "incan_native_runtime::move_into_list" => {
                    Some(Ok(arguments.clone()))
                }
                _ => None,
            },
            _ => None,
        })
        .collect::<Result<Vec<_>, _>>()?;
    let [arguments] = splices.as_slice() else {
        return Err(format!("expected one moving splice, found {}", splices.len()));
    };
    let moved = arguments
        .get(1)
        .is_some_and(|operand| matches!(&operand.kind, OperandKind::Move(place) if place.local == 2));
    assert!(moved, "the splice did not take its source by value: {arguments:?}");
    Ok(())
}

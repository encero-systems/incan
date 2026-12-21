//! A field the checked body moves out of a model it owns leaves the model; text stays in the model and is copied,
//! as a type parameter's field closed as text is.

use std::sync::Arc;

use incan_mir_plan_native::{
    ListLeaf, Local, OperandKind, Place, PlanType, Projection, RvalueKind, SourceSpan, StatementKind, source_span,
};
use incan_semantics_core::body_ir::{BodyIrModule, OwnershipFact};

use crate::checked_values::target_read;
use crate::frame::Builder;
use crate::native_type_identity::ConstructorIndex;
use crate::program_context::synthetic_program_context;
use crate::string_input::{SyntheticFrame, synthetic_builder};

/// The local owning a model whose slot 0 holds text and slot 1 a list of integers.
const OWNER: i64 = 1;

fn numbers() -> PlanType {
    PlanType::List(ListLeaf::Int, 1)
}

fn owner_frame(span: &SourceSpan) -> Builder {
    let module = BodyIrModule::declarations_only("field_moves".into());
    let program = synthetic_program_context(&module, Arc::new(ConstructorIndex::default()));
    let mut builder = synthetic_builder(
        program,
        SyntheticFrame {
            locals: vec![
                Local {
                    ty: PlanType::Unit,
                    span: span.clone(),
                },
                Local {
                    ty: PlanType::Model(0, "Entry".into()),
                    span: span.clone(),
                },
            ],
            parameter_count: 0,
            file: "field_moves.incn".into(),
            module_identity: "field_moves".into(),
            unions: Vec::new(),
            intrinsics: Vec::new(),
            name: "field_moves".into(),
            owned: vec![OWNER],
        },
    );
    builder.new_block(span);
    crate::tests::issue_calls(
        &mut builder,
        &[crate::frame_runtime::FrameRuntimeCall::CloneText.declare(span)],
    );
    builder
}

fn field(slot: i64, ty: PlanType, span: &SourceSpan) -> Place {
    Place {
        local: OWNER,
        projection: Projection::Field(slot, ty),
        span: span.clone(),
    }
}

/// A moved list field leaves its owner; a moved text field is copied out of it and its owner keeps it.
#[test]
fn a_moved_field_leaves_its_owner_unless_it_is_text() -> Result<(), String> {
    let span = source_span("field_moves.incn", 2, 5);
    let mut builder = owner_frame(&span);
    let list = target_read(&mut builder, field(1, numbers(), &span), OwnershipFact::Move, &span)?;
    assert_eq!(list.kind, OperandKind::Move(field(1, numbers(), &span)));
    assert!(builder.blocks.iter().all(|block| block.statements.is_empty()));
    let text = target_read(
        &mut builder,
        field(0, PlanType::String, &span),
        OwnershipFact::Move,
        &span,
    )?;
    let OperandKind::Move(copy) = &text.kind else {
        return Err(format!("the text field was read as {:?}", text.kind));
    };
    assert_ne!(copy.local, OWNER, "a text field must stay in its model");
    let borrowed = builder
        .blocks
        .iter()
        .flat_map(|block| &block.statements)
        .any(|statement| {
            matches!(&statement.kind, StatementKind::Assign(_, value)
                if matches!(&value.kind, RvalueKind::Borrow(place) if place.local == OWNER))
        });
    assert!(borrowed, "the text copy reads the field through a shared reference");
    Ok(())
}

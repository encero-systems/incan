//! A field the checked body moves out of a model it owns leaves the model, text included, as a type parameter's field
//! closed as text does; a field read through a reference is copied out of it.

use std::sync::Arc;

use incan_mir_plan_native::{ListLeaf, Local, OperandKind, Place, PlanType, Projection, SourceSpan, source_span};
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
    builder
}

fn field(slot: i64, ty: PlanType, span: &SourceSpan) -> Place {
    Place {
        local: OWNER,
        projection: Projection::Field(slot, ty),
        span: span.clone(),
    }
}

/// A moved list field and a moved text field both leave their owner: neither is copied, and the owner is not read.
#[test]
fn a_moved_field_leaves_its_owner() -> Result<(), String> {
    let span = source_span("field_moves.incn", 2, 5);
    let mut builder = owner_frame(&span);
    let list = target_read(&mut builder, field(1, numbers(), &span), OwnershipFact::Move, &span)?;
    assert_eq!(list.kind, OperandKind::Move(field(1, numbers(), &span)));
    let text = target_read(
        &mut builder,
        field(0, PlanType::String, &span),
        OwnershipFact::Move,
        &span,
    )?;
    assert_eq!(text.kind, OperandKind::Move(field(0, PlanType::String, &span)));
    assert!(
        builder.blocks.iter().all(|block| block.statements.is_empty()),
        "a moved field is neither borrowed nor copied"
    );
    Ok(())
}

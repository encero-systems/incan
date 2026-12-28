//! Shared JSON reads of retained source enum layouts with an exact checked serde capability.

use incan_mir_plan_native::{ExternalFunction, Place, PlanType, RvalueKind, SourceSpan, assign as plan_assign};
use incan_semantics_core::body_ir::Operand as SourceOperand;

use crate::checked_values::scalar_place;
use crate::frame::{Builder, place_type, read_place, temporary};
use crate::plan_indices::table_position;

/// Borrow a whole source enum through its retained Serialize derive; propagated raw-value refusals remain upstream.
pub fn serialize_enum_operand(
    builder: &mut Builder,
    value: &SourceOperand,
    destination: Place,
    span: &SourceSpan,
) -> Result<bool, String> {
    let SourceOperand::Place(read) = value else {
        return Ok(false);
    };
    if !read.place.projection.is_empty() || read.place.local_id().is_none() {
        return Ok(false);
    }
    let source = scalar_place(builder, &read.place, span)?;
    let PlanType::Enum(owner, name) = place_type(&builder.locals, &source) else {
        return Ok(false);
    };
    let Some(declaration) = builder.enums().get(table_position(owner)) else {
        return Ok(false);
    };
    if !declaration.derives.iter().any(|derive| derive == "serde::Serialize") {
        return Err("unsupported Body IR enum JSON serialization without serde::Serialize".into());
    }
    let reference_type = PlanType::EnumRef(owner, name.clone());
    let reference = temporary(builder, reference_type.clone(), span);
    builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(source), span));
    let path = "incan_native_runtime::serialize_model";
    let ty = PlanType::Enum(owner, name);
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path: path.into(),
        type_arguments: vec![ty],
        parameters: vec![reference_type],
        return_type: PlanType::String,
        span: span.clone(),
    };
    builder.claim_declared(declaration, span)?.emit(
        builder,
        vec![read_place(reference, false, span)],
        destination,
        span,
    )?;
    Ok(true)
}

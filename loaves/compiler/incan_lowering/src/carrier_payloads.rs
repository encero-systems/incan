//! Copy or clone the active payload using its exact native storage.

use incan_mir_plan_native::{
    CalleeKind, ExternalFunction, Operand as PlanOperand, Place, PlanType, RvalueKind, SourceSpan,
    assign as plan_assign,
};

use crate::frame::{Builder, place_type, read_place, temporary, terminate_call, track_rvalue_moves};
use crate::frozen_plan::frozen_observation_type;
use crate::numerics::numeric_carrier;
use crate::text_plan::clone_text;
use crate::tuples::{is_tuple_type, tuple_fields, tuple_has_owners};

/// Copy scalar and frozen payloads, including baked text and byte slices in tuples. Clone an active owned payload.
pub fn carrier_payload_value(builder: &mut Builder, place: Place, span: &SourceSpan) -> Result<PlanOperand, String> {
    let ty = place_type(&builder.locals, &place);
    if matches!(ty, PlanType::Tuple(_)) {
        return clone_tuple_operand(builder, place, span);
    }
    if let PlanType::Closure(signature) = &ty {
        return crate::callable_values::cloned_closure(builder, place, signature, span);
    }
    let declaration = carrier_payload_clone_declaration(&ty, span)
        .map_err(|error| format!("{error} in {} at {}", builder.name, span.line))?;
    let Some(declaration) = declaration else {
        return Ok(read_place(place, false, span));
    };
    let output = emit_borrowed_native_value(builder, place, declaration, span);
    Ok(read_place(output, true, span))
}

/// Declare the native Clone of a checked active payload. Primitive and already borrowed payloads copy in place.
pub(crate) fn carrier_payload_clone_declaration(
    ty: &PlanType,
    span: &SourceSpan,
) -> Result<Option<ExternalFunction>, String> {
    if numeric_carrier(ty) || matches!(ty, PlanType::Bool | PlanType::Unit) || frozen_observation_type(ty) {
        return Ok(None);
    }
    let reference = match ty {
        PlanType::FunctionPointer(_)
        | PlanType::ScalarRef(_)
        | PlanType::StringRef
        | PlanType::ListRef(..)
        | PlanType::SetRef(_)
        | PlanType::DictRef(..)
        | PlanType::TupleRef(_)
        | PlanType::ModelRef(..)
        | PlanType::EnumRef(..)
        | PlanType::ValidationErrorRef => return Ok(None),
        PlanType::Parameter(..) | PlanType::Applied(..) => PlanType::ScalarRef(vec![ty.clone()]),
        PlanType::String => PlanType::StringRef,
        PlanType::ValidationError => PlanType::ValidationErrorRef,
        PlanType::List(leaf, depth) => PlanType::ListRef(leaf.clone(), *depth),
        PlanType::Set(leaf) => PlanType::SetRef(leaf.clone()),
        PlanType::Dict(key, value) => PlanType::DictRef(key.clone(), value.clone()),
        PlanType::Enum(owner, name) => PlanType::EnumRef(*owner, name.clone()),
        PlanType::Model(owner, name) => PlanType::ModelRef(*owner, name.clone()),
        _ => return Err(format!("unsupported Body IR intrinsic payload clone type {ty:?}")),
    };
    let clone_trait = incan_lang::lang::traits::rust_paths(incan_lang::lang::traits::TraitId::Clone)[0];
    Ok(Some(ExternalFunction {
        path: format!("{clone_trait}::clone"),
        type_arguments: vec![ty.clone()],
        parameters: vec![reference],
        return_type: ty.clone(),
        span: span.clone(),
    }))
}

/// Snapshot tuple elements without partially moving an owned tuple, cloning each owned element in place.
pub fn clone_tuple_operand(builder: &mut Builder, value: Place, span: &SourceSpan) -> Result<PlanOperand, String> {
    let ty = place_type(&builder.locals, &value);
    let mut operands = Vec::new();
    for field in tuple_fields(&value, &ty, span)? {
        let field_type = place_type(&builder.locals, &field);
        if field_type == PlanType::String {
            operands.push(read_place(clone_text(builder, field, span)?, true, span));
        } else if is_tuple_type(&field_type) {
            operands.push(clone_tuple_operand(builder, field, span)?);
        } else {
            // Scalars are copied; an owned list or enum carrier is cloned through its real Clone implementation.
            operands.push(carrier_payload_value(builder, field, span)?);
        }
    }
    // A tuple read through a shared or exclusive reference clones into the owned tuple it names.
    let owned_type = match ty {
        PlanType::TupleRef(elements) | PlanType::TupleMutRef(elements) => PlanType::Tuple(elements),
        other => other,
    };
    let result = temporary(builder, owned_type.clone(), span);
    let operation = RvalueKind::Tuple(operands);
    track_rvalue_moves(builder, &operation);
    builder.emit(plan_assign(result.clone(), operation, span));
    let owned = tuple_has_owners(&owned_type);
    if owned {
        builder.owned.push(result.local);
    }
    Ok(read_place(result, true, span))
}

/// Instantiate one native callee against a checked carrier or payload type and its shared reference.
pub fn borrowed_native_value(
    builder: &mut Builder,
    path: &str,
    source: Place,
    ty: PlanType,
    reference_type: PlanType,
    result_type: PlanType,
    span: &SourceSpan,
) -> Place {
    let declaration = ExternalFunction {
        path: path.to_owned(),
        type_arguments: vec![ty],
        parameters: vec![reference_type],
        return_type: result_type,
        span: span.clone(),
    };
    emit_borrowed_native_value(builder, source, declaration, span)
}

/// Borrow storage once and emit the selected native transformation of that exact reference.
pub(super) fn emit_borrowed_native_value(
    builder: &mut Builder,
    source: Place,
    declaration: ExternalFunction,
    span: &SourceSpan,
) -> Place {
    let reference = temporary(builder, declaration.parameters[0].clone(), span);
    builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(source), span));
    let output = temporary(builder, declaration.return_type.clone(), span);
    let callee = CalleeKind::Instantiated(declaration.path.clone(), declaration.type_arguments.clone());
    builder.externals.push(declaration);
    terminate_call(
        builder,
        callee,
        vec![read_place(reference, false, span)],
        output.clone(),
        span,
    );
    builder.owned.push(output.local);
    output
}

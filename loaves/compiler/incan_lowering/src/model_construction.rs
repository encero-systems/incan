//! Construct models, enum variants and tuples from checked aggregates, with their retained field order and ownership.

use incan_mir_plan_native::{
    CalleeKind, ExternalFunction, Operand, Place, PlanType, RvalueKind, SourceSpan, TerminatorKind, TupleElement,
    Unwind, assign as plan_assign, tuple_element_type,
};
use incan_semantics_core::body_ir::{
    AggregateKind, ArgumentBinding, ArgumentElement, BodyIrModule, Constant as SourceConstant, NominalDeclaration,
    Operand as SourceOperand, Rvalue,
};

use crate::builtin_calls::coerce_numeric_operand;
use crate::carrier_operands::{boundary_operand, boundary_plan_operand};
use crate::checked_values::{scalar_operand, scalar_place};
use crate::defaults::model_default_arguments;
use crate::element_places::is_element_place;
use crate::enums::variant_index;
use crate::explicit_arguments::reference_contract;
use crate::formatting::{display_operand, lower_format};
use crate::frame::{
    Builder, cleanup_exit, forget_owned, place_type, read_place, temporary, terminate_call, track_rvalue_moves,
    value_type,
};
use crate::helper_sites::HelperSite;
use crate::layout_types::{native_source_type, stored_field_type};
use crate::list_values::value_operand;
use crate::models::constructor_index;
use crate::plan_indices::plan_index;
use crate::ranges::range_aggregate;
use crate::result_carriers::frozen_operand;
use crate::statements::{authenticated_component_operand, borrowed_payload, carrier_payload};
use crate::text_plan::owned_literal;
use crate::tuples::carrier_element;

/// Materialize a tuple or a proven plain-model constructor with its retained field order and ownership.
pub fn checked_aggregate(
    module: &BodyIrModule,
    builder: &mut Builder,
    kind: &AggregateKind,
    elements: &[ArgumentElement],
    expected: &PlanType,
    span: &SourceSpan,
) -> Result<RvalueKind, String> {
    match kind {
        AggregateKind::EnumVariant(target) => {
            let (owner, variant) = variant_index(builder.enums(), target, expected)?;
            let fields = builder.enums()[owner].variants[variant].fields.clone();
            if elements.len() != fields.len() {
                return Err("invalid Body IR enum constructor payload count".into());
            }
            let mut operands = Vec::with_capacity(elements.len());
            for (slot, (element, field_type)) in elements.iter().zip(&fields).enumerate() {
                let Some(value) = element.as_one() else {
                    return Err("unsupported Body IR spread enum payload".into());
                };
                let ty = native_source_type(
                    builder.constructors(),
                    builder.nominals(),
                    builder.enums(),
                    &builder.unions,
                    field_type,
                    &builder.intrinsics,
                    "",
                )?;
                if ty == PlanType::String {
                    let text = display_operand(builder, value, span)?;
                    operands.push(read_place(text, true, span));
                } else if ty == PlanType::FrozenStr {
                    operands.push(frozen_operand(builder, value, span)?);
                } else {
                    operands.push(builder.at_helper_site(HelperSite::Input(slot), |builder| {
                        boundary_operand(builder, value, &ty, span)
                    })?);
                }
            }
            Ok(RvalueKind::Enum(plan_index(owner), plan_index(variant), operands))
        }
        AggregateKind::Tuple => tuple_value(builder, elements, expected, span),
        AggregateKind::Constructor(target) => {
            if let PlanType::Applied(path, arguments) = expected {
                return open_aggregate(builder, target, elements, path, arguments, span);
            }
            let index = constructor_index(builder.nominals(), target, elements.len(), expected)?;
            match &target.binding {
                ArgumentBinding::Resolved { defaulted_slots, .. } => {
                    if defaulted_slots.is_empty() {
                        let operands = model_field_operands(builder, index, elements, span)?;
                        return Ok(RvalueKind::Model(plan_index(index), operands));
                    }
                }
                _ => return Err("unsupported Body IR unresolved model constructor".into()),
            }
            let operands = model_default_arguments(module, builder, index, &target.binding, elements, span)?;
            Ok(RvalueKind::Model(plan_index(index), operands))
        }
        AggregateKind::Range => range_value(builder, elements, expected, span),
        _ => Err("unsupported Body IR Aggregate outside plain models".into()),
    }
}

/// Construct the defining struct with every ordered field authenticated by the checked template and call binding.
fn open_aggregate(
    builder: &mut Builder,
    target: &incan_semantics_core::body_ir::ConstructorTarget,
    elements: &[ArgumentElement],
    path: &str,
    arguments: &[PlanType],
    span: &SourceSpan,
) -> Result<RvalueKind, String> {
    let constructors = std::sync::Arc::clone(&builder.program.constructors);
    let declaration = crate::models::open_layout_declaration(&constructors, path)?;
    if target.canonical.as_ref() != Some(&declaration.canonical)
        || target
            .direct_declaration_id
            .as_ref()
            .is_some_and(|id| id != &declaration.direct_declaration_id)
        || target
            .canonical_field_layout
            .as_ref()
            .is_some_and(|fields| fields != &declaration.fields)
    {
        return Err("invalid Body IR open constructor identity or layout".into());
    }
    let slots = target
        .binding
        .slot_arguments()
        .ok_or("open constructor has no checked field binding")?;
    if elements.len() != declaration.fields.len() || slots.len() != elements.len() {
        return Err("open constructor requires its complete checked fields".into());
    }
    let mut operands = Vec::with_capacity(elements.len());
    for (slot, (element, bound)) in elements.iter().zip(slots).enumerate() {
        if slot != bound.slot {
            return Err("open constructor fields are not in checked declaration order".into());
        }
        let value = element
            .as_one()
            .ok_or("open constructor does not admit a spread field")?;
        let ty = crate::models::open_field_type(builder.tables(), declaration, arguments, slot)?;
        operands.push(materialize_field(builder, value, declaration, slot, &ty, span)?);
    }
    Ok(RvalueKind::OpenModel(path.to_owned(), operands))
}

/// Construct a const model's fields through the same typed boundary as any explicit model construction.
pub(crate) fn retained_model_constant(
    builder: &mut Builder,
    index: usize,
    layout: PlanType,
    fields: &[SourceConstant],
    span: &SourceSpan,
) -> Result<Operand, String> {
    if builder
        .nominals()
        .get(index)
        .is_none_or(|declaration| declaration.fields.len() != fields.len())
    {
        return Err("invalid Body IR retained model constant field count".into());
    }
    let mut operands = Vec::with_capacity(fields.len());
    for (slot, constant) in fields.iter().enumerate() {
        operands.push(model_field_operand(
            builder,
            index,
            slot,
            &SourceOperand::Constant(constant.clone()),
            span,
        )?);
    }
    let output = temporary(builder, layout, span);
    let value = RvalueKind::Model(plan_index(index), operands);
    track_rvalue_moves(builder, &value);
    builder.emit(plan_assign(output.clone(), value, span));
    builder.owned.push(output.local);
    Ok(read_place(output, true, span))
}

/// Materialize a tuple's elements at the destination's checked element carriers.
fn tuple_value(
    builder: &mut Builder,
    elements: &[ArgumentElement],
    expected: &PlanType,
    span: &SourceSpan,
) -> Result<RvalueKind, String> {
    let element_types: Vec<TupleElement> = match expected {
        PlanType::Tuple(types) => types.clone(),
        _ => Vec::new(),
    };
    let mut operands = Vec::with_capacity(elements.len());
    for (slot, element) in elements.iter().enumerate() {
        let Some(value) = element.as_one() else {
            return Err("unsupported Body IR spread tuple element".into());
        };
        let declared = element_types.get(slot);
        if let Some(field @ (TupleElement::Closure(_) | TupleElement::ExclusiveClosure(_))) = declared {
            operands.push(builder.at_helper_site(HelperSite::Input(slot), |builder| {
                carrier_payload(builder, value, &tuple_element_type(field), span)
            })?);
            continue;
        }
        // A tuple carrying a view holds the view's loan in its reference element.
        if let Some(field) = declared
            && builder.carries_view
            && borrowed_payload(value)
            && reference_contract(&tuple_element_type(field)).is_ok()
        {
            operands.push(carrier_payload(builder, value, &tuple_element_type(field), span)?);
            continue;
        }
        // A list or carrier element takes the destination element's exact carrier, `None` included.
        if let Some(field) = declared
            && (carrier_element(field)
                || matches!(
                    field,
                    TupleElement::FunctionPointer(_) | TupleElement::Parameter(..) | TupleElement::Applied(..)
                ))
        {
            operands.push(builder.at_helper_site(HelperSite::Input(slot), |builder| {
                boundary_operand(builder, value, &tuple_element_type(field), span)
            })?);
            continue;
        }
        if let Some(TupleElement::FrozenStr) = declared {
            operands.push(frozen_operand(builder, value, span)?);
            continue;
        }
        let owns_text = declared.is_some_and(|field| tuple_element_type(field) == PlanType::String);
        match value {
            SourceOperand::Constant(SourceConstant::Str(text)) => {
                operands.push(read_place(owned_literal(builder, text, span)?, true, span));
            }
            SourceOperand::Constant(_) => {
                let operand = scalar_operand(builder, value, span)?;
                operands.push(owned_text(builder, operand, owns_text, span)?);
            }
            SourceOperand::Place(read) => {
                // A list or dictionary element is already a materialized copy the tuple can own.
                if is_element_place(builder, &read.place)? {
                    operands.push(value_operand(builder, value, span)?);
                    continue;
                }
                let target = scalar_place(builder, &read.place, span)?;
                if place_type(&builder.locals, &target) == PlanType::String {
                    operands.push(read_place(display_operand(builder, value, span)?, true, span));
                } else {
                    let operand = scalar_operand(builder, value, span)?;
                    operands.push(owned_text(builder, operand, owns_text, span)?);
                }
            }
        }
    }
    Ok(RvalueKind::Tuple(operands))
}

/// Turn text the tuple does not own into owned text for a tuple element the checker typed `str`: a `str` constant
/// reads as frozen text and a Rust text constant as borrowed text, and the tuple owns its text as a list element does,
/// through the same value boundary. Any other operand is returned unchanged.
fn owned_text(builder: &mut Builder, operand: Operand, owns_text: bool, span: &SourceSpan) -> Result<Operand, String> {
    let borrowed = matches!(
        value_type(builder, &operand)?,
        PlanType::FrozenStr | PlanType::StrRef | PlanType::StringRef
    );
    if owns_text && borrowed {
        return boundary_plan_operand(builder, operand, &PlanType::String, span);
    }
    Ok(operand)
}

/// Materialize canonical fields with their checked concrete types, preserving string and model ownership facts.
fn model_field_operands(
    builder: &mut Builder,
    index: usize,
    elements: &[ArgumentElement],
    span: &SourceSpan,
) -> Result<Vec<Operand>, String> {
    let mut operands = Vec::with_capacity(elements.len());
    for (slot, element) in elements.iter().enumerate() {
        match element.as_one() {
            Some(value) => operands.push(builder.at_helper_site(HelperSite::Input(slot), |builder| {
                model_field_operand(builder, index, slot, value, span)
            })?),
            None => return Err("unsupported Body IR spread model field".into()),
        }
    }
    Ok(operands)
}

/// Materialize one checked source operand into its exact canonical model field slot.
pub fn model_field_operand(
    builder: &mut Builder,
    index: usize,
    slot: usize,
    value: &SourceOperand,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let program = builder.program.clone();
    let declaration = &program.nominals[index];
    let field_type = stored_field_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &builder.unions,
        declaration,
        slot,
        &builder.intrinsics,
    )?;
    materialize_field(builder, value, declaration, slot, &field_type, span)
}

/// Apply the same checked ownership and coercion contract to fields in closed and open constructors.
fn materialize_field(
    builder: &mut Builder,
    value: &SourceOperand,
    declaration: &NominalDeclaration,
    slot: usize,
    field_type: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    // A generic carrier selected as this body's returned view stores the authenticated source loan in its
    // reference-shaped field, just as a tuple or builtin result carrier stores its selected payload.
    if builder.carries_view && reference_contract(field_type).is_ok() {
        return authenticated_component_operand(builder, value, field_type, span);
    }
    if *field_type == PlanType::String {
        let text = display_operand(builder, value, span)?;
        return Ok(read_place(text, true, span));
    }
    if let Some(inner) = boxed_field_referent(field_type) {
        let operand = boundary_operand(builder, value, inner, span)?;
        let stored = coerce_numeric_operand(builder, operand, inner, span)?;
        return Ok(boxed_operand(builder, stored, inner.clone(), span));
    }
    let operand = model_field_boundary(builder, value, declaration, slot, field_type, span)?;
    // Generic inference has already selected this field's carrier; retain its widening just as a call slot does.
    coerce_numeric_operand(builder, operand, field_type, span)
}

/// Add the closed field identity to a failed value-boundary diagnostic without changing materialization.
fn model_field_boundary(
    builder: &mut Builder,
    value: &SourceOperand,
    declaration: &NominalDeclaration,
    slot: usize,
    field_type: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    boundary_operand(builder, value, field_type, span).map_err(|reason| {
        format!(
            "{reason}; constructing {}.{} as {field_type:?}",
            declaration.name, declaration.fields[slot]
        )
    })
}

/// Lend the one checked field value stored inside the recursive field's native box.
pub(crate) fn boxed_field_referent(field: &PlanType) -> Option<&PlanType> {
    match field {
        PlanType::Boxed(fields) if fields.len() == 1 => fields.first(),
        _ => None,
    }
}

/// Close the exact native allocation shared by a recursive field and a stored callable adopter.
pub(crate) fn box_value_declaration(referent: PlanType, span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        path: "std::boxed::Box::new".into(),
        type_arguments: vec![referent.clone()],
        parameters: vec![referent.clone()],
        return_type: PlanType::Boxed(vec![referent]),
        span: span.clone(),
    }
}

/// Move a checked field value onto the heap for a boxed class field, as `Box::new` does.
fn boxed_operand(builder: &mut Builder, value: Operand, referent: PlanType, span: &SourceSpan) -> Operand {
    let declaration = box_value_declaration(referent, span);
    let destination = temporary(builder, declaration.return_type.clone(), span);
    let callee = CalleeKind::Instantiated(declaration.path.clone(), declaration.type_arguments.clone());
    builder.externals.push(declaration);
    terminate_call(builder, callee, vec![value], destination.clone(), span);
    builder.owned.push(destination.local);
    read_place(destination, true, span)
}

/// Replace a projected string after evaluating its new value, retaining the containing owner or borrowed slot.
pub fn lower_string_field_assignment(
    builder: &mut Builder,
    destination: Place,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    let replacement = match value {
        Rvalue::Use(operand) => {
            // Reserve the reference slot before display selects its own storage.
            let _slot = temporary(builder, PlanType::String, span);
            display_operand(builder, operand, span)?
        }
        Rvalue::Format(parts) => {
            let format = crate::formatting::PreparedFormat::at_statement(builder, parts)?;
            let slot = temporary(builder, PlanType::String, span);
            lower_format(builder, slot.clone(), format, span)?;
            slot
        }
        _ => return Err("unsupported Body IR string field Rvalue outside formatting".into()),
    };
    let continuation = builder.new_block(span);
    let cleanup = cleanup_exit(builder, span);
    builder.finish(
        TerminatorKind::Drop(destination.clone(), continuation, Unwind::Cleanup(cleanup)),
        span,
    );
    builder.select(continuation);
    forget_owned(builder, replacement.local);
    builder.emit(plan_assign(
        destination,
        RvalueKind::Use(read_place(replacement, true, span)),
        span,
    ));
    Ok(())
}

/// Copy a source range's checked scalar fields, in Body IR's declared order, into its native layout.
fn range_value(
    builder: &mut Builder,
    elements: &[ArgumentElement],
    expected: &PlanType,
    span: &SourceSpan,
) -> Result<RvalueKind, String> {
    let mut fields = Vec::with_capacity(elements.len());
    let mut types = Vec::with_capacity(elements.len());
    for element in elements {
        let Some(value) = element.as_one() else {
            return Err("unsupported Body IR spread range field".into());
        };
        let field = scalar_operand(builder, value, span)?;
        types.push(value_type(builder, &field)?);
        fields.push(field);
    }
    range_aggregate(expected, fields, &types)
}

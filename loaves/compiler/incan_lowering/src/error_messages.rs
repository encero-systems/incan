//! Read the message of the original case held by a checked closed error family.

use incan_lang::lang::stdlib::diagnostics;
use incan_mir_plan_native::{
    Carrier, Constant, EnumDeclaration, Operand, OperandKind, Place, PlanType, RvalueKind, SourceSpan, TerminatorKind,
    assign as plan_assign, carrier_position,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, ERROR_CASE_STORAGE_PREFIX, NominalDeclaration, Place as SourcePlace,
};

use crate::frame::{
    Builder, dereferenced_place, external_call, forget_owned, literal, place_type, read_place, temporary,
    variant_payload_place,
};
use crate::list_methods::{call_destination, shared_receiver_place};
use crate::options::{borrowed_native_value, carrier_layout, replace_owned_destination, variant_condition};
use crate::plan_indices::plan_index;
use crate::unions::retained_union;

/// Borrow the original active case and render its defining message. Every alternative preserves the union owner.
pub(crate) fn lower_closed_error_message(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 1 {
        return Err("invalid Body IR Error.message arguments".into());
    }
    let receiver = shared_receiver_place(builder, arguments, 0, span)?;
    let output = render_closed_error_message(builder, receiver, span)?;
    let result = call_destination(builder, destination, PlanType::String, span)?;
    replace_owned_destination(builder, result, RvalueKind::Use(read_place(output, true, span)), span);
    Ok(())
}

/// Lend the diagnostic graph of an authored case (or the active case of a checked closed carrier).
pub(crate) fn lower_error_reader(
    builder: &mut Builder,
    path: &str,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 1 {
        return Err("invalid Body IR diagnostic reader arity".into());
    }
    let mut receiver = shared_receiver_place(builder, arguments, 0, span)?;
    let mut ty = place_type(&builder.locals, &receiver);
    let referent = match &ty {
        PlanType::EnumRef(owner, name) | PlanType::EnumMutRef(owner, name) => {
            Some(PlanType::Enum(*owner, name.clone()))
        }
        PlanType::ModelRef(owner, name) | PlanType::ModelMutRef(owner, name) => {
            Some(PlanType::Model(*owner, name.clone()))
        }
        _ => None,
    };
    if let Some(referent) = referent {
        receiver = dereferenced_place(&receiver, referent.clone(), span)?;
        ty = referent;
    }
    if !is_reportable_type(builder, &ty) {
        return Err("invalid Body IR diagnostic reader receiver".into());
    }
    let output = destination
        .as_ref()
        .ok_or("diagnostic reader needs its checked result carrier")?;
    let result = crate::list_iteration::list_root_place(builder, output, span)?;
    let result_type = place_type(&builder.locals, &result);
    let reference_type = crate::layout_types::shared_receiver_type(ty.clone())?;
    let value = borrowed_native_value(builder, path, receiver, ty, reference_type, result_type, span);
    forget_owned(builder, value.local);
    replace_owned_destination(builder, result, RvalueKind::Use(read_place(value, true, span)), span);
    Ok(())
}

/// Format an ordinary tuple or list through the same borrowed graph as a single error.
pub(crate) fn lower_format_error(
    builder: &mut Builder,
    parameters: Vec<PlanType>,
    arguments: Vec<Operand>,
    type_arguments: Vec<PlanType>,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let ([parameter], [argument]) = (parameters.as_slice(), arguments.as_slice()) else {
        return Err("invalid Body IR diagnostic formatter signature".into());
    };
    match parameter {
        PlanType::TupleRef(_) => {
            let (OperandKind::Copy(tuple) | OperandKind::Move(tuple)) = &argument.kind else {
                return Err("diagnostic tuple has no checked place".into());
            };
            let fields = crate::tuples::tuple_fields(tuple, parameter, span)?;
            let report = temporary(builder, PlanType::String, span);
            external_call(
                builder,
                diagnostics::FORMAT_GROUP_HEADER,
                vec![PlanType::USize],
                PlanType::String,
                vec![literal(
                    Constant::Numeric(fields.len().to_string(), PlanType::USize),
                    span,
                )],
                report.clone(),
                span,
            );
            for field in fields {
                append_formatted_error(builder, &report, field, span)?;
            }
            forget_owned(builder, report.local);
            replace_owned_destination(builder, output, RvalueKind::Use(read_place(report, true, span)), span);
            Ok(())
        }
        PlanType::ListRef(leaf, depth) => {
            let error = crate::lists::list_element(leaf, *depth);
            if !is_reportable_type(builder, &error) {
                return Err("diagnostic list elements must provide the common Error contract".into());
            }
            crate::calls::instantiated_external_call(
                builder,
                diagnostics::FORMAT_ERROR_LIST,
                vec![error],
                parameters,
                PlanType::String,
                arguments,
                output,
                span,
            )
        }
        _ => crate::calls::instantiated_external_call(
            builder,
            diagnostics::FORMAT_ERROR,
            type_arguments,
            parameters,
            PlanType::String,
            arguments,
            output,
            span,
        ),
    }
}

/// Append the typed member's graph from its original place with a shared payload loan.
fn append_formatted_error(
    builder: &mut Builder,
    report: &Place,
    field: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let error = place_type(&builder.locals, &field);
    if !is_reportable_type(builder, &error) {
        return Err("each diagnostic tuple member must provide the common Error contract".into());
    }
    let loan = crate::layout_types::shared_receiver_type(error.clone())?;
    let input = temporary(builder, loan.clone(), span);
    builder.emit(plan_assign(input.clone(), RvalueKind::Borrow(field), span));
    let buffer = temporary(builder, PlanType::StringMutRef, span);
    builder.emit(plan_assign(buffer.clone(), RvalueKind::MutBorrow(report.clone()), span));
    let ignored = temporary(builder, PlanType::Unit, span);
    crate::calls::instantiated_external_call(
        builder,
        diagnostics::FORMAT_GROUP_MEMBER,
        vec![error],
        vec![PlanType::StringMutRef, loan],
        PlanType::Unit,
        vec![read_place(buffer, true, span), read_place(input, false, span)],
        ignored,
        span,
    )
}

/// Admit only types with a runtime diagnostic implementation and an exact retained layout.
fn is_reportable_type(builder: &Builder, ty: &PlanType) -> bool {
    match ty {
        PlanType::Enum(owner, _) => is_error_union_layout(builder, *owner),
        PlanType::Model(_, _) => is_diagnostic_case(builder.nominals(), ty),
        PlanType::ValidationError => true,
        _ => false,
    }
}

/// Identify a native union that only contains checked original error case storage.
pub(crate) fn is_error_union_layout(builder: &Builder, owner: i64) -> bool {
    is_diagnostic_union(builder.nominals(), &builder.intrinsics, owner)
}

/// Admit a closed carrier only when each borrowed active payload has a defining diagnostic implementation.
pub(crate) fn is_diagnostic_union(nominals: &[NominalDeclaration], intrinsics: &[EnumDeclaration], owner: i64) -> bool {
    usize::try_from(carrier_position(owner))
        .ok()
        .and_then(|position| intrinsics.get(position))
        .is_some_and(|layout| {
            layout.carrier == Carrier::Declared
                && layout.view_lifetime_count == 0
                && layout.semantic_key.is_some()
                && !layout.variants.is_empty()
                && layout
                    .variants
                    .iter()
                    .all(|variant| matches!(variant.fields.as_slice(), [ty] if is_diagnostic_case(nominals, ty)))
        })
}

/// A checked case is either declared in this module or furnished by its authenticated library layout.
pub(crate) fn is_diagnostic_case(nominals: &[NominalDeclaration], ty: &PlanType) -> bool {
    let PlanType::Model(owner, _) = ty else { return false };
    usize::try_from(*owner)
        .ok()
        .and_then(|owner| nominals.get(owner))
        .is_some_and(is_diagnostic_declaration)
}

/// Recognize a native diagnostic implementation from its checked declaration or authenticated Loaf layout.
pub(crate) fn is_diagnostic_declaration(model: &NominalDeclaration) -> bool {
    model.error_diagnostic.is_some()
        || !crate::decls::library_item(model).is_empty()
            && model.canonical.declaration_name.starts_with(ERROR_CASE_STORAGE_PREFIX)
}

/// Borrow the original active payload as the defining case's diagnostic implementation reads it.
pub(crate) fn render_closed_error_message(
    builder: &mut Builder,
    mut receiver: Place,
    span: &SourceSpan,
) -> Result<Place, String> {
    let mut ty = place_type(&builder.locals, &receiver);
    if let PlanType::EnumRef(owner, name) | PlanType::EnumMutRef(owner, name) = ty {
        ty = PlanType::Enum(owner, name);
        receiver = dereferenced_place(&receiver, ty.clone(), span)?;
    }
    let (owner, layout) = carrier_layout(builder, &ty)?;
    let checked = retained_union(&builder.unions, owner, &builder.intrinsics)?;
    if !is_error_union_layout(builder, owner) || checked.union_members().map(<[_]>::len) != Some(layout.variants.len())
    {
        return Err("invalid Body IR Error.message union layout".into());
    }

    let output = temporary(builder, PlanType::String, span);
    let joined = builder.new_block(span);
    let owners = builder.owned.clone();
    for (index, variant) in layout.variants.into_iter().enumerate() {
        let [payload] = variant.fields.as_slice() else {
            return Err("invalid Body IR Error.message case arity".into());
        };
        let PlanType::Model(case, name) = payload else {
            return Err("invalid Body IR Error.message case carrier".into());
        };
        let slot = plan_index(index);
        let matched = builder.new_block(span);
        let next = builder.new_block(span);
        let condition = variant_condition(builder, &receiver, slot, span);
        builder.finish(TerminatorKind::SwitchBool(condition, next, matched), span);
        builder.select(matched);
        let case_place = variant_payload_place(&receiver, slot, 0, payload.clone(), span)?;
        let message = borrowed_native_value(
            builder,
            "incan_native_runtime::diagnostic_case_message",
            case_place,
            payload.clone(),
            PlanType::ModelRef(*case, name.clone()),
            PlanType::String,
            span,
        );
        forget_owned(builder, message.local);
        builder.emit(plan_assign(
            output.clone(),
            RvalueKind::Use(read_place(message, true, span)),
            span,
        ));
        builder.finish(TerminatorKind::Goto(joined), span);
        builder.select(next);
    }
    builder.finish(TerminatorKind::Unreachable, span);
    builder.select(joined);
    builder.owned = owners;
    builder.owned.push(output.local);
    Ok(output)
}

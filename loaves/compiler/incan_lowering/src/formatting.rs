//! Lower formatted strings and the display and debug operands they format.

use crate::decls::has_derive;
use incan_lang::lang::derives::DeriveId;
use incan_mir_plan_native::operation_recipe::{
    FormatOperation, OperandAccess, OperandSource, OperationEffect, OperationResult, OperationRoute,
};
use incan_mir_plan_native::{
    CalleeKind, Carrier, Constant, Operand, OperandKind, Place, PlanType, Projection, RvalueKind, SourceSpan,
    assign as plan_assign, carrier_position, is_carrier_index,
};
use incan_semantics_core::body_ir::{
    Constant as SourceConstant, FormatPart, FormatStyle, Operand as SourceOperand, OwnershipFact, Place as SourcePlace,
    PlaceElem, Rvalue,
};
use internal_models_native::namespace_operation_sites::OperationInput;

use crate::checked_values::{clone_nominal_operand, scalar_place};
use crate::collections::{is_collection, is_owned_collection};
use crate::display_projections::{SharedDisplayPath, structured_display_type};
use crate::element_places::{element_place_type, is_element_place};
use crate::enum_display::{borrowed_enum_debug, display_enum_place, native_enum_owner, native_enum_text};
use crate::explicit_arguments::reference_contract;
use crate::frame::{
    Builder, dereferenced_place, drop_owned, forget_owned, place_type, read_place, temporary, terminate_call,
    text_literal, value_type,
};
use crate::frame_runtime::ScalarFormatter;
use crate::list_methods::materialized_receiver;
use crate::list_values::{element_read, value_operand};
use crate::lists::{is_list, is_owned_list};
use crate::model_construction::lower_string_field_assignment;
use crate::model_values::{debug_model_operand, display_model_place};
use crate::numerics::{has_sized_numeric, numeric_carrier};
use crate::option_tests::is_union_carrier;
use crate::options::{clone_tuple_operand, format_carrier};
use crate::plan_indices::{plan_index, table_position};
use crate::slice_inputs::slice_element;
use crate::static_observations::{StaticObservation, borrow_observed_place};
use crate::text_plan::{
    clone_text, clone_text_reference, format_parts, owned_borrowed_text, owned_literal, owned_slice_text,
};
use crate::tuples::{display_tuple, flat_tuple_display, tuple_debug_formatted};
use crate::validation_errors::{display_validation_error, validation_error_reference};
use crate::value_enum_methods::{select_value_enum_raw, value_enum_raw_type};

/// A checked interpolation admitted at the current statement before allocating text storage.
pub(crate) struct PreparedFormat<'a>(&'a [FormatPart]);

impl<'a> PreparedFormat<'a> {
    /// Check the inline text rows before any part can materialize a value.
    pub(crate) fn at_statement(builder: &Builder, retained: &'a [FormatPart]) -> Result<Self, String> {
        if builder.operation_cursor.is_some() {
            for (position, part) in retained.iter().enumerate() {
                if matches!(part, FormatPart::Literal(_)) {
                    let claim = builder.require_operation(OperationInput::FormatPart(position))?;
                    if !matches!(claim.recipe().route, OperationRoute::Format(FormatOperation::Text)) {
                        return Err("interpolation text has an incompatible native recipe".into());
                    }
                }
            }
        }
        Ok(Self(retained))
    }
}

/// Lower an admitted interpolation, keeping the checked display order and literal boundaries.
pub(crate) fn lower_format(
    builder: &mut Builder,
    destination: Place,
    PreparedFormat(retained): PreparedFormat<'_>,
    span: &SourceSpan,
) -> Result<(), String> {
    let mut parts = vec![String::new()];
    let mut values: Vec<Place> = Vec::new();
    for (position, part) in retained.iter().enumerate() {
        builder.at_helper_site(crate::helper_sites::HelperSite::FormatPart(position), |builder| {
            append_format_part(builder, part, position, &mut parts, &mut values, span)
        })?;
    }
    format_parts(builder, destination, &parts, &values, span);
    Ok(())
}

/// Add one f-string part: literal text extends the current text run, a value starts a new one.
///
/// `parts` always has one more entry than `values`: the text before, between and after the values.
fn append_format_part(
    builder: &mut Builder,
    part: &FormatPart,
    position: usize,
    parts: &mut Vec<String>,
    values: &mut Vec<Place>,
    span: &SourceSpan,
) -> Result<(), String> {
    match part {
        FormatPart::Literal(text) => {
            if let Some(last) = parts.last_mut() {
                last.push_str(text);
            }
        }
        FormatPart::Expr { operand, style } => {
            let value = match style {
                FormatStyle::Display => display_at_input(builder, operand, OperationInput::FormatPart(position), span)?,
                style => match direct_trait_format(builder, operand, *style, position, span)? {
                    Some(text) => text,
                    None if *style == FormatStyle::Debug => debug_operand(builder, operand, span)?,
                    None => display_value_operand(builder, operand, span, true)?,
                },
            };
            values.push(value);
            parts.push(String::new());
        }
    }
    Ok(())
}

/// Display one checked input through its issued runtime route when it has a positioned formatter.
pub(crate) fn display_at_input(
    builder: &mut Builder,
    value: &SourceOperand,
    input: OperationInput,
    span: &SourceSpan,
) -> Result<Place, String> {
    display_at_input_with(builder, value, input, span, |_| {})
}

/// Admit the formatter before an assertion reserves storage or materializes its failure message.
pub(crate) fn display_at_input_with(
    builder: &mut Builder,
    value: &SourceOperand,
    input: OperationInput,
    span: &SourceSpan,
    before: impl FnOnce(&mut Builder),
) -> Result<Place, String> {
    if let Some(cursor) = &builder.operation_cursor {
        if let Some(claim) = cursor.claim(input) {
            if let OperationRoute::Format(FormatOperation::Native(effect)) = claim.recipe().route {
                let Some(OperationEffect::Target { callee, .. }) = claim.effects().get(effect) else {
                    return Err("checked display has no selected formatter effect".into());
                };
                if matches!(callee.kind, CalleeKind::External(_)) {
                    return emit_runtime_display(builder, value, claim.recipe(), callee, span, before);
                }
            }
            if direct_runtime_display(builder, value) {
                return Err("checked display has an incompatible native route".into());
            }
        } else if direct_runtime_display(builder, value) {
            builder.require_operation(input)?;
        }
    }
    before(builder);
    display_operand(builder, value, span)
}

/// Materialize the admitted literal, loan or scalar, then invoke its existing runtime signature.
fn emit_runtime_display(
    builder: &mut Builder,
    value: &SourceOperand,
    recipe: &incan_mir_plan_native::operation_recipe::OperationRecipe,
    callee: &incan_mir_plan_native::Callee,
    span: &SourceSpan,
    before: impl FnOnce(&mut Builder),
) -> Result<Place, String> {
    let (CalleeKind::External(path), [instruction], OperationResult::Temporary(PlanType::String)) =
        (&callee.kind, recipe.operands.as_slice(), &recipe.result)
    else {
        return Err("checked display has an incompatible native signature".into());
    };
    let carrier = instruction
        .ty
        .as_ref()
        .filter(|_| instruction.source == OperandSource::Written(0))
        .ok_or("checked display has no written input carrier")?;
    let extra = match (&instruction.access, carrier) {
        (OperandAccess::Copy, PlanType::StrRef) => Some(PlanType::StrRef),
        (OperandAccess::Shared, PlanType::StringRef) | (OperandAccess::Materialize, _) => None,
        _ => return Err("checked display changed its native operand access".into()),
    };
    before(builder);
    let operand = match instruction.access {
        OperandAccess::Copy => {
            let SourceOperand::Constant(constant) = value else {
                return Err("checked display lost its text literal".into());
            };
            text_literal(
                literal_text(constant).ok_or("checked display has a non-text literal")?,
                span,
            )
        }
        OperandAccess::Shared => crate::operand_borrows::borrow_text_operand(builder, value, span)?,
        _ => match value {
            SourceOperand::Place(read) if matches!(read.fact, OwnershipFact::Clone | OwnershipFact::Borrow) => {
                read_place(scalar_place(builder, &read.place, span)?, false, span)
            }
            _ => value_operand(builder, value, span)?,
        },
    };
    if value_type(builder, &operand)? != *carrier {
        return Err("checked display disagrees with its admitted input carrier".into());
    }
    let mut operands = vec![operand];
    let mut parameters = vec![carrier.clone()];
    if let Some(suffix) = extra {
        operands.push(text_literal("", span));
        parameters.push(suffix);
    }
    let output = temporary(builder, PlanType::String, span);
    crate::frame::emit_declared_external(
        builder,
        incan_mir_plan_native::ExternalFunction {
            path: path.clone(),
            type_arguments: Vec::new(),
            parameters,
            return_type: PlanType::String,
            span: callee.span.clone(),
        },
        operands,
        output.clone(),
        span,
    );
    Ok(output)
}

/// Identify a direct display input solely to diagnose a missing or incompatible issued row.
fn direct_runtime_display(builder: &Builder, source: &SourceOperand) -> bool {
    match source {
        SourceOperand::Constant(
            SourceConstant::Int(..)
            | SourceConstant::Float(..)
            | SourceConstant::Bool(..)
            | SourceConstant::Str(..)
            | SourceConstant::FrozenStr(..)
            | SourceConstant::TypedNumeric(..),
        ) => true,
        SourceOperand::Constant(SourceConstant::RustItem(_, incan_semantics_core::IncanType::Primitive(ty))) => {
            crate::types::primitive_type(ty).is_ok_and(|carrier| ScalarFormatter::for_type(&carrier).is_some())
        }
        SourceOperand::Place(read) if read.place.projection.is_empty() => read
            .place
            .local_id()
            .and_then(|local| builder.locals.get(table_position(builder.plan_local(local))))
            .is_some_and(|local| {
                numeric_carrier(&local.ty)
                    || matches!(
                        local.ty,
                        PlanType::Decimal | PlanType::Bool | PlanType::FrozenStr | PlanType::StringRef
                    )
                    || local.ty == PlanType::String
                        && matches!(
                            read.fact,
                            OwnershipFact::Copy | OwnershipFact::Clone | OwnershipFact::Borrow
                        )
            }),
        _ => false,
    }
}

/// Borrow structural nominal places through their retained Debug implementation before materializing other values.
fn debug_operand(builder: &mut Builder, value: &SourceOperand, span: &SourceSpan) -> Result<Place, String> {
    if let Some(text) = format_static_place(builder, value, FormatStyle::Debug, span)? {
        return Ok(text);
    }
    if let Some(text) = native_enum_text(builder, value, true, span)? {
        return Ok(text);
    }
    if let SourceOperand::Place(read) = value {
        if is_element_place(builder, &read.place)? {
            let ty = element_place_type(builder, &read.place)?;
            // An indexed model, including an opaque native one, materializes once for its retained Debug call.
            if let PlanType::Model(..) = ty {
                return debug_model_operand(builder, value, span);
            }
            if structural_debug_type(&ty)
                && let Some(place) = SharedDisplayPath::local(builder, &read.place, span)?
            {
                return format_borrowed_storage(builder, place, &ty, true, span);
            }
        } else if read.place.global().is_none() {
            let place = scalar_place(builder, &read.place, span)?;
            let ty = place_type(&builder.locals, &place);
            match ty {
                PlanType::Model(..) => return debug_model_operand(builder, value, span),
                PlanType::Enum(owner, _) => return debug_enum_operand(builder, place, owner, span),
                PlanType::ValidationError | PlanType::ValidationErrorRef => {
                    let reference = validation_error_reference(builder, place, span)?;
                    return debug_plan_operand(builder, reference, span);
                }
                PlanType::StringRef | PlanType::StrRef => {
                    return debug_plan_operand(builder, read_place(place, false, span), span);
                }
                _ if structural_debug_type(&ty) || open_parameter(&ty) => {
                    return format_borrowed_storage(builder, place, &ty, true, span);
                }
                _ => {}
            }
        }
    }
    let operand = value_operand(builder, value, span)?;
    let ty = value_type(builder, &operand)?;
    if let PlanType::Enum(owner, _) = &ty {
        let declared_debug = builder
            .enums()
            .get(table_position(*owner))
            .is_some_and(|declaration| has_derive(&declaration.derives, DeriveId::Debug));
        if native_enum_owner(builder, *owner) || declared_debug {
            return debug_plan_operand(builder, operand, span);
        }
    }
    if has_sized_numeric(&ty)
        || matches!(
            ty,
            PlanType::Int
                | PlanType::Float
                | PlanType::Bool
                | PlanType::Unit
                | PlanType::String
                | PlanType::StringRef
                | PlanType::StrRef
        )
        || structural_debug_type(&ty)
    {
        return debug_plan_operand(builder, operand, span);
    }
    Err("unsupported Body IR nonmodel FormatStyle.Debug".into())
}

/// Keep an open parameter in its original storage while native formatting borrows it.
fn open_parameter(ty: &PlanType) -> bool {
    matches!(ty, PlanType::Parameter(..))
        || matches!(ty, PlanType::ScalarRef(types) | PlanType::ScalarMutRef(types)
            if matches!(types.as_slice(), [PlanType::Parameter(..)]))
}

/// Containers format through their exact native structural Debug implementations.
pub(crate) fn structural_debug_type(ty: &PlanType) -> bool {
    matches!(
        ty,
        PlanType::List(..)
            | PlanType::ListRef(..)
            | PlanType::ListMutRef(..)
            | PlanType::Set(_)
            | PlanType::SetRef(_)
            | PlanType::SetMutRef(_)
            | PlanType::Dict(..)
            | PlanType::DictRef(..)
            | PlanType::DictMutRef(..)
            | PlanType::Tuple(_)
            | PlanType::TupleRef(_)
            | PlanType::TupleMutRef(_)
            | PlanType::FrozenCollection(..)
            | PlanType::FrozenCollectionRef(..)
            | PlanType::SliceRef(_)
            | PlanType::SliceMutRef(_)
    )
}

/// Close the direct routes that need no indexed or guarded observation.
pub(crate) fn direct_trait_format_access(ty: &PlanType, style: FormatStyle, whole: bool) -> Option<OperandAccess> {
    match style {
        FormatStyle::Debug if matches!(ty, PlanType::Model(..)) => Some(OperandAccess::Shared),
        FormatStyle::Debug if whole && matches!(ty, PlanType::ModelRef(..) | PlanType::ModelMutRef(..)) => {
            Some(OperandAccess::Shared)
        }
        FormatStyle::Debug if structural_debug_type(ty) => match reference_contract(ty) {
            Ok((_, false)) => Some(OperandAccess::Copy),
            Ok((_, true)) => None,
            Err(_) => Some(OperandAccess::Shared),
        },
        FormatStyle::Debug if matches!(ty, PlanType::StringRef | PlanType::StrRef) => Some(OperandAccess::Copy),
        FormatStyle::Debug
            if has_sized_numeric(ty)
                || matches!(ty, PlanType::Int | PlanType::Float | PlanType::Bool | PlanType::Unit) =>
        {
            Some(OperandAccess::Materialize)
        }
        FormatStyle::TypeParameterDisplay if *ty == PlanType::Float || has_sized_numeric(ty) => {
            Some(OperandAccess::Materialize)
        }
        _ => None,
    }
}

/// Claim the exact trait and direct operand instruction before creating any native formatter inputs.
fn direct_trait_format(
    builder: &mut Builder,
    value: &SourceOperand,
    style: FormatStyle,
    position: usize,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    let Some(cursor) = &builder.operation_cursor else {
        return Ok(None);
    };
    let SourceOperand::Place(read) = value else {
        return Ok(None);
    };
    let Some(local) = read.place.local_id().map(|local| local.index()) else {
        return Ok(None);
    };
    let input = OperationInput::FormatPart(position);
    let Some(claim) = cursor.claim(input) else {
        if requires_direct_trait_format(builder, &read.place, style, span) {
            builder.require_operation(input)?;
        }
        return Ok(None);
    };
    let recipe = claim.recipe();
    let [instruction] = recipe.operands.as_slice() else {
        return Ok(None);
    };
    let OperationRoute::Format(FormatOperation::Native(effect)) = recipe.route else {
        return Err("direct native format has an incompatible recipe".into());
    };
    let Some(OperationEffect::Target { callee, .. }) = claim.effects().get(effect) else {
        return Err("direct native format has no selected target".into());
    };
    let CalleeKind::FormatValue(expected, debug) = &callee.kind else {
        return Err("direct native format has an incompatible target".into());
    };
    if instruction.source != OperandSource::Local(local) || *debug != (style == FormatStyle::Debug) {
        return Err("direct native format changed its checked input or style".into());
    }
    let argument = match instruction.access {
        OperandAccess::Materialize => value_operand(builder, value, span)?,
        OperandAccess::Copy => read_place(scalar_place(builder, &read.place, span)?, false, span),
        OperandAccess::Shared => {
            let place = scalar_place(builder, &read.place, span)?;
            borrow_observed_place(builder, place, span)?
        }
        _ => return Err("direct native format has an incompatible operand instruction".into()),
    };
    if value_type(builder, &argument)? != *expected {
        return Err("direct native format disagrees with its declared operand".into());
    }
    Ok(Some(emit_native_format(builder, callee.kind.clone(), argument, span)))
}

/// Diagnose a missing canonical-field formatter without allocating its native borrow or invoking projection helpers.
fn requires_direct_trait_format(
    builder: &Builder,
    source: &SourcePlace,
    style: FormatStyle,
    span: &SourceSpan,
) -> bool {
    let Some(local) = source.local_id() else { return false };
    if source.projection.is_empty() {
        return builder
            .locals
            .get(table_position(builder.plan_local(local)))
            .is_some_and(|local| direct_trait_format_access(&local.ty, style, true).is_some());
    }
    if !source.projection.iter().all(|step| {
        matches!(
            step,
            PlaceElem::Field {
                canonical: Some(_),
                structural: false,
                ..
            }
        )
    }) {
        return false;
    }
    crate::models::model_place(builder.tables(), &builder.locals, source, span, builder.local_offset).is_ok_and(
        |mut place| {
            place.local += builder.local_offset;
            direct_trait_format_access(&place_type(&builder.locals, &place), style, false).is_some()
        },
    )
}

/// Declare the same shared carrier used when a structural formatter borrows its input.
pub(crate) fn borrowed_format_type(ty: PlanType) -> Result<PlanType, String> {
    use crate::layout_types::shared_receiver_type;
    match reference_contract(&ty) {
        Ok((_, false)) => Ok(ty),
        Ok((referent, true)) => shared_receiver_type(referent),
        Err(_) => shared_receiver_type(ty),
    }
}

/// Observe a container where it is stored, reborrowing an exclusive view for this one formatting call.
fn format_borrowed_storage(
    builder: &mut Builder,
    place: Place,
    ty: &PlanType,
    debug: bool,
    span: &SourceSpan,
) -> Result<Place, String> {
    let argument = match reference_contract(ty) {
        Ok((_, false)) => read_place(place, false, span),
        Ok((referent, true)) => {
            let source = dereferenced_place(&place, referent, span)?;
            borrow_observed_place(builder, source, span)?
        }
        Err(_) => borrow_observed_place(builder, place, span)?,
    };
    native_format_text(builder, argument, debug, span)
}

/// Produce an owned `String` holding a value's display text, honoring the value's ownership fact.
pub fn display_operand(builder: &mut Builder, value: &SourceOperand, span: &SourceSpan) -> Result<Place, String> {
    display_value_operand(builder, value, span, false)
}

/// Produce an owned `String` holding a value's display text, honoring the value's ownership fact.
///
/// A value whose checked type is a type parameter displays as generic code displays it (see `display_plan_value`).
fn display_value_operand(
    builder: &mut Builder,
    value: &SourceOperand,
    span: &SourceSpan,
    type_parameter: bool,
) -> Result<Place, String> {
    let style = if type_parameter {
        FormatStyle::TypeParameterDisplay
    } else {
        FormatStyle::Display
    };
    if let Some(text) = format_static_place(builder, value, style, span)? {
        return Ok(text);
    }
    if let SourceOperand::Place(read) = value {
        // A global outside a native cell gets its existing value access instead of a frame place.
        if read.place.global().is_some() {
            let operand = value_operand(builder, value, span)?;
            return display_plan_value(builder, operand, span, type_parameter);
        }
        if is_element_place(builder, &read.place)?
            && structured_display_type(&element_place_type(builder, &read.place)?)
        {
            let place = match SharedDisplayPath::local(builder, &read.place, span)? {
                Some(place) => place,
                // A slice (as opposed to an element) produces a new value.
                None => materialized_receiver(builder, &read.place, span)?,
            };
            return display_observed_value(builder, place, type_parameter, span);
        }
        if let Some(item) = element_read(builder, &read.place, span)? {
            return display_plan_value(builder, item, span, type_parameter);
        }
        let place = scalar_place(builder, &read.place, span)?;
        let ty = place_type(&builder.locals, &place);
        if open_parameter(&ty) {
            return format_borrowed_storage(builder, place, &ty, false, span);
        }
        let whole = read.place.projection.is_empty().then_some(read.fact);
        if let Some(text) = display_structured_place(builder, &place, &ty, whole, span)? {
            return Ok(text);
        }
        // A lent slice displays a copy of its elements, as a lent vector does.
        if is_list(&ty) || is_collection(&ty) || slice_element(&ty).is_some() {
            let operand = value_operand(builder, value, span)?;
            return display_plan_value(builder, operand, span, type_parameter);
        }
        match &ty {
            PlanType::ScalarMutRef(elements) if matches!(elements.as_slice(), [referent] if numeric_carrier(referent) || *referent == PlanType::Bool) =>
            {
                let referent = dereferenced_place(&place, elements[0].clone(), span)?;
                return display_plan_value(builder, read_place(referent, false, span), span, type_parameter);
            }
            PlanType::ValidationError | PlanType::ValidationErrorRef => {
                return display_validation_error(builder, place, span);
            }
            _ => {}
        }
        // A cloned or borrowed string is copied into a new owned string; the original stays where it is.
        if read.fact == OwnershipFact::Clone || read.fact == OwnershipFact::Borrow {
            return clone_display_place(builder, &read.place, span, type_parameter);
        }
    }
    if let SourceOperand::Constant(constant) = value
        && let Some(text) = literal_text(constant)
    {
        return Ok(owned_literal(builder, text, span));
    }
    let operand = value_operand(builder, value, span)?;
    display_plan_value(builder, operand, span, type_parameter)
}

/// Render a guarded static's selected value in place. Only the formatted text leaves the storage guard.
fn format_static_place(
    builder: &mut Builder,
    value: &SourceOperand,
    style: FormatStyle,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    let SourceOperand::Place(read) = value else {
        return Ok(None);
    };
    let Some(observation) = StaticObservation::for_place(builder, &read.place, span)? else {
        if !matches!(style, FormatStyle::Debug) {
            return SharedDisplayPath::with_static(builder, &read.place, span, |frame, place| {
                display_observed_value(frame, place, matches!(style, FormatStyle::TypeParameterDisplay), span)
            });
        }
        return Ok(None);
    };
    let output = observation.emit(builder, PlanType::String, Vec::new(), span, |frame, source| {
        let text = if matches!(style, FormatStyle::Debug) {
            let reference = borrow_observed_place(frame, source, span)?;
            debug_plan_operand(frame, reference, span)?
        } else {
            display_observed_value(frame, source, matches!(style, FormatStyle::TypeParameterDisplay), span)?
        };
        Ok(read_place(text, true, span))
    })?;
    Ok(Some(output))
}

/// Display selected storage without moving it. Only the resulting string leaves the observation.
fn display_observed_value(
    builder: &mut Builder,
    source: Place,
    type_parameter: bool,
    span: &SourceSpan,
) -> Result<Place, String> {
    let ty = place_type(&builder.locals, &source);
    if let Some(text) = display_structured_place(builder, &source, &ty, None, span)? {
        return Ok(text);
    }
    if ty == PlanType::String {
        return clone_text(builder, source, span);
    }
    display_plan_value(builder, read_place(source, false, span), span, type_parameter)
}

/// Format structured storage from its retained place. Only a whole local can transfer ownership according to its read
/// fact. Keep the existing whole-local formatting plan where it already supplies the required text.
fn display_structured_place(
    builder: &mut Builder,
    source: &Place,
    ty: &PlanType,
    whole: Option<OwnershipFact>,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    let text = match ty {
        PlanType::Model(..) => display_model_place(builder, source.clone(), span)?,
        PlanType::Enum(owner, name) => return display_enum_storage(builder, source, *owner, name, whole, span),
        PlanType::EnumRef(owner, _) if native_enum_owner(builder, *owner) => {
            native_format_text(builder, read_place(source.clone(), false, span), false, span)?
        }
        PlanType::Tuple(_) if flat_tuple_display(ty) => display_tuple(builder, source.clone(), span)?,
        PlanType::Tuple(_) if whole.is_some() && tuple_debug_formatted(ty) => {
            let snapshot = clone_tuple_operand(builder, source.clone(), span)?;
            debug_plan_operand(builder, snapshot, span)?
        }
        PlanType::FrozenCollection(..)
            if whole.is_some_and(|fact| !matches!(fact, OwnershipFact::Clone | OwnershipFact::Borrow)) =>
        {
            return Ok(None);
        }
        PlanType::FrozenCollection(..) => {
            let argument = borrow_observed_place(builder, source.clone(), span)?;
            debug_plan_operand(builder, argument, span)?
        }
        PlanType::FrozenCollectionRef(..) | PlanType::TupleRef(_) => {
            debug_plan_operand(builder, read_place(source.clone(), false, span), span)?
        }
        PlanType::TupleMutRef(elements) => {
            let referent = dereferenced_place(source, PlanType::Tuple(elements.clone()), span)?;
            let argument = borrow_observed_place(builder, referent, span)?;
            debug_plan_operand(builder, argument, span)?
        }
        PlanType::Tuple(_) => {
            let argument = borrow_observed_place(builder, source.clone(), span)?;
            debug_plan_operand(builder, argument, span)?
        }
        _ => {
            let Some(borrow) = projected_collection_display(ty, whole.is_none()) else {
                return Ok(None);
            };
            let argument = if borrow {
                borrow_observed_place(builder, source.clone(), span)?
            } else {
                read_place(source.clone(), false, span)
            };
            debug_plan_operand(builder, argument, span)?
        }
    };
    Ok(Some(text))
}

/// Projected collections use native Debug on their existing loan or a new shared loan of an owned field.
pub(crate) fn projected_collection_display(ty: &PlanType, projected: bool) -> Option<bool> {
    (projected && (is_list(ty) || is_collection(ty))).then(|| is_owned_list(ty) || is_owned_collection(ty))
}

/// Retain the enum's selected derived, native, declared-value or intrinsic-carrier display contract.
fn display_enum_storage(
    builder: &mut Builder,
    source: &Place,
    owner: i64,
    name: &str,
    whole: Option<OwnershipFact>,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    if let Some(text) = display_enum_place(builder, source, owner, name, span)? {
        return Ok(Some(text));
    }
    if is_carrier_index(owner)
        && builder.intrinsics[table_position(carrier_position(owner))].carrier != Carrier::Declared
    {
        let result = format_carrier(builder, source.clone(), span)?;
        if whole == Some(OwnershipFact::Move) {
            drop_owned(builder, source.local, span);
        }
        return Ok(Some(result));
    }
    if let Ok(value_enum) = usize::try_from(value_enum_owner(builder, owner)) {
        return Ok(Some(display_value_enum(builder, value_enum, source.clone(), span)?));
    }
    Ok(None)
}

/// Read literal bytes for text observation without discarding the constant's retained storage identity.
pub(crate) fn literal_text(value: &SourceConstant) -> Option<&str> {
    match value {
        SourceConstant::Str(text) | SourceConstant::FrozenStr(text) => Some(text),
        _ => None,
    }
}

/// Find the value enum whose retained layout is source enum `index`, or -1 for any other enum.
fn value_enum_owner(builder: &Builder, index: i64) -> i64 {
    let Some(declaration) = builder.enums().get(table_position(index)) else {
        return -1;
    };
    builder
        .value_enums()
        .iter()
        .position(|value_enum| declaration.canonical == value_enum.canonical)
        .map_or(-1, plan_index)
}

/// Display a value enum as its raw value, as legacy's Display does: the text itself, or the integer's digits.
fn display_value_enum(builder: &mut Builder, owner: usize, source: Place, span: &SourceSpan) -> Result<Place, String> {
    let ty = value_enum_raw_type(builder, owner);
    let raw = temporary(builder, ty.clone(), span);
    select_value_enum_raw(builder, owner, source, raw.clone(), span)?;
    if ty == PlanType::String {
        return Ok(raw);
    }
    display_plan_operand(builder, read_place(raw, false, span), span)
}

/// Format a materialized scalar without re-reading its source ownership fact.
pub fn display_plan_operand(builder: &mut Builder, operand: Operand, span: &SourceSpan) -> Result<Place, String> {
    display_plan_value(builder, operand, span, false)
}

/// Format a materialized scalar, as generic code formats it when its checked type is a type parameter, retaining a
/// native enum's own Display implementation. A retained shared string reference produces owned display text through
/// the ordinary text materialization boundary.
///
/// A list, set or dictionary displays through its structure, as legacy's Debug spells it. A shared scalar reference
/// retains its pointer once, then copies its numeric or boolean referent into the ordinary scalar formatter; a shared
/// frozen or static text reference displays through its native Display.
pub fn display_plan_value(
    builder: &mut Builder,
    operand: Operand,
    span: &SourceSpan,
    type_parameter: bool,
) -> Result<Place, String> {
    let ty = value_type(builder, &operand)?;
    match &ty {
        PlanType::Enum(owner, _) => {
            if native_enum_owner(builder, *owner) {
                return native_format_text(builder, operand, false, span);
            }
        }
        PlanType::FrozenCollection(..) => return native_format_text(builder, operand, true, span),
        PlanType::ScalarRef(elements) => {
            if elements.len() != 1 {
                return Err("invalid Body IR scalar display reference arity".into());
            }
            if type_parameter {
                return native_format_text(builder, operand, false, span);
            }
            let referent = elements[0].clone();
            // Frozen text displays as its ordinary counterpart, through the borrowed carrier's native Display.
            if referent == PlanType::StaticText || referent == PlanType::FrozenStr {
                return native_format_text(builder, operand, false, span);
            }
            if !numeric_carrier(&referent)
                && !matches!(referent, PlanType::Bool | PlanType::StaticBytes | PlanType::FrozenBytes)
            {
                return Err("unsupported Body IR referenced display type".into());
            }
            let reference = temporary(builder, ty.clone(), span);
            builder.emit(plan_assign(reference.clone(), RvalueKind::Use(operand), span));
            let value = Place {
                local: reference.local,
                projection: Projection::Deref(referent),
                span: span.clone(),
            };
            return display_plan_value(builder, read_place(value, false, span), span, type_parameter);
        }
        _ => {}
    }
    // Generic code uses the argument's native Display, preserving generic float spelling and avoiding a cycle
    // through sized numeric runtime formatters whose implementations use this same generic display operation.
    if type_parameter && (ty == PlanType::Float || has_sized_numeric(&ty)) {
        return native_format_text(builder, operand, false, span);
    }
    if is_owned_list(&ty) || is_owned_collection(&ty) {
        return native_format_text(builder, operand, true, span);
    }
    match ty {
        PlanType::StringRef => return clone_text_reference(builder, operand, span),
        PlanType::String => return display_string_operand(builder, operand, span),
        PlanType::StringMutRef => return exclusive_text_display(builder, operand, span),
        PlanType::StrRef => return Ok(owned_slice_text(builder, operand, span)),
        PlanType::StaticText => return native_format_text(builder, operand, false, span),
        _ => {}
    }
    let formatter = ScalarFormatter::for_type(&ty).ok_or("unsupported Body IR display type")?;
    Ok(formatter.emit(builder, operand, span))
}

/// Format an exclusive String reference through a shared reborrow of its referent.
fn exclusive_text_display(builder: &mut Builder, operand: Operand, span: &SourceSpan) -> Result<Place, String> {
    let reference = match &operand.kind {
        OperandKind::Move(place) | OperandKind::Copy(place) => place.clone(),
        _ => return Err("unsupported Body IR exclusive text display without a place".into()),
    };
    let referent = Place {
        local: reference.local,
        projection: Projection::Deref(PlanType::String),
        span: span.clone(),
    };
    let shared = temporary(builder, PlanType::StringRef, span);
    builder.emit(plan_assign(shared.clone(), RvalueKind::Borrow(referent), span));
    Ok(owned_borrowed_text(builder, read_place(shared, false, span), span))
}

/// Invoke legacy Debug on an admitted carrier after its read ownership has been materialized.
fn debug_plan_operand(builder: &mut Builder, operand: Operand, span: &SourceSpan) -> Result<Place, String> {
    native_format_text(builder, operand, true, span)
}

/// Format an exact owned or borrowed carrier with native Debug or Display, without a runtime cycle.
pub fn native_format_text(
    builder: &mut Builder,
    operand: Operand,
    debug: bool,
    span: &SourceSpan,
) -> Result<Place, String> {
    let ty = value_type(builder, &operand)?;
    let target = if let Some(claim) = builder.checked_format_part()
        && let OperationRoute::Format(FormatOperation::Native(effect)) = claim.recipe().route
    {
        let Some(OperationEffect::Target {
            callee, external: None, ..
        }) = claim.effects().get(effect)
        else {
            return Err("interpolation formatter has an incompatible native effect".into());
        };
        if !matches!(&callee.kind, CalleeKind::FormatValue(expected, style) if expected == &ty && *style == debug) {
            return Err("interpolation formatter disagrees with its declared operand".into());
        }
        callee.kind.clone()
    } else {
        CalleeKind::FormatValue(ty, debug)
    };
    Ok(emit_native_format(builder, target, operand, span))
}

/// Invoke the chosen trait formatter and retain ownership of its text result.
fn emit_native_format(builder: &mut Builder, target: CalleeKind, operand: Operand, span: &SourceSpan) -> Place {
    let text = temporary(builder, PlanType::String, span);
    terminate_call(builder, target, vec![operand], text.clone(), span);
    builder.owned.push(text.local);
    text
}

/// Materialize checked text literals, retain moved strings and clone copied strings for display.
fn display_string_operand(builder: &mut Builder, operand: Operand, span: &SourceSpan) -> Result<Place, String> {
    match operand.kind {
        OperandKind::Literal(Constant::Text(text)) => Ok(owned_literal(builder, &text, span)),
        OperandKind::Move(place) => Ok(place),
        OperandKind::Copy(place) => clone_text(builder, place, span),
        _ => Err("unsupported Body IR string display ownership".into()),
    }
}

/// Materialize borrowed text for display; native str slices, copyable decimal and frozen carriers keep their checked
/// representation.
///
/// A scalar a type parameter's checked clone or borrow fact reads, once its instance or closed binding makes it
/// concrete, displays from a copy, in the type-parameter display style when the value's checked type is one.
fn clone_display_place(
    builder: &mut Builder,
    value: &SourcePlace,
    span: &SourceSpan,
    type_parameter: bool,
) -> Result<Place, String> {
    let place = scalar_place(builder, value, span)?;
    let ty = place_type(&builder.locals, &place);
    if matches!(
        ty,
        PlanType::Decimal
            | PlanType::FrozenStr
            | PlanType::StringRef
            | PlanType::StrRef
            | PlanType::Bool
            | PlanType::Unit
    ) || numeric_carrier(&ty)
    {
        return display_plan_value(builder, read_place(place, false, span), span, type_parameter);
    }
    if ty != PlanType::String {
        let site = format!("{}:{}:{} in {}", builder.file, span.line, span.column, builder.name);
        return Err(format!(
            "unsupported Body IR nonscalar display borrow at {site}; type {ty:?}; projection {:?}",
            place.projection
        ));
    }
    clone_text(builder, place, span)
}

/// Evaluate a replacement before dropping its old value, preserving retained text ownership.
pub fn lower_string_assignment(
    builder: &mut Builder,
    destination: Place,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    if destination.projection != Projection::Whole {
        return lower_string_field_assignment(builder, destination, value, span);
    }
    let text = match value {
        Rvalue::Format(parts) => {
            let format = PreparedFormat::at_statement(builder, parts)?;
            let text = temporary(builder, PlanType::String, span);
            lower_format(builder, text.clone(), format, span)?;
            text
        }
        Rvalue::Use(operand) => display_operand(builder, operand, span)?,
        _ => return Err("unsupported Body IR string Rvalue outside formatting".into()),
    };
    forget_owned(builder, text.local);
    drop_owned(builder, destination.local, span);
    builder.emit(plan_assign(
        destination.clone(),
        RvalueKind::Use(read_place(text, true, span)),
        span,
    ));
    builder.owned.push(destination.local);
    Ok(())
}

/// Borrow a source enum's checked Debug implementation; unions and text Options retain their existing rendering.
fn debug_enum_operand(builder: &mut Builder, place: Place, owner: i64, span: &SourceSpan) -> Result<Place, String> {
    if let Some(declaration) = usize::try_from(owner).ok().and_then(|slot| builder.enums().get(slot))
        && has_derive(&declaration.derives, DeriveId::Debug)
    {
        let name = declaration.name.clone();
        return borrowed_enum_debug(builder, place, owner, &name, span);
    }
    if is_union_carrier(builder, owner) {
        let copied = clone_nominal_operand(builder, place, span)?;
        return debug_plan_operand(builder, copied, span);
    }
    if is_carrier_index(owner)
        && let Some(declaration) = usize::try_from(carrier_position(owner))
            .ok()
            .and_then(|slot| builder.intrinsics.get(slot))
        && matches!(declaration.carrier, Carrier::Option | Carrier::Result)
    {
        let name = declaration.name.clone();
        return borrowed_enum_debug(builder, place, owner, &name, span);
    }
    Err("unsupported Body IR nonmodel FormatStyle.Debug".into())
}

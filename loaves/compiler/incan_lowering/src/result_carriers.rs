//! Typed carrier operands at call, return and collection boundaries, and retained reference values.

use crate::decls::has_derive;
use incan_lang::lang::derives::DeriveId;
use incan_lang::lang::surface::option_methods::OptionMethodId;
use incan_lang::lang::surface::result_methods::ResultMethodId;
use incan_mir_plan_native::{
    Carrier, EnumDeclaration, Operand, OperandKind, Place, PlanType, Projection, RvalueKind, SourceSpan,
    assign as plan_assign, carrier_position, place as plan_place,
};
use incan_semantics_core::IncanInputAccess;
use incan_semantics_core::body_ir::{
    ArgumentElement, Constant as SourceConstant, MethodTarget, Operand as SourceOperand, OwnershipFact,
    Place as SourcePlace, PlaceElem, ResultVariant, ResultVariantKind, TryErrorRouting,
};

use crate::assignments::assignment_place;
use crate::call_arguments::call_argument_operand;
use crate::carrier_operands::boundary_operand;
use crate::checked_values::{scalar_place, target_read};
use crate::element_borrows::indexed_reference_operand;
use crate::element_places::is_element_place;
use crate::enums::enum_owner;
use crate::explicit_arguments::reference_contract;
use crate::formatting::display_plan_operand;
use crate::frame::{Builder, dereferenced_place, place_type, read_place, temporary, track_rvalue_moves, value_type};
use crate::frozen_plan::frozen_literal;
use crate::layout_types::{carrier_name, shared_receiver_type};
use crate::list_iteration::list_root_place;
use crate::list_methods::{argument_place, call_destination};
use crate::list_values::{indexed_read, value_operand};
use crate::lists::is_exclusive_borrow;
use crate::model_lists::structural_prefix;
use crate::mutable_parameters::exclusive_referent;
use crate::options::{
    CarrierSource, PayloadAccess, carrier_layout, is_shared_loan, lower_carrier_method_plan, none_operand,
    propagate_result, replace_owned_destination,
};
use crate::plan_indices::{plan_index, table_position};
use crate::slice_inputs::{read_only_list_slot, slice_argument};
use crate::statements::{carrier_payload, is_nominal_type};
use crate::static_observations::StaticObservation;

/// Materialize checked carrier and text conversions at a concrete call, return, or collection boundary.
///
/// A checked native Copy read can dereference an explicit reference slot only for its matching owned carrier. Other
/// reference values retain the early reference-read boundary, and the adapter verifies the native Copy capability.
/// Indexed fields use the collection read path, which materializes their selected value exactly once.
pub fn typed_carrier_operand(
    builder: &mut Builder,
    operand: &SourceOperand,
    ty: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if *ty == PlanType::FrozenStr {
        return frozen_operand(builder, operand, span);
    }
    if let Some(reference) = retained_reference_value(builder, operand, ty, span)? {
        return Ok(reference);
    }
    if let SourceOperand::Constant(SourceConstant::None) = operand {
        return none_operand(builder, ty, span);
    }
    if let PlanType::Closure(signature) = ty
        && let SourceOperand::Place(read) = operand
        && read.fact == OwnershipFact::Borrow
        && read.place.global().is_none()
        && !is_element_place(builder, &read.place)?
    {
        let source = scalar_place(builder, &read.place, span)?;
        if matches!(place_type(&builder.locals, &source), PlanType::Closure(held) | PlanType::ClosureRef(held) if held == *signature)
        {
            return crate::callable_values::cloned_closure(builder, source, signature, span);
        }
    }
    if let SourceOperand::Place(read) = operand
        && read.fact == OwnershipFact::Copy
        && read.place.global().is_none()
        && native_copy_type(builder, ty)
        && !is_element_place(builder, &read.place)?
    {
        let source = scalar_place(builder, &read.place, span)?;
        if place_type(&builder.locals, &source) == *ty {
            return target_read(builder, source, read.fact, span);
        }
    }
    let value = value_operand(builder, operand, span)?;
    if *ty == PlanType::String && value_type(builder, &value)? == PlanType::FrozenStr {
        let text = display_plan_operand(builder, value, span)?;
        return Ok(read_place(text, true, span));
    }
    Ok(value)
}

/// Keep only checked static literals or existing frozen values; dynamic text remains named-refused.
pub fn frozen_operand(builder: &mut Builder, value: &SourceOperand, span: &SourceSpan) -> Result<Operand, String> {
    match value {
        SourceOperand::Constant(constant) => frozen_literal(builder, constant, span),
        SourceOperand::Place(_) => {
            let operand = value_operand(builder, value, span)?;
            if value_type(builder, &operand)? != PlanType::FrozenStr {
                return Err("unsupported Body IR dynamic text to FrozenStr conversion".into());
            }
            Ok(operand)
        }
    }
}

/// Transfer or reborrow an exact exclusive reference, copy a shared reference, or borrow a checked stored place.
pub fn retained_reference_value(
    builder: &mut Builder,
    value: &SourceOperand,
    expected: &PlanType,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    let SourceOperand::Place(read) = value else {
        return Ok(None);
    };
    if matches!(read.fact, OwnershipFact::Borrow | OwnershipFact::MutBorrow)
        && is_element_place(builder, &read.place)?
        && let Ok((_, writable)) = reference_contract(expected)
        && let Some(access) = match (read.fact, writable) {
            (OwnershipFact::Borrow, false) => Some(IncanInputAccess::Shared),
            (OwnershipFact::MutBorrow, true) => Some(IncanInputAccess::Exclusive),
            _ => None,
        }
    {
        return indexed_reference_operand(builder, read, expected, access, span).map(Some);
    }
    let exclusive = is_exclusive_borrow(expected);
    if !exclusive
        && !matches!(
            expected,
            PlanType::ModelRef(..)
                | PlanType::EnumRef(..)
                | PlanType::TupleRef(_)
                | PlanType::ListRef(..)
                | PlanType::SetRef(_)
                | PlanType::DictRef(..)
                | PlanType::FrozenCollectionRef(..)
                | PlanType::StringRef
                | PlanType::ScalarRef(_)
                | PlanType::SliceRef(_)
        )
    {
        return Ok(None);
    }
    let Some(mut place) = retained_reference_place(builder, &read.place, span)? else {
        return Ok(None);
    };
    let mut actual = place_type(&builder.locals, &place);
    if exclusive {
        if read.fact == OwnershipFact::Move && actual == *expected {
            return Ok(Some(read_place(place, true, span)));
        }
        if read.fact != OwnershipFact::MutBorrow {
            return Ok(None);
        }
        let (referent, writable) = reference_contract(expected)?;
        if !writable {
            return Err("unsupported Body IR stored exclusive view without writable reference storage".into());
        }
        let borrowed = if actual == *expected {
            dereferenced_place(&place, referent, span)?
        } else if actual != referent {
            return Ok(None);
        } else {
            place
        };
        let reference = temporary(builder, expected.clone(), span);
        builder.emit(plan_assign(reference.clone(), RvalueKind::MutBorrow(borrowed), span));
        return Ok(Some(read_place(reference, true, span)));
    }
    if read.fact == OwnershipFact::Unknown || read.fact == OwnershipFact::MutBorrow {
        return Err("unsupported Body IR shared-reference value ownership".into());
    }
    // A shared loan of a value that an exclusive input names borrows the value, not the input's reference.
    if actual != *expected
        && read.fact == OwnershipFact::Borrow
        && let Some(referent) = exclusive_referent(&actual)
        && shared_receiver_type(referent.clone()).is_ok_and(|reference| reference == *expected)
    {
        place = dereferenced_place(&place, referent.clone(), span)?;
        actual = referent;
    }
    if actual != *expected {
        if read.fact != OwnershipFact::Borrow {
            return Ok(None);
        }
        match shared_receiver_type(actual) {
            Ok(reference_type) => {
                if reference_type != *expected {
                    return Ok(None);
                }
            }
            // A type with no shared reference form is not a retained reference read; the caller lowers it otherwise.
            Err(_) => return Ok(None),
        }
        let reference = temporary(builder, expected.clone(), span);
        builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(place), span));
        return Ok(Some(read_place(reference, false, span)));
    }
    Ok(Some(read_place(place, read.fact == OwnershipFact::Move, span)))
}

/// Keep local and structural field storage addressable; collection indexing retains its own borrow path.
fn retained_reference_place(
    builder: &mut Builder,
    source: &SourcePlace,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    let Some(local) = source.local_id() else {
        return Ok(None);
    };
    if source.projection.is_empty() {
        return Ok(Some(plan_place(builder.plan_local(local), span)));
    }
    match structural_prefix(builder, source)? {
        Some((count, _)) => {
            if count != source.projection.len() {
                return Ok(None);
            }
        }
        None => return Ok(None),
    }
    Ok(Some(scalar_place(builder, source, span)?))
}

/// Require retained native Copy capability for the exact owned carrier requested by a typed boundary.
pub(crate) fn native_copy_type(builder: &Builder, ty: &PlanType) -> bool {
    match ty {
        PlanType::Model(owner, _) => match builder.nominals().get(table_position(*owner)) {
            Some(declaration) => {
                *owner >= 0 && !declaration.native_item.is_empty() && has_derive(&declaration.derives, DeriveId::Copy)
            }
            None => false,
        },
        PlanType::Enum(owner, _) => match builder.enums().get(table_position(*owner)) {
            Some(declaration) => {
                *owner >= 0 && !declaration.native_item.is_empty() && has_derive(&declaration.derives, DeriveId::Copy)
            }
            None => false,
        },
        _ => false,
    }
}

/// Materialize the checked Result read before consuming its selected payload on either propagation edge. The only
/// error conversion the propagation performs is the owned text a `const` str error becomes; it decides that from the
/// concrete carriers.
pub fn lower_try_propagation(
    builder: &mut Builder,
    destination: &SourcePlace,
    operand: &SourceOperand,
    routing: &TryErrorRouting,
    span: &SourceSpan,
) -> Result<(), String> {
    if !matches!(
        routing,
        TryErrorRouting::SameType { .. } | TryErrorRouting::ConversionRequired { .. }
    ) {
        return Err("unsupported Body IR unresolved TryPropagate error routing".into());
    }
    let value = value_operand(builder, operand, span)?;
    let ty = value_type(builder, &value)?;
    let source = temporary(builder, ty, span);
    track_rvalue_moves(builder, &RvalueKind::Use(value.clone()));
    builder.emit(plan_assign(source.clone(), RvalueKind::Use(value), span));
    builder.owned.push(source.local);
    let target = assignment_place(builder, destination, span)?;
    propagate_result(builder, source, target, span)
}

/// Lend the payload type of one variant slot of an Option or Result declaration.
fn construction_payload(declaration: &EnumDeclaration, carrier: Carrier, slot: usize) -> Result<&PlanType, String> {
    if declaration.carrier != carrier {
        return Err("invalid Body IR intrinsic payload identity".into());
    }
    let Some([payload]) = declaration.variants.get(slot).map(|variant| variant.fields.as_slice()) else {
        return Err("invalid Body IR intrinsic payload layout".into());
    };
    Ok(payload)
}

/// Construct the checker-selected Result variant in its concrete standard carrier.
pub fn lower_result_construction(
    builder: &mut Builder,
    target: Place,
    variant: &ResultVariant,
    span: &SourceSpan,
) -> Result<(), String> {
    let owner = enum_owner(&place_type(&builder.locals, &target))?;
    if owner < plan_index(builder.enums().len()) {
        return Err("invalid Body IR Result destination".into());
    }
    let declaration = &builder.intrinsics[table_position(carrier_position(owner))];
    if !variant.has_complete_canonical_types() {
        return Err("invalid Body IR Result payload identity".into());
    }
    let slot = match variant.kind {
        ResultVariantKind::Err => 1,
        ResultVariantKind::Ok => 0,
    };
    let ty = construction_payload(declaration, Carrier::Result, slot)?.clone();
    let operand = carrier_payload(builder, &variant.payload, &ty, span)?;
    replace_owned_destination(
        builder,
        target,
        RvalueKind::Enum(owner, plan_index(slot), vec![operand]),
        span,
    );
    Ok(())
}

/// Build only an explicitly retained intrinsic Some node in the checked Option destination.
pub fn lower_option_construction(
    builder: &mut Builder,
    target: Place,
    elements: &[ArgumentElement],
    span: &SourceSpan,
) -> Result<(), String> {
    let owner = enum_owner(&place_type(&builder.locals, &target))?;
    if owner < plan_index(builder.enums().len()) || elements.len() != 1 {
        return Err("invalid Body IR Some destination or payload".into());
    }
    let Some(payload) = elements[0].as_one() else {
        return Err("unsupported Body IR Some spread payload".into());
    };
    let declaration = &builder.intrinsics[table_position(carrier_position(owner))];
    let ty = construction_payload(declaration, Carrier::Option, 1)?.clone();
    let value = carrier_payload(builder, payload, &ty, span)?;
    replace_owned_destination(builder, target, RvalueKind::Enum(owner, 1, vec![value]), span);
    Ok(())
}

/// Assign the typed None value through the standard carrier ownership path.
pub fn lower_none_assignment(builder: &mut Builder, target: Place, span: &SourceSpan) -> Result<(), String> {
    let ty = place_type(&builder.locals, &target);
    let value = none_operand(builder, &ty, span)?;
    if is_nominal_type(&ty) {
        replace_owned_destination(builder, target, RvalueKind::Use(value), span);
    } else {
        track_rvalue_moves(builder, &RvalueKind::Use(value.clone()));
        builder.emit(plan_assign(target, RvalueKind::Use(value), span));
    }
    Ok(())
}

/// Identify the checked receiver whose indexed storage an observation can lend through the ordinary shared route.
fn indexed_observation_source(argument: &ArgumentElement) -> Option<&SourcePlace> {
    let SourceOperand::Place(read) = argument.as_one()? else {
        return None;
    };
    (read.fact == OwnershipFact::Borrow
        && read.place.local_id().is_some()
        && read
            .place
            .projection
            .iter()
            .any(|step| matches!(step, PlaceElem::Index(_))))
    .then_some(&read.place)
}

/// Materialize intrinsic call arguments, then delegate the carrier's branch and ownership operations.
pub fn lower_carrier_method(
    builder: &mut Builder,
    method: &MethodTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let option_method = method.builtin_option();
    let result_method = method.builtin_result();
    let predicate = matches!(option_method, Some(OptionMethodId::IsSome | OptionMethodId::IsNone))
        || matches!(result_method, Some(ResultMethodId::IsOk | ResultMethodId::IsErr));
    if predicate {
        if let [ArgumentElement::One(SourceOperand::Place(read))] = arguments
            && let Some(observation) = StaticObservation::for_place(builder, &read.place, span)?
        {
            let (_, declaration) = carrier_layout(builder, &observation.selected)?;
            if method.intrinsic_carrier != carrier_name(&declaration.carrier) {
                return Err("invalid Body IR intrinsic carrier method identity".into());
            }
            let output = observation.emit(builder, PlanType::Bool, Vec::new(), span, |frame, source| {
                let target = temporary(frame, PlanType::Bool, span);
                let source = CarrierSource {
                    place: source,
                    payload: PayloadAccess::Copy,
                };
                lower_carrier_method_plan(frame, option_method, result_method, source, target.clone(), None, span)?;
                Ok(read_place(target, false, span))
            })?;
            let target = call_destination(builder, destination, PlanType::Bool, span)?;
            builder.emit(plan_assign(
                target,
                RvalueKind::Use(read_place(output, false, span)),
                span,
            ));
            return Ok(());
        }
    }
    let source = if predicate
        && let [argument] = arguments
        && indexed_observation_source(argument).is_some()
    {
        crate::list_methods::shared_receiver_place(builder, arguments, 0, span)?
    } else {
        carrier_receiver(builder, arguments, span)?
    };
    let (_, declaration) = carrier_layout(builder, &place_type(&builder.locals, &source))?;
    if method.intrinsic_carrier != carrier_name(&declaration.carrier) {
        return Err("invalid Body IR intrinsic carrier method identity".into());
    }
    if (declaration.carrier == Carrier::Option && option_method.is_none())
        || (declaration.carrier == Carrier::Result && result_method.is_none())
    {
        return Err("invalid Body IR intrinsic carrier operation".into());
    }
    let mut ty = PlanType::Bool;
    let mut fallback = None;
    let mut arity = 1;
    let unwrap = matches!(option_method, Some(OptionMethodId::Unwrap | OptionMethodId::UnwrapOr))
        || matches!(result_method, Some(ResultMethodId::Unwrap | ResultMethodId::UnwrapOr));
    let unwrap_or = option_method == Some(OptionMethodId::UnwrapOr) || result_method == Some(ResultMethodId::UnwrapOr);
    if unwrap {
        if unwrap_or {
            arity = 2;
        }
        // The present payload lives in Option's `Some` slot one and Result's `Ok` slot zero.
        let slot = if declaration.carrier == Carrier::Option { 1 } else { 0 };
        ty = declaration.variants[slot].fields[0].clone();
    }
    if arguments.len() != arity {
        return Err("unsupported Body IR intrinsic carrier method arity".into());
    }
    let lent = match destination {
        Some(place) if unwrap => lent_payload(builder, place, arguments, &ty, span)?,
        _ => None,
    };
    if arity == 2 {
        let Some(value) = arguments[1].as_one() else {
            return Err("unsupported Body IR carrier fallback spread".into());
        };
        // A lent result borrows the default from storage this scope keeps.
        fallback = Some(match &lent {
            Some(reference) => {
                call_argument_operand(builder, value, reference, span, false, IncanInputAccess::Inferred)?
            }
            None => boundary_operand(builder, value, &ty, span)?,
        });
    }
    let payload = if lent.is_some() {
        PayloadAccess::Lend
    } else if unwrap && consumes_owned_carrier(builder, arguments, &source) {
        PayloadAccess::Move
    } else {
        PayloadAccess::Copy
    };
    let target = call_destination(builder, destination, lent.unwrap_or(ty), span)?;
    let source = CarrierSource { place: source, payload };
    lower_carrier_method_plan(builder, option_method, result_method, source, target, fallback, span)
}

/// The shared reference a method's destination holds when the checked body only reads the payload it asks for. The
/// carrier may itself hold that reference. A default that is a lent slice has no vector to refer to, so the destination
/// then views either list as a slice.
fn lent_payload(
    builder: &mut Builder,
    destination: &SourcePlace,
    arguments: &[ArgumentElement],
    payload: &PlanType,
    span: &SourceSpan,
) -> Result<Option<PlanType>, String> {
    let place = list_root_place(builder, destination, span)?;
    let held = place_type(&builder.locals, &place);
    let lends = if held == *payload {
        is_shared_loan(payload)
    } else {
        shared_receiver_type(payload.clone()).is_ok_and(|reference| reference == held)
    };
    if !lends {
        return Ok(None);
    }
    if slice_argument(builder, arguments, 1, span)?.is_none() {
        return Ok(Some(held));
    }
    let view = read_only_list_slot(held);
    builder
        .locals
        .get_mut(table_position(place.local))
        .ok_or("invalid Body IR carrier destination")?
        .ty = view.clone();
    Ok(Some(view))
}

/// Whether the checked body reads a whole carrier this frame owns for the last time, so the read may consume it.
fn consumes_owned_carrier(builder: &Builder, arguments: &[ArgumentElement], source: &Place) -> bool {
    let Some(SourceOperand::Place(read)) = arguments.first().and_then(ArgumentElement::as_one) else {
        return false;
    };
    read.fact == OwnershipFact::Move
        && read.place.projection.is_empty()
        && read.place.global().is_none()
        && source.projection == Projection::Whole
        && builder.owned.contains(&source.local)
        && matches!(place_type(&builder.locals, source), PlanType::Enum(..))
}

/// The place a carrier method reads: the exact scalar referent, a static snapshot, or a copy of a list element.
///
/// An element is read out of its list as any element read is, as legacy's checked `list_get` reads it; the copy drops
/// when its scope ends. Local carrier references use the general place resolver's retained dereference, while globals
/// keep their static snapshot path.
fn carrier_receiver(builder: &mut Builder, arguments: &[ArgumentElement], span: &SourceSpan) -> Result<Place, String> {
    if arguments.is_empty() {
        return Err("invalid Body IR intrinsic carrier method arity".into());
    }
    if let Some(SourceOperand::Place(read)) = arguments[0].as_one() {
        if indexes_a_list(&read.place) {
            return element_copy(builder, &read.place, span);
        }
        if read.place.global().is_none() {
            return scalar_place(builder, &read.place, span);
        }
    }
    argument_place(builder, arguments, 0, span)
}

/// Report whether a place reaches its value through a list index.
fn indexes_a_list(place: &SourcePlace) -> bool {
    place
        .projection
        .iter()
        .any(|projection| matches!(projection, PlaceElem::Index(_)))
}

/// Read a list element into an owned copy and return its place.
fn element_copy(builder: &mut Builder, source: &SourcePlace, span: &SourceSpan) -> Result<Place, String> {
    match indexed_read(builder, source, span)?.kind {
        OperandKind::Move(place) | OperandKind::Copy(place) => Ok(place),
        OperandKind::Literal(_) => Err("unsupported Body IR carrier receiver element".into()),
    }
}

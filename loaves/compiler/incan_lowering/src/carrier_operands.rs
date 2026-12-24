//! Values at typed boundaries: carrier construction, native aliases and payload conversion.

use incan_lang::lang::types::collections::{CollectionTypeId, from_str as collection_type};
use incan_mir_plan_native::{
    Carrier, Constant, EnumDeclaration, FieldProjection, ListLeaf, Operand, OperandKind, Place, PlanType, Projection,
    RvalueKind, SourceSpan, TerminatorKind, TupleElement, assign as plan_assign, carrier_position, place as plan_place,
    tuple_element_type,
};
use incan_semantics_core::body_ir::{Operand as SourceOperand, OwnershipFact, Pattern};
use incan_semantics_core::{IncanType, SemanticSourceTargetKind};

use crate::builtin_calls::{clone_enum_reference, clone_model_reference, coerce_numeric_operand};
use crate::callable_calls::carrier_callable_operand;
use crate::callable_values::owned_callable_value;
use crate::checked_values::{clone_nominal_operand, reference_read_fact, scalar_place};
use crate::closures::function_assignment;
use crate::compiler_record_adapters::semantic_key_matches_native;
use crate::decls::library_enum_item;
use crate::enums::enum_owner;
use crate::formatting::{display_plan_operand, native_format_text};
use crate::frame::{
    Builder, appended_field, bind_read_value, dereferenced_place, forget_moved_arguments, forget_owned, literal,
    place_type, read_place, temporary, track_rvalue_moves, value_type, variant_payload_place,
};
use crate::frozen_plan::frozen_bytes_literal;
use crate::generators::generator_collect;
use crate::helper_sites::HelperSite;
use crate::layout_types::shared_receiver_type;
use crate::layout_types::{native_alias_boundary, native_source_type};
use crate::list_values::{cloned_list, sequence_read_storage};
use crate::lists::exclusive_reference;
use crate::lists::is_exclusive_borrow;
use crate::matches::{
    bind_enum_payload, bind_structural_pattern, enum_payload_read, move_pattern_place, pattern_tuple_moves,
};
use crate::numerics::numeric_carrier;
use crate::operators::enum_comparison_tag;
use crate::option_tests::{is_option_carrier, option_isinstance};
use crate::options::{assign_carrier, clone_tuple_operand, variant_condition};
use crate::patterns::{carrier_pattern_slot, carrier_payload_types, pattern_binds};
use crate::plan_indices::{plan_index, table_position};
use crate::result_carriers::{frozen_operand, typed_carrier_operand};
use crate::slice_inputs::{vector_input_item, viewed_list_shape};
use crate::static_storage::snapshot_owns;
use crate::text_plan::{clone_text_reference, owned_slice_text};
use crate::tuples::{tuple_fields, tuple_has_owners};
use crate::unions::{carrier_injection, test_union_tag, union_test_slots};

/// Preserve checked static literals and materialize carrier construction at a typed value boundary.
pub fn boundary_operand(
    builder: &mut Builder,
    value: &SourceOperand,
    target: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if *target == PlanType::FrozenStr {
        return frozen_operand(builder, value, span);
    }
    if *target == PlanType::FrozenBytes
        && let SourceOperand::Constant(constant) = value
    {
        return frozen_bytes_literal(builder, constant, span);
    }
    let operand = typed_carrier_operand(builder, value, target, span)?;
    boundary_plan_operand(builder, operand, target, span)
}

/// Evaluate a collection element at the element's checked carrier.
///
/// The checker types each element against the collection, so a frozen `str` constant becomes owned text and a
/// narrower numeric carrier widens to the element's carrier, exactly as at any other typed boundary.
pub fn element_operand(
    builder: &mut Builder,
    value: &SourceOperand,
    element: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let operand = boundary_operand(builder, value, element, span)?;
    coerce_numeric_operand(builder, operand, element, span)
}

/// Convert an already evaluated collection element to the element's checked carrier, as `element_operand` does.
pub fn element_plan_operand(
    builder: &mut Builder,
    value: Operand,
    element: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let operand = boundary_plan_operand(builder, value, element, span)?;
    coerce_numeric_operand(builder, operand, element, span)
}

/// Convert an evaluated value to its checked boundary carrier, retaining exact native aliases, tuple layouts and
/// ownership without repeating source effects.
pub fn boundary_plan_operand(
    builder: &mut Builder,
    value: Operand,
    target: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let source = value_type(builder, &value)?;
    if let (PlanType::Generator(leaf, depth), PlanType::List(target_leaf, target_depth)) = (&source, target)
        && leaf == target_leaf
        && depth.checked_add(1) == Some(*target_depth)
        && let OperandKind::Move(receiver) = &value.kind
    {
        let output = temporary(builder, target.clone(), span);
        generator_collect(builder, receiver.clone(), output.clone(), span)?;
        builder.owned.push(output.local);
        return Ok(read_place(output, true, span));
    }
    if let Some(copied) = copied_native_scalar_referent(&value, &source, target, span)? {
        return Ok(copied);
    }
    if let PlanType::List(leaf, depth) = target
        && matches!(
            source,
            PlanType::ListRef(..) | PlanType::ListMutRef(..) | PlanType::SliceRef(_)
        )
        && viewed_list_shape(&source)
            .is_some_and(|(source_leaf, source_depth)| &source_leaf == leaf && source_depth == *depth)
        && let OperandKind::Copy(place) | OperandKind::Move(place) = value.kind
    {
        let owned = cloned_list(builder, place, span)?;
        return Ok(read_place(owned, true, span));
    }
    if source == PlanType::FrozenBytes && *target == PlanType::List(ListLeaf::U8, 1) {
        let frozen = temporary(builder, source, span);
        builder.emit(plan_assign(frozen.clone(), RvalueKind::Use(value), span));
        let storage = sequence_read_storage(builder, frozen, span)?;
        return Ok(read_place(storage, true, span));
    }
    if source == PlanType::StaticBytes && *target == PlanType::List(ListLeaf::U8, 1) {
        let output = temporary(builder, target.clone(), span);
        builder
            .claim_declared(crate::frozen_plan::own_static_bytes_declaration(span), span)?
            .emit_result(builder, vec![value], output.clone(), span)?;
        builder.owned.push(output.local);
        return Ok(read_place(output, true, span));
    }
    if *target == PlanType::String {
        let output = match source {
            PlanType::StaticText => native_format_text(builder, value, false, span)?,
            PlanType::StrRef => owned_slice_text(builder, value, span)?,
            PlanType::StringRef => clone_text_reference(builder, value, span)?,
            PlanType::FrozenStr => display_plan_operand(builder, value, span)?,
            _ => return finish_boundary_operand(builder, value, &source, target, span),
        };
        return Ok(read_place(output, true, span));
    }
    finish_boundary_operand(builder, value, &source, target, span)
}

/// Preserve loans or materialize owned snapshots after byte and text storage conversions have settled.
fn finish_boundary_operand(
    builder: &mut Builder,
    value: Operand,
    source: &PlanType,
    target: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    // A borrowed source model that reaches a destination owning one was admitted by the checker there, so it is cloned.
    match (source, target) {
        (PlanType::ScalarRef(types) | PlanType::ScalarMutRef(types), _)
            if (target.uses_open_parameter() || matches!(target, PlanType::Applied(..)))
                && types.as_slice() == std::slice::from_ref(target)
                && let OperandKind::Copy(place) | OperandKind::Move(place) = value.kind =>
        {
            let referent = dereferenced_place(&place, target.clone(), span)?;
            return crate::options::carrier_payload_value(builder, referent, span);
        }
        (PlanType::TupleRef(from) | PlanType::TupleMutRef(from), PlanType::Tuple(to))
            if let OperandKind::Copy(place) | OperandKind::Move(place) = value.kind =>
        {
            let snapshot = clone_tuple_operand(builder, place, span)?;
            return if from == to {
                Ok(snapshot)
            } else {
                converted_tuple_operand(builder, snapshot, from, to, span)
            };
        }
        (PlanType::Tuple(from), PlanType::Tuple(to)) => {
            if source != target {
                return converted_tuple_operand(builder, value, from, to, span);
            }
        }
        (PlanType::ModelRef(owner, name), PlanType::Model(target_owner, _)) if owner == target_owner => {
            return Ok(clone_model_reference(builder, value, *owner, name, span));
        }
        (PlanType::EnumRef(owner, name), PlanType::Enum(target_owner, _)) if owner == target_owner => {
            return Ok(clone_enum_reference(builder, value, *owner, name, span)?);
        }
        (PlanType::ModelMutRef(owner, name), PlanType::Model(target_owner, target_name))
        | (PlanType::EnumMutRef(owner, name), PlanType::Enum(target_owner, target_name))
            if owner == target_owner
                && name == target_name
                && let OperandKind::Copy(place) | OperandKind::Move(place) = value.kind =>
        {
            // The owned destination snapshots the current payload while the pattern remains a writable view.
            let referent = dereferenced_place(&place, target.clone(), span)?;
            return clone_nominal_operand(builder, referent, span);
        }
        _ => {}
    }
    if converts_carrier(source, target, &builder.intrinsics) {
        return converted_carrier_operand(builder, value, source, target, span);
    }
    match target {
        PlanType::Closure(signature) => return owned_callable_value(builder, value, signature, span),
        PlanType::ExclusiveClosure(signature) => {
            return crate::callable_values::callable_view_value(builder, value, signature, true, span);
        }
        PlanType::FunctionPointer(_) => {
            // An item whose frame lends slices reaches a vector-lending pointer through its forwarder.
            let value = vector_input_item(builder, value, target, span)?;
            let source = value_type(builder, &value)?;
            let context = format!("value boundary in {}", builder.name);
            let (ty, operation) = function_assignment(target, &source, value, true, &context)?;
            let pointer = temporary(builder, ty, span);
            builder.emit(plan_assign(pointer.clone(), operation, span));
            return Ok(read_place(pointer, false, span));
        }
        _ => {}
    }
    inject_boundary_value(builder, value, source, target, span)
}

/// Materialize the checked union or carrier injection after explicit representation conversions have settled.
/// A native alias keeps its target type and transfers the same storage and drop obligation.
fn inject_boundary_value(
    builder: &mut Builder,
    mut operand: Operand,
    source: &PlanType,
    target: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if *source == PlanType::FrozenStr && frozen_text_union_member(builder, target)? {
        let text = display_plan_operand(builder, operand, span)?;
        operand = read_place(text, true, span);
    }
    operand = owned_union_member(builder, operand, target, span)?;
    operand = carrier_callable_operand(builder, operand, target, span)?;
    operand = option_payload_operand(builder, operand, target, span)?;
    let actual_source = value_type(builder, &operand)?;
    let operation = carrier_injection(builder, operand, &actual_source, target)?;
    match operation {
        RvalueKind::Use(result) => {
            if actual_source == *target || !native_alias_boundary(builder.nominals(), &actual_source, target) {
                return Ok(result);
            }
            let alias = temporary(builder, target.clone(), span);
            forget_moved_arguments(builder, std::slice::from_ref(&result));
            let alias_operation = RvalueKind::NativeAlias(result, actual_source, target.clone());
            builder.emit(plan_assign(alias.clone(), alias_operation, span));
            let owns = snapshot_owns(target);
            if owns {
                builder.owned.push(alias.local);
            }
            Ok(read_place(alias, owns, span))
        }
        _ => {
            let output = temporary(builder, target.clone(), span);
            track_rvalue_moves(builder, &operation);
            builder.emit(plan_assign(output.clone(), operation, span));
            builder.owned.push(output.local);
            Ok(read_place(output, true, span))
        }
    }
}

/// A `const` str reaching a declared union that holds owned text but no frozen text converts to that owned text.
fn frozen_text_union_member(builder: &Builder, target: &PlanType) -> Result<bool, String> {
    let PlanType::Enum(owner, _) = target else {
        return Ok(false);
    };
    if *owner < plan_index(builder.enums().len()) {
        return Ok(false);
    }
    let declaration = &builder.intrinsics[table_position(carrier_position(*owner))];
    if declaration.carrier != Carrier::Declared {
        return Ok(false);
    }
    for union in &builder.unions {
        if !semantic_key_matches_native(&declaration.semantic_key, union)? {
            continue;
        }
        let members: Vec<&PlanType> = declaration
            .variants
            .iter()
            .filter_map(|variant| variant.fields.first())
            .collect();
        return Ok(!members.contains(&&PlanType::FrozenStr) && members.contains(&&PlanType::String));
    }
    Ok(false)
}

/// A union payload owns its member, so a nominal a shared parameter lends becomes the payload's copy at the union.
///
/// A field of a parameter the body only reads arrives as a shared reference to the field; its declared union member is
/// the owned nominal, which is cloned from that reference. Every other operand is returned unchanged.
fn owned_union_member(
    builder: &mut Builder,
    value: Operand,
    target: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if crate::carrier_declarations::declared_union(target, &builder.intrinsics).is_none() {
        return Ok(value);
    }
    match value_type(builder, &value)? {
        PlanType::ModelRef(nominal, name) => Ok(clone_model_reference(builder, value, nominal, &name, span)),
        PlanType::EnumRef(nominal, name) => Ok(clone_enum_reference(builder, value, nominal, &name, span)?),
        _ => Ok(value),
    }
}

/// Copy a signature-borrowed concrete scalar. Open storage has its own checked ownership boundary.
pub(crate) fn copied_native_scalar_referent(
    value: &Operand,
    source: &PlanType,
    target: &PlanType,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    let (PlanType::ScalarRef(elements) | PlanType::ScalarMutRef(elements)) = source else {
        return Ok(None);
    };
    if elements.len() != 1
        || elements[0] != *target
        || target.uses_open_parameter()
        || matches!(target, PlanType::Applied(..))
    {
        return Ok(None);
    }
    match &value.kind {
        OperandKind::Copy(place) | OperandKind::Move(place) => {
            let referent = dereferenced_place(place, target.clone(), span)?;
            Ok(Some(read_place(referent, false, span)))
        }
        _ => Err("invalid Body IR native scalar reference operand".into()),
    }
}

/// Whether checked Option/Result payload carriers convert without changing the active variant; exact Option payloads
/// stay on the wrapping boundary.
pub(crate) fn converts_carrier(source: &PlanType, target: &PlanType, intrinsics: &[EnumDeclaration]) -> bool {
    carrier_conversion_layouts(source, target, intrinsics).is_some()
}

/// Lend both variant layouts when the checked boundary preserves the carrier and converts its payloads.
pub(crate) fn carrier_conversion_layouts<'a>(
    source: &PlanType,
    target: &PlanType,
    intrinsics: &'a [EnumDeclaration],
) -> Option<[&'a EnumDeclaration; 2]> {
    if source == target {
        return None;
    }
    let (PlanType::Enum(source_owner, _), PlanType::Enum(target_owner, _)) = (source, target) else {
        return None;
    };
    let [Some(before), Some(after)] = [source_owner, target_owner].map(|owner| {
        incan_mir_plan_native::is_carrier_index(*owner)
            .then(|| table_position(carrier_position(*owner)))
            .and_then(|position| intrinsics.get(position))
    }) else {
        return None;
    };
    if before.carrier == Carrier::Declared || before.carrier != after.carrier {
        return None;
    }
    // An existing optional payload lifts as a whole, including None inside Some(None).
    let wraps_source = after.carrier == Carrier::Option
        && after
            .variants
            .get(1)
            .is_some_and(|variant| variant.fields.as_slice() == std::slice::from_ref(source));
    (!wraps_source).then_some([before, after])
}

/// Convert checked Option/Result payload carriers without changing the active variant or duplicating owners; exact
/// Option payloads stay on the wrapping boundary. `converts_carrier` has already selected the conversion.
fn converted_carrier_operand(
    builder: &mut Builder,
    value: Operand,
    source_type: &PlanType,
    target: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let (PlanType::Enum(source_owner, _), PlanType::Enum(target_owner, _)) = (source_type, target) else {
        return Err("invalid Body IR carrier conversion".into());
    };
    let before = builder.intrinsics[table_position(carrier_position(*source_owner))].clone();
    let after = builder.intrinsics[table_position(carrier_position(*target_owner))].clone();
    let OperandKind::Move(source) = value.kind else {
        return Err("unsupported Body IR carrier conversion without an owned value".into());
    };
    let output = temporary(builder, target.clone(), span);
    let selected = builder.new_block(span);
    let other = builder.new_block(span);
    let joined = builder.new_block(span);
    let condition = variant_condition(builder, &source, 0, span);
    builder.finish(TerminatorKind::SwitchBool(condition, other, selected), span);
    forget_owned(builder, source.local);
    let owners = builder.owned.clone();
    for slot in 0..2usize {
        builder.select(if slot == 1 { other } else { selected });
        builder.owned = owners.clone();
        let (from, to) = (&before.variants[slot].fields, &after.variants[slot].fields);
        if from.len() != to.len() {
            return Err("unsupported Body IR carrier conversion variant layout".into());
        }
        let mut fields = Vec::with_capacity(from.len());
        for (index, payload_type) in from.iter().enumerate() {
            // A carrier held in another carrier's payload is read through that payload, never as the outer carrier.
            let payload =
                variant_payload_place(&source, plan_index(slot), plan_index(index), payload_type.clone(), span)?;
            fields.push(builder.at_helper_site(HelperSite::Variant(slot), |builder| {
                builder.at_helper_site(HelperSite::Input(index), |builder| {
                    boundary_plan_operand(builder, read_place(payload, true, span), &to[index], span)
                })
            })?);
        }
        assign_carrier(builder, output.clone(), *target_owner, plan_index(slot), fields, span);
        builder.finish(TerminatorKind::Goto(joined), span);
    }
    builder.select(joined);
    builder.owned = owners;
    builder.owned.push(output.local);
    Ok(read_place(output, true, span))
}

/// Convert a tuple to the destination's checked tuple carrier field by field, as each field converts at any other
/// value boundary: a `str` constant's frozen text and a Rust constant's borrowed text become owned text, a narrower
/// number widens, and a nested tuple converts the same way. The fields move into the converted tuple; a tuple that is
/// only read is converted from its snapshot. Tuples of different arity stay refused.
fn converted_tuple_operand(
    builder: &mut Builder,
    value: Operand,
    from: &[TupleElement],
    to: &[TupleElement],
    span: &SourceSpan,
) -> Result<Operand, String> {
    if from.len() != to.len() {
        return Err("unsupported Body IR tuple value with differing checked field carriers".into());
    }
    let source = PlanType::Tuple(from.to_vec());
    let target = PlanType::Tuple(to.to_vec());
    let (tuple, moved) = match value.kind {
        OperandKind::Move(place) => (place, true),
        OperandKind::Copy(place) if tuple_has_owners(&source) => {
            let snapshot = clone_tuple_operand(builder, place, span)?;
            let OperandKind::Move(place) = snapshot.kind else {
                return Err("invalid Body IR tuple snapshot".into());
            };
            (place, true)
        }
        OperandKind::Copy(place) => (place, false),
        _ => {
            let held = temporary(builder, source.clone(), span);
            builder.emit(plan_assign(held.clone(), RvalueKind::Use(value), span));
            if tuple_has_owners(&source) {
                builder.owned.push(held.local);
            }
            (held, true)
        }
    };
    let mut fields = Vec::with_capacity(to.len());
    for (slot, (field, element)) in tuple_fields(&tuple, &source, span)?.into_iter().zip(to).enumerate() {
        let read = read_place(field, moved, span);
        fields.push(builder.at_helper_site(HelperSite::Input(slot), |builder| {
            element_plan_operand(builder, read, &tuple_element_type(element), span)
        })?);
    }
    let output = temporary(builder, target.clone(), span);
    let operation = RvalueKind::Tuple(fields);
    track_rvalue_moves(builder, &operation);
    builder.emit(plan_assign(output.clone(), operation, span));
    // Every field has moved into the converted tuple or been read into its converted field, so nothing remains.
    if moved && tuple.projection == Projection::Whole {
        forget_owned(builder, tuple.local);
    }
    if tuple_has_owners(&target) {
        builder.owned.push(output.local);
    }
    Ok(read_place(output, true, span))
}

/// Bring a value written into an `Option` to the type of that `Option`'s payload, which then wraps it in `Some`.
///
/// A value written into an `Option` of an `Option` or union is first injected into that inner carrier, so each layer
/// wraps it, and a number written into an `Option` of another numeric type converts first, as legacy writes it.
/// Every other value is returned unchanged.
fn option_payload_operand(
    builder: &mut Builder,
    value: Operand,
    target: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let PlanType::Enum(owner, _) = target else {
        return Ok(value);
    };
    if *owner < plan_index(builder.enums().len()) {
        return Ok(value);
    }
    let declaration = &builder.intrinsics[table_position(carrier_position(*owner))];
    if declaration.carrier != Carrier::Option {
        return Ok(value);
    }
    let payload = declaration.variants[1].fields[0].clone();
    let source = value_type(builder, &value)?;
    if source == *target || source == payload {
        return Ok(value);
    }
    if numeric_carrier(&source) && numeric_carrier(&payload) {
        return coerce_numeric_operand(builder, value, &payload, span);
    }
    match payload {
        PlanType::Enum(..) => boundary_plan_operand(builder, value, &payload, span),
        _ => Ok(value),
    }
}

/// Preserve a checker-retained shared reference binding: copy a reference payload or borrow its owned nominal field.
/// Match declaration slots rather than diagnostic names, and never materialize owned text or move an owner's payload
/// into a reference slot.
fn bind_shared_enum_payload(
    builder: &mut Builder,
    local: i64,
    payload: &Place,
    fact: OwnershipFact,
    span: &SourceSpan,
) -> Result<bool, String> {
    let target = builder.locals[table_position(local)].ty.clone();
    if !builder.reference_values.contains(&local)
        || is_exclusive_borrow(&target)
        || matches!(target, PlanType::ScalarMutRef(_) | PlanType::SliceMutRef(_))
    {
        return Ok(false);
    }
    if !reference_read_fact(fact) {
        return Err(format!(
            "unsupported Body IR shared enum payload reference read {fact:?} in {}",
            builder.name
        ));
    }
    let source = place_type(&builder.locals, payload);
    if source == target {
        let value = read_place(payload.clone(), false, span);
        builder.emit(plan_assign(plan_place(local, span), RvalueKind::Use(value), span));
        return Ok(true);
    }
    match (&target, &source) {
        (PlanType::ModelRef(owner, _), PlanType::Model(held, _)) => {
            if owner != held {
                return Err("unsupported Body IR shared model payload owner mismatch".into());
            }
        }
        (PlanType::EnumRef(owner, _), PlanType::Enum(held, _)) => {
            if owner != held {
                return Err("unsupported Body IR shared enum payload owner mismatch".into());
            }
        }
        _ => return Ok(false),
    }
    builder.emit(plan_assign(
        plan_place(local, span),
        RvalueKind::Borrow(payload.clone()),
        span,
    ));
    Ok(true)
}

/// Bind checked enum payload slots through the same downcast and ownership path for source enums and unions.
pub fn bind_enum_fields(
    builder: &mut Builder,
    source: &Place,
    variant: i64,
    fields: &[Pattern],
    span: &SourceSpan,
) -> Result<(), String> {
    let owner = enum_owner(&place_type(&builder.locals, source))?;
    let payload_types = carrier_payload_types(builder, owner, variant)?;
    for (slot, field) in fields.iter().enumerate() {
        let Pattern::Var(binding) = field else {
            if pattern_binds(field) {
                bind_nested_payload(builder, source, variant, slot, field, span)?;
            }
            continue;
        };
        let local = builder.plan_local(binding.local);
        let ty = builder.locals[table_position(local)].ty.clone();
        let mut projection = FieldProjection::new(plan_index(slot), payload_types[slot].clone());
        projection.variant = variant;
        let projected = appended_field(source, projection, span)?;
        if ty != payload_types[slot] {
            // A reference binding borrows its exact payload. Other representation changes, such as native borrowed text
            // becoming owned source text, keep their ordinary materialization path below.
            if let Ok(reference) = shared_receiver_type(payload_types[slot].clone())
                && ty == reference
            {
                builder.emit(plan_assign(
                    plan_place(local, span),
                    RvalueKind::Borrow(projected),
                    span,
                ));
                continue;
            }
            // An exclusive subject binds each payload as an exclusive reference to it.
            if let Some(exclusive) = exclusive_reference(&payload_types[slot])
                && ty == exclusive
            {
                builder.emit(plan_assign(
                    plan_place(local, span),
                    RvalueKind::MutBorrow(projected),
                    span,
                ));
                continue;
            }
        }
        if binding.fact == OwnershipFact::MutBorrow {
            bind_payload_in_place(builder, local, projected, span)?;
            continue;
        }
        if bind_shared_enum_payload(builder, local, &projected, binding.fact, span)? {
            continue;
        }
        let payload = moved_native_enum_payload(builder, source, projected, fields, binding.fact, span)?;
        let value = boundary_plan_operand(builder, payload, &ty, span)?;
        bind_read_value(builder, local, value, span);
    }
    Ok(())
}

/// Transfer a checked payload move, retiring its carrier's drop entry when present.
///
/// Intrinsic call temporaries can be drop-free; checked Body IR supplies their move authority. A source enum the frame
/// owns gives its single payload up the same way; any other source carrier keeps its payload, and the binding takes a
/// clone that it owns.
fn moved_native_enum_payload(
    builder: &mut Builder,
    source: &Place,
    payload: Place,
    fields: &[Pattern],
    fact: OwnershipFact,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let owner = enum_owner(&place_type(&builder.locals, source))?;
    if fact != OwnershipFact::Move {
        return enum_payload_read(builder, payload, fact, span);
    }
    let source_enum = owner < plan_index(builder.enums().len());
    if source_enum {
        if library_enum_item(&builder.enums()[table_position(owner)]).is_empty()
            && (fields.len() != 1 || source.projection != Projection::Whole || !builder.owned.contains(&source.local))
        {
            return enum_payload_read(builder, payload, fact, span);
        }
    } else if builder.intrinsics[table_position(carrier_position(owner))].carrier == Carrier::Declared {
        return enum_payload_read(builder, payload, fact, span);
    }
    if fields.len() != 1 || source.projection != Projection::Whole {
        return Err("unsupported Body IR native enum payload move outside a whole owned single-field carrier".into());
    }
    if source_enum && !builder.owned.contains(&source.local) {
        return Err("unsupported Body IR native enum payload move without its carrier's drop owner".into());
    }
    forget_owned(builder, source.local);
    Ok(read_place(payload, true, span))
}

/// Bind the names a nested carrier or tuple payload pattern names, from the payload its tests already matched.
fn bind_nested_payload(
    builder: &mut Builder,
    source: &Place,
    variant: i64,
    slot: usize,
    pattern: &Pattern,
    span: &SourceSpan,
) -> Result<(), String> {
    let PlanType::Enum(owner, _) = place_type(&builder.locals, source) else {
        return Err("invalid Body IR nested payload carrier".into());
    };
    let types = carrier_payload_types(builder, owner, variant)?;
    let mut projection = FieldProjection::new(plan_index(slot), types[slot].clone());
    projection.variant = variant;
    let payload = appended_field(source, projection, span)?;
    if pattern_tuple_moves(pattern) && source.projection == Projection::Whole {
        // The checked move transfers the whole tuple out of this carrier's single payload slot.
        forget_owned(builder, source.local);
        let tuple = move_pattern_place(builder, &payload, span);
        return bind_structural_pattern(builder, &tuple, pattern, span);
    }
    match place_type(&builder.locals, &payload) {
        PlanType::Enum(nested_owner, _) => {
            let nested = carrier_pattern_slot(builder, nested_owner, pattern)?;
            bind_enum_payload(builder, &payload, nested, pattern, span)
        }
        _ => bind_structural_pattern(builder, &payload, pattern, span),
    }
}

/// Bind a name its arm changes as an exclusive reference to the payload it names, as legacy matches `&mut`.
///
/// The change then lands in the scrutinee itself. The reference owns nothing, so the binding never enters the drop
/// ledger. Tuple payloads retain their complete layout behind that reference. A scalar payload reaches here only for a
/// name written `mut`, which changes the scalar where it is stored, so it binds a scalar reference; every read and
/// assignment of the name then goes through that reference.
pub fn bind_payload_in_place(
    builder: &mut Builder,
    local: i64,
    payload: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let payload_type = place_type(&builder.locals, &payload);
    let reference = match exclusive_reference(&payload_type) {
        Some(exclusive) => exclusive,
        None => {
            if !numeric_carrier(&payload_type) && payload_type != PlanType::Bool {
                return Err("unsupported Body IR in-place pattern payload without an exclusive reference".into());
            }
            PlanType::ScalarMutRef(vec![payload_type])
        }
    };
    builder.locals[table_position(local)].ty = reference;
    builder.emit(plan_assign(
        plan_place(local, span),
        RvalueKind::MutBorrow(payload),
        span,
    ));
    Ok(())
}

/// Inspect carrier tags or a statically known nominal identity without consuming storage; distinct class tests remain
/// refused.
pub fn lower_union_isinstance(
    builder: &mut Builder,
    value: &SourceOperand,
    ty: &IncanType,
    target: &IncanType,
    span: &SourceSpan,
) -> Result<RvalueKind, String> {
    let source_ty = isinstance_source_type(builder, value, ty, span)?;
    let member = native_source_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &builder.unions,
        target,
        &builder.intrinsics,
        "",
    )?;
    let constant = |flag: bool| RvalueKind::Use(literal(Constant::Bool(flag), span));
    let text = |ty: &PlanType| matches!(ty, PlanType::String | PlanType::FrozenStr);
    match &source_ty {
        PlanType::Parameter(..) => {
            return Err("open `isinstance` requires a declared trait method supplying the instance query".into());
        }
        PlanType::Int | PlanType::Float | PlanType::Bool => return Ok(constant(source_ty == member)),
        PlanType::String | PlanType::FrozenStr => return Ok(constant(text(&member))),
        PlanType::Model(owner, _) => {
            if source_ty == member {
                return Ok(constant(true));
            }
            let newtype = usize::try_from(*owner)
                .ok()
                .and_then(|slot| builder.nominals().get(slot))
                .is_some_and(|declaration| declaration.canonical.kind == SemanticSourceTargetKind::Newtype);
            if !newtype {
                return Err("unsupported Body IR isinstance over a non-newtype nominal".into());
            }
            return Ok(constant(source_ty == member));
        }
        _ => {}
    }
    let owner = enum_owner(&source_ty)?;
    if is_option_carrier(builder, owner) {
        let option = isinstance_place(builder, value, span)?;
        return option_isinstance(builder, option, owner, &member, span);
    }
    let slots = union_test_slots(&builder.unions, owner, &member, &builder.intrinsics)?;
    if slots.is_empty() {
        return Ok(constant(false));
    }
    let source = isinstance_place(builder, value, span)?;
    // The same discriminant read as `option_tests::enum_tag`.
    let tag = enum_comparison_tag(builder, &source, span);
    Ok(test_union_tag(builder, &tag, &slots, span))
}

/// Use retained place storage for carrier views, preserving full union indexes after a checker-proven narrowing.
fn isinstance_source_type(
    builder: &mut Builder,
    value: &SourceOperand,
    checked: &IncanType,
    span: &SourceSpan,
) -> Result<PlanType, String> {
    if let IncanType::Generic { base, .. } = checked
        && (checked.is_union() || collection_type(base) == Some(CollectionTypeId::Option))
    {
        let source = isinstance_place(builder, value, span)?;
        return Ok(place_type(&builder.locals, &source));
    }
    native_source_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &builder.unions,
        checked,
        &builder.intrinsics,
        "",
    )
}

/// The storage whose tag `isinstance` reads in place.
fn isinstance_place(builder: &mut Builder, value: &SourceOperand, span: &SourceSpan) -> Result<Place, String> {
    match value {
        SourceOperand::Place(read) => scalar_place(builder, &read.place, span),
        SourceOperand::Constant(_) => Err("unsupported Body IR nonplace union isinstance".into()),
    }
}

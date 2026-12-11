//! Borrow checked list or dictionary element storage through the runtime's bounds-checked accessors.
//!
//! Owned reads materialize elements. A checked shared loan preserves the stored value without requiring Clone.
//! A `mut self` method or a field write changes the stored element. Field projections follow the resulting loan.

use incan_mir_plan_native::{
    ExternalFunction, ListLeaf, Operand, Place, PlanType, Projection, RvalueKind, SourceSpan, assign as plan_assign,
    place as plan_place,
};
use incan_semantics_core::IncanInputAccess;
use incan_semantics_core::body_ir::{
    ArgumentElement, BodyIrModule, Operand as SourceOperand, OwnershipFact, Place as SourcePlace, PlaceElem,
    PlaceOperand,
};

use crate::calls::instantiated_external_call;
use crate::checked_values::scalar_operand;
use crate::classes::frame_type;
use crate::collections::{
    borrow_collection, collection_arguments, collection_owned, collection_reference, emit_collection_declaration,
    is_collection,
};
use crate::display_projections::shared_dictionary_element;
use crate::element_places::{element_place_type, element_prefix_type, is_element_place};
use crate::explicit_arguments::{explicit_place_argument, reference_contract, require_writable_path};
use crate::frame::{Builder, appended_field, place_type, read_place, temporary};
use crate::layout_types::{mutable_receiver_type, shared_receiver_type};
use crate::list_methods::materialized_receiver;
use crate::list_values::{list_borrow, value_operand};
use crate::lists::{is_exclusive_borrow, is_list, list_element, require_list_shape};
use crate::model_lists::{prefix_place, structural_prefix};
use crate::models::field_steps;
use crate::operand_borrows::list_slice_view;
use crate::plan_indices::{plan_index, table_position};
use crate::slice_inputs::{slice_element, slice_element_place, slice_view};
use crate::tuples::is_tuple_type;

/// Lend the exact element or field selected by a checked shared or exclusive loan.
pub(crate) fn indexed_reference_operand(
    builder: &mut Builder,
    read: &PlaceOperand,
    expected: &PlanType,
    access: IncanInputAccess,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let (_, writable) = reference_contract(expected)?;
    let exclusive = match (access, read.fact) {
        (IncanInputAccess::Shared, OwnershipFact::Borrow) => false,
        (IncanInputAccess::Exclusive, OwnershipFact::MutBorrow) => true,
        _ => return Err("unsupported Body IR indexed reference without its checked borrow fact".into()),
    };
    if writable != exclusive {
        return Err("invalid Body IR indexed reference access".into());
    }
    let selected = if exclusive {
        if let Some(reference) = reborrow_stored_element(builder, &read.place, span)? {
            if place_type(&builder.locals, &reference) != *expected {
                return Err("unsupported Body IR indexed reference carrier mismatch".into());
            }
            return Ok(read_place(reference, true, span));
        }
        let selected = mutable_element_place(builder, &read.place, span)?;
        // A final collection accessor already returned a fresh reference of the requested type.
        if selected.projection == Projection::Whole && place_type(&builder.locals, &selected) == *expected {
            return Ok(read_place(selected, true, span));
        }
        selected
    } else {
        shared_element_place(builder, &read.place, span)?
            .ok_or("unsupported Body IR shared reference without retained indexed storage")?
    };
    explicit_place_argument(builder, selected, read.fact, expected, access, span)
}

/// Reach a checked shared list or dictionary element loan without copying its owner.
pub fn shared_element_place(
    builder: &mut Builder,
    source: &SourcePlace,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    shared_indexed_place(builder, source, true, span)
}

/// Reach list element storage for inferred iteration. A dictionary read supplies an independent iterable value,
/// which lets the body mutate the dictionary's owner.
pub(crate) fn shared_iteration_place(
    builder: &mut Builder,
    source: &SourcePlace,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    shared_indexed_place(builder, source, false, span)
}

/// Borrow each checked index and follow the stored fields, selecting the complete path before evaluating any key.
fn shared_indexed_place(
    builder: &mut Builder,
    source: &SourcePlace,
    lend_dictionary_values: bool,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    if !is_shared_element_path(builder, source, lend_dictionary_values)? {
        return Ok(None);
    }
    let start = element_start(builder, source)?;
    let mut place = local_root(builder, source, span)?;
    if start > 0 {
        place = prefix_place(builder, source, start, span)?;
    }
    // Evaluate each index once. The runtime owns bounds and missing-key checks.
    for projection in &source.projection[start..] {
        place = match projection {
            PlaceElem::Index(index) if is_collection(&place_type(&builder.locals, &place)) => {
                shared_dictionary_element(builder, place, index, span)?
            }
            PlaceElem::Index(index) if !is_tuple_type(&place_type(&builder.locals, &place)) => {
                let argument = scalar_operand(builder, index, span)?;
                shared_list_element(builder, place, argument, span)?
            }
            _ => projected_field(builder, place, projection, span)?,
        };
    }
    Ok(Some(place))
}

/// Admit stored elements and structural fields under the requested loan before evaluating an index or key.
fn is_shared_element_path(
    builder: &Builder,
    source: &SourcePlace,
    lend_dictionary_values: bool,
) -> Result<bool, String> {
    let mut indexed = false;
    for (position, projection) in source.projection.iter().enumerate() {
        match projection {
            PlaceElem::Index(_) => {
                let ty = element_prefix_type(builder, source, position)?;
                let stored = is_list(&ty)
                    || slice_element(&ty).is_some()
                    || lend_dictionary_values
                        && matches!(
                            ty,
                            PlanType::Dict(..) | PlanType::DictRef(..) | PlanType::DictMutRef(..)
                        );
                if !stored && !is_tuple_type(&ty) {
                    return Ok(false);
                }
                indexed = indexed || stored;
            }
            PlaceElem::Slice { .. } => return Ok(false),
            _ => {}
        }
    }
    Ok(indexed)
}

/// Call the checked runtime accessor returning a shared element reference, with no owned element read.
pub fn shared_list_element(
    builder: &mut Builder,
    container: Place,
    index: Operand,
    span: &SourceSpan,
) -> Result<Place, String> {
    // A lent slice is already the view the accessor reads.
    if let Some((view, element)) = slice_view(builder, &container, span) {
        return slice_element_place(builder, view, &element, index, span);
    }
    let (leaf, depth) = require_list_shape(&place_type(&builder.locals, &container), "invalid shared list loan")?;
    let element = list_element(&leaf, depth);
    let reference = shared_receiver_type(element.clone())?;
    let output = temporary(builder, reference.clone(), span);
    let loan = list_borrow(builder, container, false, span)?;
    let borrowed = list_slice_view(builder, loan, std::slice::from_ref(&element), false, span)?;
    instantiated_external_call(
        builder,
        "incan_std_primitives::collections::list_get",
        vec![element.clone()],
        vec![PlanType::SliceRef(vec![element.clone()]), PlanType::Int],
        reference,
        vec![borrowed, index],
        output.clone(),
        span,
    )?;
    Ok(Place {
        local: output.local,
        projection: Projection::Deref(element),
        span: span.clone(),
    })
}

/// The model or source enum owner of a list or dictionary element receiver; `None` when a native place names it.
pub fn element_method_owner(builder: &Builder, argument: &ArgumentElement) -> Result<Option<PlanType>, String> {
    let Some(SourceOperand::Place(read)) = argument.as_one() else {
        return Ok(None);
    };
    if !is_element_place(builder, &read.place)? {
        return Ok(None);
    }
    match element_place_type(builder, &read.place)? {
        PlanType::Model(owner, name) => return Ok(Some(PlanType::Model(owner, name))),
        PlanType::Enum(owner, name) if owner < plan_index(builder.enums().len()) => {
            return Ok(Some(PlanType::Enum(owner, name)));
        }
        _ => {}
    }
    Err("unsupported Body IR Method on a non-nominal collection element".into())
}

/// Borrow a list or dictionary element as the selected method's receiver: in place when `mut self` changes it.
pub fn element_method_receiver(
    module: &BodyIrModule,
    builder: &mut Builder,
    index: usize,
    argument: &ArgumentElement,
    span: &SourceSpan,
) -> Result<Place, String> {
    let receiver_type = frame_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &module.bodies[index].locals[0],
        &builder.intrinsics,
        "",
    )?;
    let Some(SourceOperand::Place(read)) = argument.as_one() else {
        return Err("unsupported Body IR Method nonplace or spread receiver".into());
    };
    // Body IR borrows every source receiver; the selected body's `mut self` decides the borrow's exclusivity.
    if read.fact != OwnershipFact::Borrow && read.fact != OwnershipFact::MutBorrow {
        return Err("unsupported Body IR Method receiver ownership".into());
    }
    match receiver_type {
        PlanType::ModelMutRef(..) | PlanType::EnumMutRef(..) => mutable_element_reference(builder, &read.place, span),
        PlanType::ModelRef(..) | PlanType::EnumRef(..) => {
            shared_element_receiver(builder, &read.place, receiver_type, span)
        }
        _ => Err("invalid Body IR Method receiver type".into()),
    }
}

/// Borrow the selected element in place when list storage can provide a checked shared loan.
fn shared_element_receiver(
    builder: &mut Builder,
    source: &SourcePlace,
    receiver_type: PlanType,
    span: &SourceSpan,
) -> Result<Place, String> {
    if let Some(selected) = shared_element_place(builder, source, span)? {
        let reference = temporary(builder, receiver_type, span);
        builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(selected), span));
        return Ok(reference);
    }
    let copied = materialized_receiver(builder, source, span)?;
    let reference = temporary(builder, receiver_type, span);
    builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(copied), span));
    Ok(reference)
}

/// Reborrow the nominal element, or a nominal field inside it, that a list or dictionary place selects.
pub fn mutable_element_reference(
    builder: &mut Builder,
    source: &SourcePlace,
    span: &SourceSpan,
) -> Result<Place, String> {
    let place = mutable_element_place(builder, source, span)?;
    nominal_reference(builder, place, span)
}

/// Reach the storage a list or dictionary place selects, so a change through it lands in the container.
///
/// Each index reborrows its element or value through the runtime's checked accessor, and each field after it projects
/// through the resulting reference. The result is that reference, or a field place behind it.
pub fn mutable_element_place(builder: &mut Builder, source: &SourcePlace, span: &SourceSpan) -> Result<Place, String> {
    mutable_element_prefix(builder, source, source.projection.len(), span)
}

/// Reborrow checked element storage up to `count` projections, retaining the container before an assignment's final
/// index.
pub fn mutable_element_prefix(
    builder: &mut Builder,
    source: &SourcePlace,
    count: usize,
    span: &SourceSpan,
) -> Result<Place, String> {
    if count > source.projection.len() {
        return Err("invalid Body IR element prefix length".into());
    }
    let start = element_start(builder, source)?;
    let mut place = local_root(builder, source, span)?;
    if start > 0 {
        place = prefix_place(builder, source, start, span)?;
    }
    for position in start..count {
        let projection = &source.projection[position];
        place = match projection {
            PlaceElem::Index(index) => {
                if is_tuple_type(&place_type(&builder.locals, &place)) {
                    projected_field(builder, place, projection, span)?
                } else {
                    borrow_element(builder, place, index, span)?
                }
            }
            PlaceElem::Slice { .. } => return Err("unsupported Body IR mutable borrow through a list slice".into()),
            _ => projected_field(builder, place, projection, span)?,
        };
    }
    Ok(place)
}

/// Project a checked model or constant tuple field through its retained element reference.
fn projected_field(
    builder: &mut Builder,
    place: Place,
    projection: &PlaceElem,
    span: &SourceSpan,
) -> Result<Place, String> {
    let owner = dereferenced(builder, place);
    let steps = field_steps(builder.tables(), &place_type(&builder.locals, &owner), projection)?;
    let mut projected = owner;
    for step in steps {
        projected = appended_field(&projected, step, span)?;
    }
    Ok(projected)
}

/// Reborrow one nested list or nominal list element through the legacy negative-index and bounds checks.
pub fn borrow_element_mut(
    builder: &mut Builder,
    receiver: Place,
    index: Operand,
    span: &SourceSpan,
) -> Result<Place, String> {
    let ty = place_type(&builder.locals, &receiver);
    let site = format!("{}:{}:{} in {}", builder.file, span.line, span.column, builder.name);
    let refusal = format!("unsupported Body IR indexing non-list at {site}; type {ty:?}; exclusive element borrow");
    let (leaf, depth) = require_list_shape(&ty, &refusal)?;
    let declaration = mutable_list_element_declaration(leaf, depth, span)?;
    let reference = list_borrow(builder, receiver, true, span)?;
    let output = temporary(builder, declaration.return_type.clone(), span);
    crate::builtins::emit_list_declaration(builder, declaration, vec![reference, index], output.clone(), span);
    Ok(output)
}

/// Declare the list's native exclusive element selector with its exact referent.
pub(crate) fn mutable_list_element_declaration(
    leaf: ListLeaf,
    depth: i64,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let element = list_element(&leaf, depth);
    let result = mutable_reference_type(&element)?;
    Ok(crate::builtins::list_declaration(
        "borrow_list_mut",
        element,
        vec![PlanType::ListMutRef(leaf, depth), PlanType::Int],
        result,
        span,
    ))
}

/// Reborrow what an exclusive reference stored as a list element borrows (RFC 164): an exclusive borrow of
/// `values[i]` (or of `values[i].*`) binds `&mut *values[i]`, the stored reference's own referent, rather than a
/// reference to the stored reference, since a borrow of a borrow is the one borrow. Any other place is left to the
/// ordinary element reborrow.
pub fn reborrow_stored_element(
    builder: &mut Builder,
    source: &SourcePlace,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    let (prefix, index) = match source.projection.as_slice() {
        [prefix @ .., PlaceElem::Index(index), PlaceElem::Deref] | [prefix @ .., PlaceElem::Index(index)] => {
            (prefix, index)
        }
        _ => return Ok(None),
    };
    let ty = element_prefix_type(builder, source, prefix.len())?;
    let Ok((leaf, depth)) = require_list_shape(&ty, "") else {
        return Ok(None);
    };
    let Some(declaration) = stored_list_reborrow_declaration(leaf, depth, span) else {
        return Ok(None);
    };
    let container = if prefix.is_empty() {
        local_root(builder, source, span)?
    } else if let Some((count, _)) = structural_prefix(builder, source)?
        && count == prefix.len()
    {
        prefix_place(builder, source, count, span)?
    } else {
        mutable_element_prefix(builder, source, prefix.len(), span)?
    };
    require_writable_path(&builder.locals, &container)?;
    let argument = scalar_operand(builder, index, span)?;
    let reference = list_borrow(builder, container, true, span)?;
    let output = temporary(builder, declaration.return_type.clone(), span);
    crate::builtins::emit_list_declaration(builder, declaration, vec![reference, argument], output.clone(), span);
    Ok(Some(output))
}

/// Declare the native reborrow of an exclusive reference already stored as a list element.
pub(crate) fn stored_list_reborrow_declaration(
    leaf: ListLeaf,
    depth: i64,
    span: &SourceSpan,
) -> Option<ExternalFunction> {
    let element = list_element(&leaf, depth);
    let referent = exclusive_referent(&element)?;
    Some(crate::builtins::list_declaration(
        "reborrow_list_mut",
        referent,
        vec![PlanType::ListMutRef(leaf, depth), PlanType::Int],
        element,
        span,
    ))
}

/// The value an exclusive reference names, for the reference kinds a list stores.
fn exclusive_referent(reference: &PlanType) -> Option<PlanType> {
    Some(match reference {
        PlanType::StringMutRef => PlanType::String,
        PlanType::ModelMutRef(owner, name) => PlanType::Model(*owner, name.clone()),
        PlanType::EnumMutRef(owner, name) => PlanType::Enum(*owner, name.clone()),
        PlanType::TupleMutRef(elements) => PlanType::Tuple(elements.clone()),
        PlanType::ListMutRef(leaf, depth) => PlanType::List(leaf.clone(), *depth),
        PlanType::DictMutRef(key, value) => PlanType::Dict(key.clone(), value.clone()),
        PlanType::SetMutRef(leaf) => PlanType::Set(leaf.clone()),
        _ => return None,
    })
}

/// Count the structural steps before the first element index; a list or dictionary root has none.
fn element_start(builder: &Builder, source: &SourcePlace) -> Result<usize, String> {
    let Some(local) = source.local_id() else {
        return Err("unsupported Body IR mutable borrow of a static element".into());
    };
    let root = &builder.locals[table_position(builder.plan_local(local))].ty;
    // RFC 164: an initial dereference reaches the collection or model named by a borrow local.
    if matches!(source.projection.first(), Some(PlaceElem::Deref)) && reference_contract(root).is_ok() {
        return Ok(1);
    }
    if is_list(root) || is_collection(root) || slice_element(root).is_some() {
        return Ok(0);
    }
    if let Some((count, _)) = structural_prefix(builder, source)?
        && count > 0
        && count < source.projection.len()
    {
        return Ok(count);
    }
    Err("unsupported Body IR mutable borrow of a non-element place".into())
}

/// Map the place's frame local; static storage is a snapshot, so a borrow of it could never change the static.
fn local_root(builder: &Builder, source: &SourcePlace, span: &SourceSpan) -> Result<Place, String> {
    match source.local_id() {
        Some(local) => Ok(plan_place(builder.plan_local(local), span)),
        None => Err("unsupported Body IR mutable borrow of a static element".into()),
    }
}

/// Evaluate the index or key first, then reborrow the selected list element or dictionary value.
fn borrow_element(
    builder: &mut Builder,
    container: Place,
    index: &SourceOperand,
    span: &SourceSpan,
) -> Result<Place, String> {
    require_writable_path(&builder.locals, &container)?;
    if is_collection(&place_type(&builder.locals, &container)) {
        return borrow_dictionary_value(builder, container, index, span);
    }
    let argument = scalar_operand(builder, index, span)?;
    borrow_element_mut(builder, container, argument, span)
}

/// Reborrow a stored dictionary value through legacy's missing-key diagnostic.
///
/// The dictionary is a whole local or reference, or an owned dictionary field such as a model's; a reference reached
/// through a projection keeps its refusal, because the reborrow dereferences only a whole reference.
fn borrow_dictionary_value(
    builder: &mut Builder,
    container: Place,
    index: &SourceOperand,
    span: &SourceSpan,
) -> Result<Place, String> {
    let ty = place_type(&builder.locals, &container);
    if container.projection != Projection::Whole && collection_owned(&ty) != ty {
        return Err("unsupported Body IR mutable borrow of a projected dictionary value".into());
    }
    let types = collection_arguments(&ty);
    if types.len() != 2 {
        return Err("unsupported Body IR set indexing".into());
    }
    // Legacy dictionary indexing requires Display for its missing-key diagnostic; tuples and unit lack that bound.
    match types[0] {
        PlanType::Tuple(_) => {
            return Err("tuple dictionary keys cannot satisfy the lookup's Display requirement".into());
        }
        PlanType::Unit => return Err("unit dictionary keys cannot satisfy the lookup's Display requirement".into()),
        _ => {}
    }
    let declaration = mutable_dictionary_element_declaration(&ty, types[0].clone(), types[1].clone(), span)?;
    let key = value_operand(builder, index, span)?;
    let reference = borrow_collection(builder, &container, true, span)?;
    let output = temporary(builder, declaration.return_type.clone(), span);
    emit_collection_declaration(
        builder,
        &ty,
        "borrow_mut",
        declaration,
        vec![reference, key],
        output.clone(),
        span,
    )?;
    Ok(output)
}

/// Declare the writable dictionary value without evaluating the exact checked key.
pub(crate) fn mutable_dictionary_element_declaration(
    storage: &PlanType,
    key: PlanType,
    value: PlanType,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let result = mutable_reference_type(&value)?;
    crate::collections::collection_declaration(
        storage,
        "borrow_mut",
        vec![collection_reference(storage, true), key],
        result,
        span,
    )
}

/// The exclusive reference a reborrowed element takes, retaining a stored reference's own carrier.
fn mutable_reference_type(element: &PlanType) -> Result<PlanType, String> {
    if is_exclusive_borrow(element) {
        return Ok(PlanType::ScalarMutRef(vec![element.clone()]));
    }
    mutable_receiver_type(element.clone())
}

/// Project through a whole nominal reference so its fields append to the referent rather than the reference.
fn dereferenced(builder: &Builder, place: Place) -> Place {
    if place.projection != Projection::Whole {
        return place;
    }
    let referent = match &builder.locals[table_position(place.local)].ty {
        PlanType::ModelMutRef(owner, name) => PlanType::Model(*owner, name.clone()),
        PlanType::EnumMutRef(owner, name) => PlanType::Enum(*owner, name.clone()),
        PlanType::TupleMutRef(elements) => PlanType::Tuple(elements.clone()),
        _ => return place,
    };
    Place {
        local: place.local,
        projection: Projection::Deref(referent),
        span: place.span,
    }
}

/// Return the element's exclusive nominal reference, reborrowing a field path inside it as a reference of its own.
fn nominal_reference(builder: &mut Builder, place: Place, span: &SourceSpan) -> Result<Place, String> {
    let ty = place_type(&builder.locals, &place);
    match ty {
        PlanType::ModelMutRef(..) | PlanType::EnumMutRef(..) if place.projection == Projection::Whole => Ok(place),
        PlanType::Model(..) | PlanType::Enum(..) => {
            let reference = temporary(builder, mutable_receiver_type(ty)?, span);
            builder.emit(plan_assign(reference.clone(), RvalueKind::MutBorrow(place), span));
            Ok(reference)
        }
        _ => Err("unsupported Body IR mutable Method receiver on a non-nominal element".into()),
    }
}

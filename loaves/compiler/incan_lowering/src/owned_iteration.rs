//! Consume checked list items or dictionary keys through their standard native cursors, without copies or eager
//! polling.

use incan_mir_plan_native::{
    BinaryOp, Carrier, Constant, EnumDeclaration, ExternalFunction, ListLeaf, Operand, Place, PlanType, Projection,
    RvalueKind, SourceSpan, TerminatorKind, assign as plan_assign, carrier_index,
};

use crate::frame::{Builder, drop_owned, exhaust_loop, forget_owned, literal, place_type, read_place, temporary};
use crate::lists::list_element;
use crate::plan_indices::plan_index;

/// The standard dictionary cursor owns both the unvisited keys and their associated values.
const DICTIONARY_ITERATOR: &str = "std::collections::hash_map::IntoKeys";

/// Preserve both native dictionary arguments in its owned key cursor; iteration yields keys, never entry pairs.
pub(crate) fn dictionary_iterator(key: &ListLeaf, value: &ListLeaf) -> PlanType {
    PlanType::Applied(
        DICTIONARY_ITERATOR.into(),
        vec![list_element(key, 1), list_element(value, 1)],
    )
}

/// Borrow the exact key and value carriers of this compiler-selected native key cursor.
fn dictionary_arguments(ty: &PlanType) -> Option<(&PlanType, &PlanType)> {
    let PlanType::Applied(path, arguments) = ty else {
        return None;
    };
    let [key, value] = arguments.as_slice() else {
        return None;
    };
    (path == DICTIONARY_ITERATOR).then_some((key, value))
}

/// Identify owned state; the mutable polling view never enters the drop ledger.
pub fn is_owned_iterator(ty: &PlanType) -> bool {
    matches!(ty, PlanType::ListIntoIter(..)) || dictionary_arguments(ty).is_some()
}

/// Call the public native trait with its exact concrete Self and metadata-validated signature.
fn iterator_call(
    builder: &mut Builder,
    declaration: ExternalFunction,
    arguments: Vec<Operand>,
    output: Place,
) -> Result<(), String> {
    let span = declaration.span.clone();
    builder
        .claim_declared(declaration, &span)?
        .emit_unowned(builder, arguments, output, &span)
}

/// Declare the same Vec-to-iterator conversion before checking or emitting its owned move.
pub(crate) fn list_iterator_start(leaf: &ListLeaf, depth: i64, span: &SourceSpan) -> ExternalFunction {
    let source = PlanType::List(leaf.clone(), depth);
    ExternalFunction {
        loan_contract: Default::default(),
        path: "core::iter::IntoIterator::into_iter".into(),
        type_arguments: vec![source.clone()],
        parameters: vec![source],
        return_type: PlanType::ListIntoIter(leaf.clone(), depth),
        span: span.clone(),
    }
}

/// Move a checked owned collection into its consuming cursor. A borrowed or projected source cannot supply ownership.
pub fn initialize_owned_iterator(
    builder: &mut Builder,
    target: &Place,
    source: &Place,
    span: &SourceSpan,
) -> Result<(), String> {
    // ---- Owned source and concrete cursor ----
    let target_type = place_type(&builder.locals, target);
    let (source_type, start) = match &target_type {
        PlanType::ListIntoIter(leaf, depth) => (
            PlanType::List(leaf.clone(), *depth),
            list_iterator_start(leaf, *depth, span),
        ),
        ty => {
            let (key, value) = dictionary_arguments(ty).ok_or("unsupported Body IR consuming iterator destination")?;
            let source = PlanType::Dict(
                crate::layout_types::collection_leaf(key)?,
                crate::layout_types::collection_leaf(value)?,
            );
            let declaration = ExternalFunction {
                loan_contract: Default::default(),
                path: "std::collections::HashMap::into_keys".into(),
                type_arguments: crate::collections::collection_arguments(&source),
                parameters: vec![source.clone()],
                return_type: ty.clone(),
                span: span.clone(),
            };
            (source, declaration)
        }
    };
    if source.projection != Projection::Whole || place_type(&builder.locals, source) != source_type {
        return Err("unsupported Body IR consuming iteration of a borrowed or projected collection".into());
    }

    // ---- Transfer into the frame's cursor ----
    iterator_call(
        builder,
        start,
        vec![read_place(source.clone(), true, span)],
        target.clone(),
    )?;
    builder.owned.push(target.local);
    Ok(())
}

/// Use the retained standard Option layout for Iterator::next's checked item type.
fn iterator_poll_type(intrinsics: &[EnumDeclaration], element: &PlanType) -> Result<PlanType, String> {
    for (index, carrier) in intrinsics.iter().enumerate() {
        if carrier.carrier == Carrier::Option
            && carrier.variants.len() == 2
            && carrier.variants[1].fields.len() == 1
            && carrier.variants[1].fields[0] == *element
        {
            return Ok(PlanType::Enum(carrier_index(plan_index(index)), carrier.name.clone()));
        }
    }
    Err("unsupported Body IR consuming iteration without retained Option output".into())
}

/// Declare the concrete iterator Self and its checked Option result without reading the cursor.
pub(crate) fn list_iterator_next(
    leaf: &ListLeaf,
    depth: i64,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    Ok(ExternalFunction {
        loan_contract: Default::default(),
        path: "core::iter::Iterator::next".into(),
        type_arguments: vec![PlanType::ListIntoIter(leaf.clone(), depth)],
        parameters: vec![PlanType::ListIntoIterMutRef(leaf.clone(), depth)],
        return_type: iterator_poll_type(intrinsics, &list_element(leaf, depth))?,
        span: span.clone(),
    })
}

/// Move one Some payload into the loop item, or take its existing exit on None; unvisited entries stay owned.
pub fn owned_iterator_next(
    builder: &mut Builder,
    receiver: &Place,
    target: &Place,
    span: &SourceSpan,
) -> Result<(), String> {
    // ---- Cursor and item contract ----
    let cursor = place_type(&builder.locals, receiver);
    let (element, declaration) = match &cursor {
        PlanType::ListIntoIter(leaf, depth) => (
            list_element(leaf, *depth),
            list_iterator_next(leaf, *depth, &builder.intrinsics, span)?,
        ),
        ty => {
            let (key, _) = dictionary_arguments(ty).ok_or("unsupported consuming poll receiver")?;
            let element = key.clone();
            let declaration = ExternalFunction {
                loan_contract: Default::default(),
                path: "core::iter::Iterator::next".into(),
                type_arguments: vec![cursor.clone()],
                parameters: vec![PlanType::ScalarMutRef(vec![cursor.clone()])],
                return_type: iterator_poll_type(&builder.intrinsics, &element)?,
                span: span.clone(),
            };
            (element, declaration)
        }
    };
    if place_type(&builder.locals, target) != element {
        return Err("unsupported Body IR consuming iteration item layout".into());
    }

    // ---- Poll before handing on an item ----
    let reference = temporary(builder, declaration.parameters[0].clone(), span);
    builder.emit(plan_assign(
        reference.clone(),
        RvalueKind::MutBorrow(receiver.clone()),
        span,
    ));
    let poll = temporary(builder, declaration.return_type.clone(), span);
    iterator_call(
        builder,
        declaration,
        vec![read_place(reference, true, span)],
        poll.clone(),
    )?;
    builder.owned.push(poll.local);
    let raw = temporary(builder, PlanType::EnumTag, span);
    let tag = temporary(builder, PlanType::Int, span);
    builder.emit(plan_assign(raw.clone(), RvalueKind::Discriminant(poll.clone()), span));
    builder.emit(plan_assign(
        tag.clone(),
        RvalueKind::TagToInt(read_place(raw, false, span)),
        span,
    ));
    let available = temporary(builder, PlanType::Bool, span);
    let one = literal(Constant::Int(1), span);
    builder.emit(plan_assign(
        available.clone(),
        RvalueKind::Binary(BinaryOp::Equal, read_place(tag, false, span), one),
        span,
    ));
    let exhausted = builder.new_block(span);
    let selected = builder.new_block(span);
    // The selected branch resumes from the owners live before the exhausted branch drops its poll.
    let owners = builder.owned.clone();
    builder.finish(
        TerminatorKind::SwitchBool(read_place(available, false, span), exhausted, selected),
        span,
    );
    builder.select(exhausted);
    drop_owned(builder, poll.local, span);
    if !builder.loop_owners.last().is_some_and(|incoming| {
        incoming.fixed.len() + incoming.carried.len() == builder.owned.len()
            && builder.owned.iter().all(|owner| incoming.contains(owner))
    }) {
        return Err("unsupported Body IR consuming poll with initialized loop-local owners".into());
    }
    exhaust_loop(builder, span);

    // ---- Transfer the selected payload ----
    builder.select(selected);
    builder.owned = owners;
    drop_owned(builder, target.local, span);
    let payload = Place {
        local: poll.local,
        projection: Projection::VariantField(1, 0, element),
        span: span.clone(),
    };
    builder.emit(plan_assign(
        target.clone(),
        RvalueKind::Use(read_place(payload, true, span)),
        span,
    ));
    // Some's payload has moved; its empty shell cannot be dropped. The iterator stays owned until the common loop exit.
    forget_owned(builder, poll.local);
    builder.owned.push(target.local);
    Ok(())
}

//! Consume checker-selected list items through the standard concrete Vec iterator, without Clone or eager polling.

use incan_mir_plan_native::{
    BinaryOp, Carrier, Constant, EnumDeclaration, ExternalFunction, ListLeaf, Operand, Place, PlanType, Projection,
    RvalueKind, SourceSpan, TerminatorKind, assign as plan_assign, carrier_index,
};

use crate::frame::{Builder, drop_owned, exhaust_loop, forget_owned, literal, place_type, read_place, temporary};
use crate::lists::list_element;
use crate::plan_indices::plan_index;

/// Identify owned state; the mutable polling view never enters the drop ledger.
pub fn is_owned_list_iterator(ty: &PlanType) -> bool {
    matches!(ty, PlanType::ListIntoIter(..))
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

/// Move an owned checked list into IntoIter; a caller-owned reference remains refused rather than cloned.
pub fn initialize_owned_list_iterator(
    builder: &mut Builder,
    target: &Place,
    source: &Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let target_type = place_type(&builder.locals, target);
    let PlanType::ListIntoIter(leaf, depth) = &target_type else {
        return Err("unsupported Body IR consuming list iterator destination".into());
    };
    let source_type = PlanType::List(leaf.clone(), *depth);
    if source.projection != Projection::Whole || place_type(&builder.locals, source) != source_type {
        return Err("unsupported Body IR consuming iteration of a borrowed or projected list".into());
    }
    iterator_call(
        builder,
        list_iterator_start(leaf, *depth, span),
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

/// Move one Some payload into the loop item, or take its existing exit on None; remaining items stay owned.
pub fn owned_list_next(
    builder: &mut Builder,
    receiver: &Place,
    target: &Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let PlanType::ListIntoIter(leaf, depth) = place_type(&builder.locals, receiver) else {
        return Err("unsupported Body IR consuming list poll receiver".into());
    };
    let element = list_element(&leaf, depth);
    if place_type(&builder.locals, target) != element {
        return Err("unsupported Body IR consuming iteration item layout".into());
    }
    let declaration = list_iterator_next(&leaf, depth, &builder.intrinsics, span)?;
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

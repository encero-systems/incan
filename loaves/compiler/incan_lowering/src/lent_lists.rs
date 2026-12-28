//! The one carrier of a list a lazy reader reads in place.
//!
//! `.iter()` over a list place, a generator's first source over a list place it does not take, and a later `for`
//! clause over a list of the enclosing frame read the list where it lives (generators.md: no whole-list snapshot).
//! Each one lends the list's elements as a slice view and hands its address, `*const [T]`, to
//! `incan_std_primitives::iter::lent_list`, which reads the list in place as the generator is polled. The address is
//! of the list's elements, so a later clause's step environment holds it as a plain copyable value with no lifetime of
//! its own. The checker keeps the list unchanged, unmoved and alive while the reader is in use: its retained loan
//! refuses a change or a transfer, last-use liveness keeps a read of the list a copy while a reader of it is live, and
//! a reader still holding the loan cannot leave the list's body.

use incan_mir_plan_native::{
    ExternalFunction, ListLeaf, Operand, OperandKind, Place, PlanType, Projection, RvalueKind, SourceSpan,
    assign as plan_assign,
};

use crate::frame::{Builder, read_place, temporary};
use crate::lists::{list_element, list_type_for_element};
use crate::operand_borrows::list_slice_view;

/// The carrier of a list lent in place: the address of its elements.
pub(crate) fn lent_list_type(element: &PlanType) -> PlanType {
    PlanType::RawPointer(false, vec![PlanType::NativeSlice(vec![element.clone()])])
}

/// The element type of a lent list's carrier, or nothing for any other type.
pub(crate) fn lent_list_element(ty: &PlanType) -> Option<&PlanType> {
    let PlanType::RawPointer(false, pointee) = ty else {
        return None;
    };
    match pointee.as_slice() {
        [PlanType::NativeSlice(elements)] => match elements.as_slice() {
            [element] => Some(element),
            _ => None,
        },
        _ => None,
    }
}

/// Lend a list through its carrier: view a checked loan of the list as its elements' slice and take that slice's
/// address. The result is a copyable operand that a later clause's environment holds.
pub(crate) fn lend_list(
    builder: &mut Builder,
    reference: Operand,
    leaf: &ListLeaf,
    depth: i64,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let element = list_element(leaf, depth);
    let view = list_slice_view(builder, reference, std::slice::from_ref(&element), false, span)?;
    let (OperandKind::Copy(source) | OperandKind::Move(source)) = view.kind else {
        return Err("invalid Body IR lent list slice view".into());
    };
    let elements = Place {
        local: source.local,
        projection: Projection::Deref(PlanType::NativeSlice(vec![element.clone()])),
        span: span.clone(),
    };
    let pointer = temporary(builder, lent_list_type(&element), span);
    builder.emit(plan_assign(
        pointer.clone(),
        RvalueKind::RawAddressOf(elements, false),
        span,
    ));
    Ok(read_place(pointer, false, span))
}

/// Construct the lazy cursor that reads a lent list in place, into `output`.
pub(crate) fn lent_list_generator(
    builder: &mut Builder,
    pointer: Operand,
    element: &PlanType,
    output: &Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let PlanType::List(leaf, depth) = list_type_for_element(element)? else {
        return Err("invalid Body IR lent list element".into());
    };
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path: incan_mir_plan_native::plan::LENT_LIST_PATH.into(),
        type_arguments: vec![element.clone()],
        parameters: vec![lent_list_type(element)],
        return_type: PlanType::Generator(leaf, depth - 1),
        span: span.clone(),
    };
    // SAFETY: the checker retains the source list's shared loan through this cursor's last use, preventing mutation,
    // reallocation and escape beyond the source's lifetime.
    builder
        .claim_declared(declaration, span)?
        .emit_result(builder, vec![pointer], output.clone(), span)
}

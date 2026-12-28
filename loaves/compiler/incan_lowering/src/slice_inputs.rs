//! Read-only list inputs lent as native slices.
//!
//! A declared callable's immutable `list[T]` parameter is lent as the slice `&[T]`, the most efficient shared form:
//! a caller lends a slice of the list it holds, and a native caller needs no vector to call it. Reads that have a
//! slice route read the view in place: length, indexing, slicing, iteration, membership, `count` and `index`, equality,
//! `join` and lending it on to another slice input. An owned use copies the view into a fresh vector at that operation,
//! as an owned use of a lent vector copied it before. Any other list construct reads an owned copy taken at that
//! construct ([`slice_snapshot`]). Callable values keep their vector inputs; a function item reaches one through a
//! forwarder that lends each vector's slice view ([`vector_input_item`]).

use incan_lang::lang::surface::list_methods::ListMethodId;
use incan_mir_plan_native::{
    Callee, CalleeKind, ExternalFunction, Function, ListLeaf, Local, Operand, Parameter, Place, PlanType, Projection,
    RvalueKind, SourceSpan, TerminatorKind, Unwind, assign, block, place,
};
use incan_semantics_core::IncanInputAccess;
use incan_semantics_core::body_ir::{ArgumentElement, BinOp, Operand as SourceOperand, Place as SourcePlace};

use crate::call_arguments::call_argument_operand;
use crate::checked_values::scalar_place;
use crate::frame::{Builder, place_type, read_place, temporary, value_type};
use crate::layout_types::shared_receiver_type;
use crate::list_methods::call_destination;
use crate::list_values::list_borrow;
use crate::lists::{list_element, list_shape, list_type_for_element, require_list_shape};
use crate::operand_borrows::list_slice_view;
use crate::operators::comparison_trait_path;
use crate::plan_indices::plan_index;

/// The element carrier of a shared native slice view, when `ty` is one.
pub fn slice_element(ty: &PlanType) -> Option<PlanType> {
    match ty {
        PlanType::SliceRef(elements) => match elements.as_slice() {
            [element] => Some(element.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// The frame slot of an immutable list input: the slice view of the list its caller lends, in place of a reference to
/// the caller's vector. Byte strings keep their vector reference, whose byte operations read a vector.
pub fn read_only_list_slot(stored: PlanType) -> PlanType {
    match stored {
        PlanType::ListRef(leaf, depth) if !(leaf == ListLeaf::U8 && depth == 1) => {
            PlanType::SliceRef(vec![list_element(&leaf, depth)])
        }
        other => other,
    }
}

/// The list layout of a list carrier, or of the list whose elements a slice view lends.
pub fn viewed_list_shape(ty: &PlanType) -> Option<(ListLeaf, i64)> {
    match slice_element(ty) {
        Some(element) => list_shape(&list_type_for_element(&element).ok()?),
        None => list_shape(ty),
    }
}

/// The list layout a construct without a slice route reads: a list carrier's own, or for a lent slice the layout of the
/// copy that construct takes ([`slice_snapshot`]); otherwise the construct's `refusal`.
pub fn require_viewed_list_shape(ty: &PlanType, refusal: &str) -> Result<(ListLeaf, i64), String> {
    viewed_list_shape(ty).ok_or_else(|| refusal.to_owned())
}

/// The slice view a place of this type holds, with its element, when it is a lent slice input.
pub fn slice_view(builder: &Builder, place: &Place, span: &SourceSpan) -> Option<(Operand, PlanType)> {
    let element = slice_element(&place_type(&builder.locals, place))?;
    Some((read_place(place.clone(), false, span), element))
}

/// The shared slice view of a list place or a lent slice: a vector is lent and viewed as its slice without copying.
pub fn shared_list_view(builder: &mut Builder, place: Place, span: &SourceSpan) -> Result<(Operand, PlanType), String> {
    if let Some(view) = slice_view(builder, &place, span) {
        return Ok(view);
    }
    let (leaf, depth) = require_list_shape(
        &place_type(&builder.locals, &place),
        "unsupported Body IR non-list view",
    )?;
    let element = list_element(&leaf, depth);
    let reference = list_borrow(builder, place, false, span)?;
    let view = list_slice_view(builder, reference, std::slice::from_ref(&element), false, span)?;
    Ok((view, element))
}

/// Compare two list or slice views lexicographically through the slice's comparison trait, as vectors do.
pub fn slice_comparison(
    builder: &mut Builder,
    left: Place,
    right: Place,
    operator: BinOp,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let (left_view, element) = shared_list_view(builder, left, span)?;
    let (right_view, other) = shared_list_view(builder, right, span)?;
    if element != other {
        return Err("unsupported Body IR collection equality across different layouts".into());
    }
    let output = temporary(builder, PlanType::Bool, span);
    builder
        .claim_declared(slice_comparison_declaration(operator, element, span), span)?
        .emit_result(builder, vec![left_view, right_view], output.clone(), span)?;
    Ok(read_place(output, false, span))
}

/// Declare both lifetime-bearing views of the same selected element type.
pub(crate) fn slice_comparison_declaration(operator: BinOp, element: PlanType, span: &SourceSpan) -> ExternalFunction {
    let slice = PlanType::NativeSlice(vec![element.clone()]);
    let view = PlanType::SliceRef(vec![element]);
    ExternalFunction {
        loan_contract: Default::default(),
        path: comparison_trait_path(operator).into(),
        type_arguments: vec![slice.clone(), slice],
        parameters: vec![view.clone(), view],
        return_type: PlanType::Bool,
        span: span.clone(),
    }
}

/// The frame place argument `index` reads when it reads a whole lent slice, found before any other route evaluates
/// the argument; `slice_view` reads its view.
pub fn slice_argument(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    index: usize,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    let Some(SourceOperand::Place(read)) = arguments.get(index).and_then(ArgumentElement::as_one) else {
        return Ok(None);
    };
    if !read.place.projection.is_empty() || read.place.global().is_some() {
        return Ok(None);
    }
    let place = scalar_place(builder, &read.place, span)?;
    Ok(slice_element(&place_type(&builder.locals, &place)).map(|_| place))
}

/// Measure a slice view through the native slice length, converted to the checked `int` a list length is. A slice
/// never holds more than `isize::MAX` elements, so the conversion cannot change the value.
pub fn slice_length(
    builder: &mut Builder,
    view: Operand,
    element: &PlanType,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    emit_slice_length(builder, view, slice_length_declaration(element, span), output, span)
}

/// Read the declared native length and convert the result to the checked source integer.
pub(crate) fn emit_slice_length(
    builder: &mut Builder,
    view: Operand,
    declaration: ExternalFunction,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let count = temporary(builder, PlanType::USize, span);
    builder
        .claim_declared(declaration, span)?
        .emit_result(builder, vec![view], count.clone(), span)?;
    builder.emit(assign(
        output,
        RvalueKind::NumericCast(read_place(count, false, span), PlanType::USize, PlanType::Int),
        span,
    ));
    Ok(())
}

/// Declare the native slice length before any operand is evaluated.
pub(crate) fn slice_length_declaration(
    element: &PlanType,
    span: &SourceSpan,
) -> incan_mir_plan_native::ExternalFunction {
    incan_mir_plan_native::ExternalFunction {
        loan_contract: incan_mir_plan_native::ExternalLoanContract {
            container_payloads: vec![0],
            result_source: None,
        },
        path: "[]::len".into(),
        type_arguments: vec![element.clone()],
        parameters: vec![PlanType::SliceRef(vec![element.clone()])],
        return_type: PlanType::USize,
        span: span.clone(),
    }
}

/// Lend element `index` of a slice view through the runtime's checked signed-index accessor, which keeps a list's
/// negative-index and bounds behavior. The result names the element behind the returned shared reference.
pub fn slice_element_place(
    builder: &mut Builder,
    view: Operand,
    element: &PlanType,
    index: Operand,
    span: &SourceSpan,
) -> Result<Place, String> {
    let declaration = slice_element_declaration(element, span)?;
    let output = temporary(builder, declaration.return_type.clone(), span);
    builder
        .claim_declared(declaration, span)?
        .emit_result(builder, vec![view, index], output.clone(), span)?;
    Ok(Place {
        local: output.local,
        projection: Projection::Deref(element.clone()),
        span: span.clone(),
    })
}

/// Declare the checked signed-index accessor and the exact lifetime-bearing element reference.
pub(crate) fn slice_element_declaration(
    element: &PlanType,
    span: &SourceSpan,
) -> Result<incan_mir_plan_native::ExternalFunction, String> {
    Ok(incan_mir_plan_native::ExternalFunction {
        loan_contract: incan_mir_plan_native::ExternalLoanContract {
            container_payloads: vec![0],
            result_source: Some(0),
        },
        path: "incan_std_primitives::collections::list_get".into(),
        type_arguments: vec![element.clone()],
        parameters: vec![PlanType::SliceRef(vec![element.clone()]), PlanType::Int],
        return_type: shared_receiver_type(element.clone())?,
        span: span.clone(),
    })
}

/// Copy a slice view into a fresh owned vector, the value an owned use of the input carries and the storage a list
/// construct without a slice route reads. The copy joins the frame's owners, so it is dropped with them unless its
/// consumer takes it.
pub fn slice_snapshot(
    builder: &mut Builder,
    view: Operand,
    element: &PlanType,
    span: &SourceSpan,
) -> Result<Place, String> {
    let output = temporary(builder, list_type_for_element(element)?, span);
    copy_slice(builder, view, element, output.clone(), span)?;
    Ok(output)
}

/// Native slice copy. The result requires Clone for the checked element type.
pub(crate) const COPY_SLICE_PATH: &str = "[]::to_vec";

/// Copy a slice view's elements into `output`, which owns the new vector afterwards.
pub fn copy_slice(
    builder: &mut Builder,
    view: Operand,
    element: &PlanType,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    builder
        .claim_declared(slice_copy_declaration(element, span)?, span)?
        .emit_result(builder, vec![view], output, span)
}

/// Declare the actual owned vector created when a checked slice escapes its shared borrow.
pub(crate) fn slice_copy_declaration(element: &PlanType, span: &SourceSpan) -> Result<ExternalFunction, String> {
    Ok(ExternalFunction {
        loan_contract: incan_mir_plan_native::ExternalLoanContract {
            container_payloads: vec![0],
            result_source: None,
        },
        path: "[]::to_vec".into(),
        type_arguments: vec![element.clone()],
        parameters: vec![PlanType::SliceRef(vec![element.clone()])],
        return_type: list_type_for_element(element)?,
        span: span.clone(),
    })
}

/// Lower a read-only list method on a lent slice: a copy, the length, or a count or position of a value, through the
/// same signed-index and equality helpers the vector methods call.
pub fn lower_slice_method(
    builder: &mut Builder,
    method: ListMethodId,
    receiver: Place,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let Some((_, element)) = slice_view(builder, &receiver, span) else {
        return Err("invalid Body IR slice method receiver".into());
    };
    let declaration = declare_slice_method(method, arguments.len(), &element, span)?.ok_or_else(|| {
        format!(
            "unsupported Body IR list Method {method:?} on a shared list parameter in {}",
            builder.name
        )
    })?;
    lower_declared_slice_method(builder, method, receiver, arguments, destination, span, declaration)
}

/// Emit a lent-vector operation using the already declared ABI shared with native preparation.
pub(crate) fn lower_declared_slice_method(
    builder: &mut Builder,
    method: ListMethodId,
    receiver: Place,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
    declaration: ExternalFunction,
) -> Result<(), String> {
    let Some((view, _)) = slice_view(builder, &receiver, span) else {
        return Err("invalid Body IR slice method receiver".into());
    };
    match (method, arguments.len()) {
        (ListMethodId::Clone, 1) => {
            let output = call_destination(builder, destination, declaration.return_type.clone(), span)?;
            builder
                .claim_declared(declaration, span)?
                .emit_result(builder, vec![view], output, span)
        }
        (ListMethodId::Count, 1) => {
            let output = call_destination(builder, destination, PlanType::Int, span)?;
            let count = temporary(builder, declaration.return_type.clone(), span);
            builder
                .claim_declared(declaration, span)?
                .emit_result(builder, vec![view], count.clone(), span)?;
            builder.emit(assign(
                output,
                RvalueKind::NumericCast(read_place(count, false, span), PlanType::USize, PlanType::Int),
                span,
            ));
            Ok(())
        }
        (ListMethodId::Count | ListMethodId::Index, 2) => {
            let Some(value) = arguments[1].as_one() else {
                return Err("unsupported Body IR list method spread argument".into());
            };
            let needle = call_argument_operand(
                builder,
                value,
                &declaration.parameters[1],
                span,
                false,
                IncanInputAccess::Inferred,
            )?;
            let output = call_destination(builder, destination, declaration.return_type.clone(), span)?;
            builder
                .claim_declared(declaration, span)?
                .emit_result(builder, vec![view, needle], output, span)
        }
        _ => Err(format!(
            "unsupported Body IR list Method {method:?} on a shared list parameter in {}",
            builder.name
        )),
    }
}

/// Declare the method that reads or copies a checked lent slice.
pub(crate) fn declare_slice_method(
    method: ListMethodId,
    arity: usize,
    element: &PlanType,
    span: &SourceSpan,
) -> Result<Option<ExternalFunction>, String> {
    let operation = match (method, arity) {
        (ListMethodId::Clone, 1) => return slice_copy_declaration(element, span).map(Some),
        (ListMethodId::Count, 1) => return Ok(Some(slice_length_declaration(element, span))),
        (ListMethodId::Count, 2) => "incan_std_primitives::collections::list_count",
        (ListMethodId::Index, 2) => "incan_std_primitives::collections::list_index",
        _ => return Ok(None),
    };
    Ok(Some(ExternalFunction {
        loan_contract: incan_mir_plan_native::ExternalLoanContract {
            container_payloads: vec![0],
            result_source: None,
        },
        path: operation.into(),
        type_arguments: vec![element.clone()],
        parameters: vec![
            PlanType::SliceRef(vec![element.clone()]),
            shared_receiver_type(element.clone())?,
        ],
        return_type: PlanType::Int,
        span: span.clone(),
    }))
}

/// Adapt a function item whose frame lends slices or takes collections owned to a function-pointer signature that
/// lends them.
///
/// A callable value's inputs keep their collection loans, while a declared frame lends a read-only list as a slice and
/// takes a collection its body consumes by value. When `value` is such an item and `pointer` differs from its signature
/// only there, this returns the item of a forwarder that takes the pointer's inputs, passes each vector's slice view
/// or a copy of each consumed collection to the frame and returns its result. Any other value is returned unchanged
/// for the ordinary callable route.
pub fn vector_input_item(
    builder: &mut Builder,
    value: Operand,
    pointer: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let (PlanType::FunctionItem(item, lent), PlanType::FunctionPointer(wanted)) =
        (value_type(builder, &value)?, pointer)
    else {
        return Ok(value);
    };
    if lent == *wanted || lent.len() != wanted.len() || lent.last() != wanted.last() {
        return Ok(value);
    }
    let inputs = lent.len() - 1;
    for (slot, vector) in lent.iter().zip(wanted).take(inputs) {
        let viewed = slice_element(slot).is_some_and(
            |element| matches!(vector, PlanType::ListRef(leaf, depth) if list_element(leaf, *depth) == element),
        );
        if slot != vector && !viewed && !copied_input(slot, vector) {
            return Ok(value);
        }
    }
    let name = format!("__incan_vector_inputs_{}{}", builder.name, builder.helper_site_suffix());
    let forwarder = vector_input_forwarder(builder, &name, &item, &lent, wanted, span)?;
    builder.synthesized.push(forwarder);
    let held = temporary(builder, PlanType::FunctionItem(name.clone(), wanted.clone()), span);
    let callee = Callee {
        kind: CalleeKind::Planned(name),
        span: span.clone(),
    };
    builder.emit(assign(held.clone(), RvalueKind::FunctionItem(callee), span));
    Ok(read_place(held, false, span))
}

/// Whether a frame's owned collection `slot` receives a copy of the collection a callable value lends as `vector`.
fn copied_input(slot: &PlanType, vector: &PlanType) -> bool {
    match (slot, vector) {
        (PlanType::List(leaf, depth), PlanType::ListRef(lent, lent_depth)) => leaf == lent && depth == lent_depth,
        (PlanType::Set(_) | PlanType::Dict(..), _) => crate::collections::collection_reference(slot, false) == *vector,
        _ => false,
    }
}

/// The native copy that gives an owned collection slot its value from the loan a callable value passes.
fn input_copy(slot: &PlanType, vector: &PlanType, span: &SourceSpan) -> Result<ExternalFunction, String> {
    match slot {
        PlanType::List(leaf, depth) => Ok(crate::list_values::clone_list_declaration(leaf.clone(), *depth, span)),
        _ => crate::collections::collection_declaration(slot, "clone", vec![vector.clone()], slot.clone(), span),
    }
}

/// Build the forwarder `vector_input_item` names: one block per slice view taken with `AsRef` or copy of a consumed
/// collection, then the item call.
fn vector_input_forwarder(
    builder: &mut Builder,
    name: &str,
    item: &str,
    lent: &[PlanType],
    wanted: &[PlanType],
    span: &SourceSpan,
) -> Result<Function, String> {
    let inputs = lent.len() - 1;
    let mut locals = vec![Local {
        ty: wanted[inputs].clone(),
        span: span.clone(),
    }];
    let mut parameters = Vec::with_capacity(inputs);
    for (index, ty) in wanted.iter().take(inputs).enumerate() {
        parameters.push(Parameter {
            name: format!("__incan_argument_{index}"),
            ty: ty.clone(),
            span: span.clone(),
        });
        locals.push(Local {
            ty: ty.clone(),
            span: span.clone(),
        });
    }
    let mut blocks = Vec::new();
    let mut operands = Vec::with_capacity(inputs);
    for (index, (slot, vector)) in lent.iter().zip(wanted).take(inputs).enumerate() {
        let argument = read_place(place(plan_index(index) + 1, span), slot == vector, span);
        if slot != vector && copied_input(slot, vector) {
            let copy = place(plan_index(locals.len()), span);
            locals.push(Local {
                ty: slot.clone(),
                span: span.clone(),
            });
            let declaration = input_copy(slot, vector, span)?;
            let callee = Callee {
                kind: builder.claim_declared(declaration, span)?.callee(builder),
                span: span.clone(),
            };
            let next = plan_index(blocks.len()) + 1;
            let call = TerminatorKind::Call(callee, vec![argument], copy.clone(), next, Unwind::Continue);
            blocks.push(block(Vec::new(), call, span));
            operands.push(read_place(copy, true, span));
            continue;
        }
        let (Some(element), PlanType::ListRef(leaf, depth)) = (slice_element(slot), vector) else {
            operands.push(argument);
            continue;
        };
        let view = place(plan_index(locals.len()), span);
        locals.push(Local {
            ty: slot.clone(),
            span: span.clone(),
        });
        let declaration = ExternalFunction {
            loan_contract: Default::default(),
            path: "core::convert::AsRef::as_ref".into(),
            type_arguments: vec![
                PlanType::List(leaf.clone(), *depth),
                PlanType::NativeSlice(vec![element]),
            ],
            parameters: vec![vector.clone()],
            return_type: slot.clone(),
            span: span.clone(),
        };
        let next = plan_index(blocks.len()) + 1;
        let callee = Callee {
            kind: builder.claim_declared(declaration, span)?.callee(builder),
            span: span.clone(),
        };
        let call = TerminatorKind::Call(callee, vec![argument], view.clone(), next, Unwind::Continue);
        blocks.push(block(Vec::new(), call, span));
        operands.push(read_place(view, false, span));
    }
    let returned = plan_index(blocks.len()) + 1;
    let declaration = crate::function_items::item_declaration(builder, item, wanted, span);
    let callee = Callee {
        kind: crate::function_items::item_callee(builder, item, declaration, span)?,
        span: span.clone(),
    };
    let call = TerminatorKind::Call(callee, operands, place(0, span), returned, Unwind::Continue);
    blocks.push(block(Vec::new(), call, span));
    blocks.push(block(Vec::new(), TerminatorKind::Return, span));
    Ok(Function::new(
        name.to_owned(),
        parameters,
        wanted[inputs].clone(),
        locals,
        blocks,
        span.clone(),
    ))
}

/// Copy the slice input a place holds, when it holds one; any other place is returned unchanged for its own route.
pub fn snapshot_slice_place(builder: &mut Builder, place: Place, span: &SourceSpan) -> Result<Place, String> {
    match slice_view(builder, &place, span) {
        Some((view, element)) => slice_snapshot(builder, view, &element, span),
        None => Ok(place),
    }
}

#[cfg(test)]
mod tests {
    use super::{ListLeaf, PlanType, list_element, list_shape, list_type_for_element, read_only_list_slot};

    /// An immutable list slot lends a slice of its elements; nested lists keep their inner vectors, and byte strings
    /// and exclusive or owned storage keep their carriers.
    #[test]
    fn read_only_list_slots_lend_slices() {
        assert!(read_only_list_slot(PlanType::ListRef(ListLeaf::Int, 1)) == PlanType::SliceRef(vec![PlanType::Int]));
        assert!(
            read_only_list_slot(PlanType::ListRef(ListLeaf::Str, 2))
                == PlanType::SliceRef(vec![PlanType::List(ListLeaf::Str, 1)])
        );
        assert!(read_only_list_slot(PlanType::ListRef(ListLeaf::U8, 1)) == PlanType::ListRef(ListLeaf::U8, 1));
        assert!(read_only_list_slot(PlanType::ListMutRef(ListLeaf::Int, 1)) == PlanType::ListMutRef(ListLeaf::Int, 1));
        assert!(read_only_list_slot(PlanType::List(ListLeaf::Int, 1)) == PlanType::List(ListLeaf::Int, 1));
        assert!(read_only_list_slot(PlanType::StringRef) == PlanType::StringRef);
    }

    /// A slice element maps back to exactly the list layout that lent it.
    #[test]
    fn slice_elements_recover_their_list_layout() -> Result<(), String> {
        for list in [
            PlanType::List(ListLeaf::Int, 1),
            PlanType::List(ListLeaf::Str, 1),
            PlanType::List(ListLeaf::Model(0, "Point".into()), 1),
            PlanType::List(ListLeaf::Float, 3),
        ] {
            let Some((leaf, depth)) = list_shape(&list) else {
                return Err("a list has a list shape".into());
            };
            assert!(list_type_for_element(&list_element(&leaf, depth))? == list);
        }
        Ok(())
    }
}

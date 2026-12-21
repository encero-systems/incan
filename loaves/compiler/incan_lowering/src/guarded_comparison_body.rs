//! Compare a static place with a lent operand while the static's guard is held.

use incan_mir_plan_native::{
    ExternalFunction, Operand, Place, PlanType, RvalueKind, SourceSpan, assign as plan_assign,
};
use incan_semantics_core::body_ir::BinOp;

use crate::equality::collection_equality_declaration;
use crate::frame::{Builder, place_type, read_place, temporary};
use crate::lists::{list_element, require_list_shape};
use crate::operators::{
    binary_operator, enum_comparison_declaration, enum_comparison_tag, negated_result, tuple_comparison_declaration,
    tuple_comparison_layout,
};
use crate::slice_inputs::slice_comparison_declaration;
use crate::strings::CheckedTextHelper;

/// Compare two places, one of them the observed static's `selected` value, without moving or cloning either one.
pub(crate) fn emit(
    builder: &mut Builder,
    operator: BinOp,
    selected: &PlanType,
    places: [Place; 2],
    span: &SourceSpan,
) -> Result<Operand, String> {
    if *selected == PlanType::String {
        let helper = CheckedTextHelper::for_comparison(operator)
            .ok_or("checked static text comparison has no runtime operation")?;
        return compare_borrowed(builder, helper.declare(span), false, places, span);
    }
    if matches!(selected, PlanType::Enum(..)) {
        let declared = enum_comparison_declaration(&builder.program, &builder.intrinsics, selected, operator, span)?;
        return match declared {
            Some((declaration, negate)) => compare_borrowed(builder, declaration, negate, places, span),
            None => compare_tags(builder, operator, places, span),
        };
    }
    if let Some((owned, reference)) = tuple_comparison_layout(selected) {
        let declaration = tuple_comparison_declaration(owned, reference, operator, span);
        return compare_borrowed(builder, declaration, operator == BinOp::Ne, places, span);
    }
    let sliced = places
        .iter()
        .any(|place| matches!(place_type(&builder.locals, place), PlanType::SliceRef(_)));
    if matches!(operator, BinOp::Eq | BinOp::Ne) && !sliced {
        let declaration = collection_equality_declaration(selected, operator == BinOp::Ne, span)?;
        return compare_borrowed(builder, declaration, false, places, span);
    }
    compare_slices(builder, operator, selected, places, span)
}

/// Compare the discriminants of two fieldless enum values.
fn compare_tags(
    builder: &mut Builder,
    operator: BinOp,
    [left, right]: [Place; 2],
    span: &SourceSpan,
) -> Result<Operand, String> {
    let left = enum_comparison_tag(builder, &left, span);
    let right = enum_comparison_tag(builder, &right, span);
    let result = temporary(builder, PlanType::Bool, span);
    let comparison = RvalueKind::Binary(
        binary_operator(operator)?,
        read_place(left, false, span),
        read_place(right, false, span),
    );
    builder.emit(plan_assign(result.clone(), comparison, span));
    Ok(read_place(result, false, span))
}

/// Call the comparison on a loan of each place in the reference type it declares.
fn compare_borrowed(
    builder: &mut Builder,
    declaration: ExternalFunction,
    negate: bool,
    places: [Place; 2],
    span: &SourceSpan,
) -> Result<Operand, String> {
    let operands = places
        .into_iter()
        .zip(&declaration.parameters)
        .map(|(place, reference)| borrow(builder, place, reference, span))
        .collect();
    let result = temporary(builder, PlanType::Bool, span);
    builder
        .claim_declared(declaration, span)?
        .emit_result(builder, operands, result.clone(), span)?;
    if negate {
        Ok(negated_result(builder, result, span))
    } else {
        Ok(read_place(result, false, span))
    }
}

/// Compare two sequences through slices; a place that already holds a slice is passed as it is.
fn compare_slices(
    builder: &mut Builder,
    operator: BinOp,
    selected: &PlanType,
    places: [Place; 2],
    span: &SourceSpan,
) -> Result<Operand, String> {
    let (leaf, depth) = require_list_shape(selected, "guarded order needs a sequence carrier")?;
    let element = list_element(&leaf, depth);
    let vector = PlanType::ListRef(leaf, depth);
    let declaration = slice_comparison_declaration(operator, element.clone(), span);
    let operands = places
        .into_iter()
        .map(|place| {
            if matches!(place_type(&builder.locals, &place), PlanType::SliceRef(_)) {
                return Ok(read_place(place, false, span));
            }
            let loan = borrow(builder, place, &vector, span);
            crate::operand_borrows::list_slice_view(builder, loan, std::slice::from_ref(&element), false, span)
        })
        .collect::<Result<Vec<_>, String>>()?;
    let result = temporary(builder, PlanType::Bool, span);
    builder
        .claim_declared(declaration, span)?
        .emit_result(builder, operands, result.clone(), span)?;
    Ok(read_place(result, false, span))
}

/// Borrow a place in the reference type the comparison declares.
fn borrow(builder: &mut Builder, source: Place, reference: &PlanType, span: &SourceSpan) -> Operand {
    let loan = temporary(builder, reference.clone(), span);
    builder.emit(plan_assign(loan.clone(), RvalueKind::Borrow(source), span));
    read_place(loan, false, span)
}

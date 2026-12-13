//! Compare frozen and owned list elements through shared content views, without changing storage lifetimes.

use incan_mir_plan_native::{
    BinaryOp, Constant, ExternalFunction, ListLeaf, Operand, Place, PlanType, RvalueKind, SourceSpan, TerminatorKind,
    UnaryOp, assign as plan_assign,
};

use crate::builtins::emit_list_declaration;
use crate::calls::emit_instantiated_external;
use crate::element_borrows::shared_list_element;
use crate::frame::{Builder, literal, place_type, read_place, temporary};
use crate::list_values::list_borrow;
use crate::lists::{list_element, list_shape, require_list_shape};
use crate::operand_borrows::{list_slice_declaration, list_slice_view};
use crate::optional_text_equality::text_argument;

/// Recognize equal-depth lists whose terminal values are the same text or byte family.
pub fn supports_frozen_list_equality(left: &PlanType, right: &PlanType) -> bool {
    if left == right {
        return false;
    }
    let (Some((first, first_depth)), Some((second, second_depth))) = (list_shape(left), list_shape(right)) else {
        return false;
    };
    if first_depth == second_depth && first_depth > 0 {
        return matches!(
            (&first, &second),
            (ListLeaf::FrozenStr, ListLeaf::Str) | (ListLeaf::Str, ListLeaf::FrozenStr)
        );
    }
    (first == ListLeaf::FrozenBytes && second == ListLeaf::U8 && second_depth == first_depth + 1)
        || (first == ListLeaf::U8 && second == ListLeaf::FrozenBytes && first_depth == second_depth + 1)
}

/// Declare the borrowed accessors at each active list level and the single terminal content comparison.
pub(crate) fn declare_frozen_list_equality(
    mut elements: [PlanType; 2],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    while supports_frozen_list_equality(&elements[0], &elements[1]) {
        for owner in &mut elements {
            let (leaf, depth) = require_list_shape(owner, "invalid frozen list equality owner")?;
            let element = list_element(&leaf, depth);
            externals.push(crate::list_methods::list_length_declaration(leaf.clone(), depth, span));
            externals.push(list_slice_declaration(
                PlanType::ListRef(leaf, depth),
                std::slice::from_ref(&element),
                false,
                span,
            )?);
            externals.push(crate::slice_inputs::slice_element_declaration(&element, span)?);
            *owner = element;
        }
    }
    if elements.iter().all(is_text) {
        let parameters = elements.map(|element| {
            if element == PlanType::FrozenStr {
                element
            } else {
                PlanType::StringRef
            }
        });
        externals.push(text_equality_declaration(parameters, span));
    } else {
        externals.push(frozen_bytes_view_declaration(span));
        externals.push(list_slice_declaration(
            PlanType::ListRef(ListLeaf::U8, 1),
            &[PlanType::U8],
            false,
            span,
        )?);
        externals.push(byte_equality_declaration(span));
    }
    Ok(())
}

/// Identify the terminal text payloads that share the checked string comparison.
fn is_text(ty: &PlanType) -> bool {
    matches!(ty, PlanType::String | PlanType::FrozenStr)
}

/// Select generic string equality with the actual owned or frozen input loans.
fn text_equality_declaration(parameters: [PlanType; 2], span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        path: "incan_std_primitives::strings::str_eq".into(),
        type_arguments: parameters.to_vec(),
        parameters: parameters.into(),
        return_type: PlanType::Bool,
        span: span.clone(),
    }
}

/// Select byte-slice equality for either arrangement of the owned and frozen byte payloads.
fn byte_equality_declaration(span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        path: "core::cmp::PartialEq::eq".into(),
        type_arguments: vec![PlanType::NativeSlice(vec![PlanType::U8]); 2],
        parameters: vec![PlanType::SliceRef(vec![PlanType::U8]); 2],
        return_type: PlanType::Bool,
        span: span.clone(),
    }
}

/// Compare lengths and borrowed elements, stopping at the first mismatch and retaining both owners.
pub fn frozen_list_equality(
    builder: &mut Builder,
    left: Place,
    right: Place,
    negate: bool,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let output = compare_lists(builder, left, right, span)?;
    if !negate {
        return Ok(output);
    }
    let negated = temporary(builder, PlanType::Bool, span);
    builder.emit(plan_assign(
        negated.clone(),
        RvalueKind::Unary(UnaryOp::Not, output),
        span,
    ));
    Ok(read_place(negated, false, span))
}

/// Emit a length-checked loop; recursive list shapes repeat this borrowed comparison at each depth.
fn compare_lists(builder: &mut Builder, left: Place, right: Place, span: &SourceSpan) -> Result<Operand, String> {
    let output = temporary(builder, PlanType::Bool, span);
    let index = temporary(builder, PlanType::Int, span);
    builder.emit(plan_assign(
        output.clone(),
        RvalueKind::Use(literal(Constant::Bool(false), span)),
        span,
    ));
    builder.emit(plan_assign(
        index.clone(),
        RvalueKind::Use(literal(Constant::Int(0), span)),
        span,
    ));
    let left_length = list_length(builder, left.clone(), span)?;
    let right_length = list_length(builder, right.clone(), span)?;
    let condition = temporary(builder, PlanType::Bool, span);
    builder.emit(plan_assign(
        condition.clone(),
        RvalueKind::Binary(BinaryOp::Equal, left_length.clone(), right_length),
        span,
    ));
    let head = builder.new_block(span);
    let body = builder.new_block(span);
    let advance = builder.new_block(span);
    let equal = builder.new_block(span);
    let joined = builder.new_block(span);
    builder.finish(
        TerminatorKind::SwitchBool(read_place(condition.clone(), false, span), joined, head),
        span,
    );
    builder.select(head);
    builder.emit(plan_assign(
        condition.clone(),
        RvalueKind::Binary(BinaryOp::Equal, read_place(index.clone(), false, span), left_length),
        span,
    ));
    builder.finish(
        TerminatorKind::SwitchBool(read_place(condition, false, span), body, equal),
        span,
    );
    builder.select(body);
    let first = shared_list_element(builder, left, read_place(index.clone(), false, span), span)?;
    let second = shared_list_element(builder, right, read_place(index.clone(), false, span), span)?;
    let same = compare_elements(builder, first, second, span)?;
    builder.finish(TerminatorKind::SwitchBool(same, joined, advance), span);
    builder.select(advance);
    builder.emit(plan_assign(
        index.clone(),
        RvalueKind::Binary(
            BinaryOp::Add,
            read_place(index, false, span),
            literal(Constant::Int(1), span),
        ),
        span,
    ));
    builder.finish(TerminatorKind::Goto(head), span);
    builder.select(equal);
    builder.emit(plan_assign(
        output.clone(),
        RvalueKind::Use(literal(Constant::Bool(true), span)),
        span,
    ));
    builder.finish(TerminatorKind::Goto(joined), span);
    builder.select(joined);
    Ok(read_place(output, false, span))
}

/// Read an admitted list's length through its shared runtime loan.
fn list_length(builder: &mut Builder, value: Place, span: &SourceSpan) -> Result<Operand, String> {
    let (leaf, depth) = require_list_shape(
        &place_type(&builder.locals, &value),
        "invalid frozen list equality owner",
    )?;
    let reference = list_borrow(builder, value, false, span)?;
    let output = temporary(builder, PlanType::Int, span);
    emit_list_declaration(
        builder,
        crate::list_methods::list_length_declaration(leaf, depth, span),
        vec![reference],
        output.clone(),
        span,
    );
    Ok(read_place(output, false, span))
}

/// Compare a terminal text/bytes pair, or recurse while both sides still contain lists.
fn compare_elements(builder: &mut Builder, left: Place, right: Place, span: &SourceSpan) -> Result<Operand, String> {
    let left_type = place_type(&builder.locals, &left);
    let right_type = place_type(&builder.locals, &right);
    if supports_frozen_list_equality(&left_type, &right_type) {
        return compare_lists(builder, left, right, span);
    }
    let output = temporary(builder, PlanType::Bool, span);
    if is_text(&left_type) && is_text(&right_type) {
        let (first, first_type) = text_argument(builder, left, &left_type, span);
        let (second, second_type) = text_argument(builder, right, &right_type, span);
        emit_instantiated_external(
            builder,
            text_equality_declaration([first_type, second_type], span),
            vec![first, second],
            output.clone(),
        )?;
    } else {
        let first = bytes_view(builder, left, &left_type, span)?;
        let second = bytes_view(builder, right, &right_type, span)?;
        emit_instantiated_external(
            builder,
            byte_equality_declaration(span),
            vec![first, second],
            output.clone(),
        )?;
    }
    Ok(read_place(output, false, span))
}

/// Lend either a static frozen byte payload or owned byte vector as the same unsigned byte slice.
pub(super) fn bytes_view(
    builder: &mut Builder,
    value: Place,
    ty: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if *ty == PlanType::FrozenBytes {
        let declaration = frozen_bytes_view_declaration(span);
        let reference_type = PlanType::ScalarRef(vec![ty.clone()]);
        let reference = temporary(builder, reference_type.clone(), span);
        builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(value), span));
        let output = temporary(builder, PlanType::SliceRef(vec![PlanType::U8]), span);
        emit_instantiated_external(
            builder,
            declaration,
            vec![read_place(reference, false, span)],
            output.clone(),
        )?;
        return Ok(read_place(output, false, span));
    }
    if list_shape(ty) != Some((ListLeaf::U8, 1)) {
        return Err("invalid frozen list equality byte payload".into());
    }
    let reference = list_borrow(builder, value, false, span)?;
    list_slice_view(builder, reference, &[PlanType::U8], false, span)
}

/// Describe the static byte slice borrowed from the exact frozen wrapper.
pub(super) fn frozen_bytes_view_declaration(span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        path: "incan_std_primitives::frozen::FrozenBytes::as_slice".into(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::ScalarRef(vec![PlanType::FrozenBytes])],
        return_type: PlanType::SliceRef(vec![PlanType::U8]),
        span: span.clone(),
    }
}

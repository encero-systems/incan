//! Exact byte literal materialization through the legacy Vec[u8] representation, and the join, membership and
//! comparison of two bytes values.

use incan_mir_plan_native::{
    Constant, ExternalFunction, ListLeaf, Operand, Place, PlanType, RvalueKind, SourceSpan, assign as plan_assign,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, BinOp, Constant as SourceConstant, Operand as SourceOperand, Place as SourcePlace,
};

use crate::builtins::{APPEND_LIST, EMPTY_LIST, emit_list_declaration, list_declaration};
use crate::calls::instantiated_external_call;
use crate::frame::{Builder, literal, read_place, temporary};
use crate::list_methods::call_destination;
use crate::operand_borrows::{borrow_scalar_operand, borrow_slice_operand, emit_declared_slice_view};
use crate::operators::comparison_trait_path;
use crate::sequence_builtins::source_operand_type;

/// The runtime join of two byte slices into one buffer allocated at the joined length.
const CONCAT_BYTES: &str = "incan_native_runtime::concat_bytes";
/// The runtime test whether one byte slice occurs in another, reading both in place.
const CONTAINS_BYTES: &str = "incan_native_runtime::contains_bytes";
/// The negation of [`CONTAINS_BYTES`], a runtime function of its own as the helper is.
const NOT_CONTAINS_BYTES: &str = "incan_native_runtime::not_contains_bytes";
/// The runtime view of frozen bytes as the byte slice they hold, without copying them.
const FROZEN_BYTES_VIEW: &str = "incan_native_runtime::frozen_bytes_view";

/// Lower `a + b` on two checked bytes values, owned or frozen in any combination, as one runtime join.
///
/// Each operand is lent as a byte slice in place: owned bytes through the slice route every bytes read takes, frozen
/// bytes through a view of their static storage, and a byte literal through its materialized buffer. The join then
/// allocates the result once and copies each operand once. Refuses an arity other than two or a spread operand.
pub fn lower_bytes_concat(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let [ArgumentElement::One(left), ArgumentElement::One(right)] = arguments else {
        return Err("unsupported Body IR bytes_concat arguments".into());
    };
    let operands = vec![byte_slice(builder, left, span)?, byte_slice(builder, right, span)?];
    let slice = PlanType::SliceRef(vec![PlanType::U8]);
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path: CONCAT_BYTES.into(),
        type_arguments: Vec::new(),
        parameters: vec![slice.clone(), slice],
        return_type: PlanType::List(ListLeaf::U8, 1),
        span: span.clone(),
    };
    let output = call_destination(builder, destination, declaration.return_type.clone(), span)?;
    emit_list_declaration(builder, declaration, operands, output, span)
}

/// Lower `needle in haystack` (or `not in`, when `negate`) on two checked bytes values, owned or frozen in any
/// combination. The arguments arrive in the helper's `(haystack, needle)` order; each is lent as a byte slice in
/// place, so nothing is copied or allocated.
pub fn lower_bytes_contains(
    builder: &mut Builder,
    negate: bool,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let [ArgumentElement::One(haystack), ArgumentElement::One(needle)] = arguments else {
        return Err("unsupported Body IR bytes_contains arguments".into());
    };
    let operands = vec![byte_slice(builder, haystack, span)?, byte_slice(builder, needle, span)?];
    let slice = PlanType::SliceRef(vec![PlanType::U8]);
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path: if negate { NOT_CONTAINS_BYTES } else { CONTAINS_BYTES }.into(),
        type_arguments: Vec::new(),
        parameters: vec![slice.clone(), slice],
        return_type: PlanType::Bool,
        span: span.clone(),
    };
    let output = call_destination(builder, destination, PlanType::Bool, span)?;
    builder
        .claim_declared(declaration, span)?
        .emit_result(builder, operands, output, span)
}

/// Whether a comparison pairs owned bytes with frozen bytes, which no single native type compares.
pub(crate) fn mixed_bytes(left: &PlanType, right: &PlanType) -> bool {
    let owned = PlanType::List(ListLeaf::U8, 1);
    (*left == owned && *right == PlanType::FrozenBytes) || (*left == PlanType::FrozenBytes && *right == owned)
}

/// Compare owned bytes with frozen bytes, in either order, as the byte slices both hold: each is lent in place and
/// the slices compare by the native slice equality or ordering, byte by byte, as two owned or two frozen values do.
pub(crate) fn mixed_bytes_comparison(
    builder: &mut Builder,
    operator: BinOp,
    [left, right]: [&SourceOperand; 2],
    span: &SourceSpan,
) -> Result<Operand, String> {
    let operands = vec![byte_slice(builder, left, span)?, byte_slice(builder, right, span)?];
    let output = temporary(builder, PlanType::Bool, span);
    instantiated_external_call(
        builder,
        comparison_trait_path(operator),
        vec![PlanType::NativeSlice(vec![PlanType::U8]); 2],
        vec![PlanType::SliceRef(vec![PlanType::U8]); 2],
        PlanType::Bool,
        operands,
        output.clone(),
        span,
    )?;
    Ok(read_place(output, false, span))
}

/// Lend one bytes operand as a shared byte slice without copying its contents. Returns the slice operand.
fn byte_slice(builder: &mut Builder, value: &SourceOperand, span: &SourceSpan) -> Result<Operand, String> {
    let is_frozen =
        matches!(value, SourceOperand::Place(_)) && source_operand_type(builder, value, span)? == PlanType::FrozenBytes;
    if !is_frozen {
        return borrow_slice_operand(builder, value, &[PlanType::U8], false, span);
    }
    let frozen = borrow_scalar_operand(builder, value, &[PlanType::FrozenBytes], false, span)?;
    let view = ExternalFunction {
        loan_contract: Default::default(),
        path: FROZEN_BYTES_VIEW.into(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::ScalarRef(vec![PlanType::FrozenBytes])],
        return_type: PlanType::SliceRef(vec![PlanType::U8]),
        span: span.clone(),
    };
    emit_declared_slice_view(builder, frozen, view, false, span)
}

/// Build an owned byte vector with exact unsigned constants, including empty and non-ASCII literals.
pub fn bytes_literal(builder: &mut Builder, value: &SourceConstant, span: &SourceSpan) -> Result<Place, String> {
    let SourceConstant::Bytes(bytes) = value else {
        return Err("unsupported Body IR non-byte literal at bytes boundary".into());
    };
    let initial = empty_bytes_declaration(span);
    let output = temporary(builder, initial.return_type.clone(), span);
    emit_list_declaration(builder, initial, Vec::new(), output.clone(), span)?;
    for byte in bytes {
        let reference_type = PlanType::ListMutRef(ListLeaf::U8, 1);
        let reference = temporary(builder, reference_type.clone(), span);
        builder.emit(plan_assign(
            reference.clone(),
            RvalueKind::MutBorrow(output.clone()),
            span,
        ));
        let argument = literal(Constant::Numeric(byte.to_string(), PlanType::U8), span);
        let unit = temporary(builder, PlanType::Unit, span);
        emit_list_declaration(
            builder,
            append_byte_declaration(span),
            vec![read_place(reference, true, span), argument],
            unit,
            span,
        )?;
    }
    Ok(output)
}

/// Declare the same owned vector initialization used by any checked byte literal.
pub(crate) fn empty_bytes_declaration(span: &SourceSpan) -> ExternalFunction {
    list_declaration(
        EMPTY_LIST,
        PlanType::U8,
        Vec::new(),
        PlanType::List(ListLeaf::U8, 1),
        span,
    )
}

/// Declare the byte store for a literal that contributes at least one byte.
pub(crate) fn append_byte_declaration(span: &SourceSpan) -> ExternalFunction {
    list_declaration(
        APPEND_LIST,
        PlanType::U8,
        vec![PlanType::ListMutRef(ListLeaf::U8, 1), PlanType::U8],
        PlanType::Unit,
        span,
    )
}

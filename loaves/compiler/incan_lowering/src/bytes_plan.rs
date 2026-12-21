//! Exact byte literal materialization through the legacy Vec[u8] representation.

use incan_mir_plan_native::{
    Constant, ExternalFunction, ListLeaf, Place, PlanType, RvalueKind, SourceSpan, assign as plan_assign,
};
use incan_semantics_core::body_ir::Constant as SourceConstant;

use crate::builtins::{APPEND_LIST, EMPTY_LIST, emit_list_declaration, list_declaration};
use crate::frame::{Builder, literal, read_place, temporary};

/// Native identities of a byte literal's vector: its empty owner and the store of each byte.
const EMPTY_BYTES: &str = "incan_native_runtime::empty_list";
const APPEND_BYTE: &str = "incan_native_runtime::append_list";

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

/// The fixed runtime uses of a C span constructed from a byte literal, in emission order: the span owns the literal's
/// vector, built as any checked byte literal is.
pub(crate) fn span_literal_runtime(
    callee: &incan_semantics_core::body_ir::Callee,
    arguments: &[incan_semantics_core::body_ir::ArgumentElement],
) -> &'static [&'static str] {
    use incan_semantics_core::body_ir::{Callee, CheckedBridgeOperation, Constant, Operand};
    let Callee::CheckedBridge(call) = callee else {
        return &[];
    };
    if call.operation != CheckedBridgeOperation::MakeSpan {
        return &[];
    }
    match arguments.first().and_then(|argument| argument.as_one()) {
        Some(Operand::Constant(Constant::Bytes(bytes))) if bytes.is_empty() => &[EMPTY_BYTES],
        Some(Operand::Constant(Constant::Bytes(_))) => &[EMPTY_BYTES, APPEND_BYTE],
        _ => &[],
    }
}

/// Declare a byte literal's fixed vector call named by its runtime use.
pub(crate) fn byte_literal_runtime(path: &str, span: &SourceSpan) -> Option<ExternalFunction> {
    match path {
        EMPTY_BYTES => Some(empty_bytes_declaration(span)),
        APPEND_BYTE => Some(append_byte_declaration(span)),
        _ => None,
    }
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

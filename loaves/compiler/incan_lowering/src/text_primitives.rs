//! Calls into primitive-owned UTF-8 conversion selected by compiler-introduced operations.

use incan_mir_plan_native::{ListLeaf, Operand, Place, PlanType, SourceSpan, TupleElement};

use crate::frame::{Builder, external_call, temporary};

pub(crate) const ENCODE_UTF8: &str = "incan_stdlib_primitives::encode_utf8";
pub(crate) const ENCODE_FROZEN_UTF8: &str = "incan_stdlib_primitives::encode_frozen_utf8";
pub(crate) const COPY_FROZEN_BYTES: &str = "incan_stdlib_primitives::copy_frozen_bytes";
pub(crate) const DECODE_UTF8: &str = "incan_stdlib_primitives::decode_utf8";
pub(crate) const NUL_TERMINATED_UTF8: &str = "incan_stdlib_primitives::nul_terminated_utf8";

pub(crate) const VALIDATE_ENCODER_LABEL: &str = "incan_native_runtime::validate_encoder_label";
pub(crate) const DECODE_REPLACEMENT_POLICY: &str = "incan_native_runtime::decode_replacement_policy";
pub(crate) const INVALID_DECODER_OPTIONS: &str = "incan_native_runtime::invalid_decoder_options";
pub(crate) const INVALID_UTF8_ERROR: &str = "incan_native_runtime::invalid_utf8_error";

/// Identify the ordered runtime declarations a checked codec or C bridge selects.
pub(crate) fn checked_text_primitives(callee: &incan_semantics_core::body_ir::Callee) -> &'static [&'static str] {
    use incan_lang::lang::builtins::BuiltinMethodId;
    use incan_lang::lang::surface::{
        bytes_methods::BytesMethodId, frozen_bytes_methods::FrozenBytesMethodId, string_methods::StringMethodId,
    };
    use incan_semantics_core::body_ir::{Callee, CheckedBridgeOperation};

    match callee {
        Callee::CheckedBridge(call) => match call.operation {
            CheckedBridgeOperation::MakeCString => &[NUL_TERMINATED_UTF8],
            CheckedBridgeOperation::CopyUtf8 => &[DECODE_UTF8],
            _ => &[],
        },
        Callee::Method(call) if call.has_valid_builtin_selection() => match call.builtin_operation() {
            Some(BuiltinMethodId::Str(StringMethodId::Encode)) => &[VALIDATE_ENCODER_LABEL, ENCODE_UTF8],
            Some(BuiltinMethodId::FrozenStr(StringMethodId::Encode)) => &[VALIDATE_ENCODER_LABEL, ENCODE_FROZEN_UTF8],
            Some(BuiltinMethodId::Bytes(BytesMethodId::Decode)) => &[
                DECODE_REPLACEMENT_POLICY,
                INVALID_DECODER_OPTIONS,
                DECODE_UTF8,
                INVALID_UTF8_ERROR,
            ],
            Some(BuiltinMethodId::FrozenBytes(FrozenBytesMethodId::Decode)) => &[
                DECODE_REPLACEMENT_POLICY,
                INVALID_DECODER_OPTIONS,
                COPY_FROZEN_BYTES,
                DECODE_UTF8,
                INVALID_UTF8_ERROR,
            ],
            _ => &[],
        },
        _ => &[],
    }
}

/// Copy a borrowed or frozen text value through the authenticated primitive provider.
pub fn encode_utf8(builder: &mut Builder, value: Operand, frozen: bool, span: &SourceSpan) -> Place {
    let bytes = PlanType::List(ListLeaf::U8, 1);
    let output = temporary(builder, bytes.clone(), span);
    let (path, parameter) = if frozen {
        (ENCODE_FROZEN_UTF8, PlanType::FrozenStr)
    } else {
        (ENCODE_UTF8, PlanType::StringRef)
    };
    external_call(builder, path, vec![parameter], bytes, vec![value], output.clone(), span);
    builder.owned.push(output.local);
    output
}

/// Copy frozen byte storage through the authenticated primitive provider.
pub fn copy_frozen_bytes(builder: &mut Builder, value: Operand, span: &SourceSpan) -> Place {
    let ty = PlanType::List(ListLeaf::U8, 1);
    let output = temporary(builder, ty.clone(), span);
    external_call(
        builder,
        COPY_FROZEN_BYTES,
        vec![PlanType::FrozenBytes],
        ty,
        vec![value],
        output.clone(),
        span,
    );
    builder.owned.push(output.local);
    output
}

/// Return the primitive decoder's explicit success flag and owned text-or-detail payload.
pub fn decode_utf8(
    builder: &mut Builder,
    value: Operand,
    value_type: PlanType,
    replace_invalid: Operand,
    span: &SourceSpan,
) -> Place {
    let result = PlanType::Tuple(vec![TupleElement::Bool, TupleElement::String]);
    let output = temporary(builder, result.clone(), span);
    external_call(
        builder,
        DECODE_UTF8,
        vec![value_type, PlanType::Bool],
        result,
        vec![value, replace_invalid],
        output.clone(),
        span,
    );
    builder.owned.push(output.local);
    output
}

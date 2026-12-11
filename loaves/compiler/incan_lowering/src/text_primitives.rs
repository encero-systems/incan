//! Calls into primitive-owned UTF-8 conversion selected by compiler-introduced operations.

use incan_mir_plan_native::{ExternalFunction, ListLeaf, Operand, Place, PlanType, SourceSpan, TupleElement};
use incan_semantics_core::body_ir::{ArgumentElement, Callee, Constant, Operand as CheckedOperand};

use crate::frame::{Builder, emit_declared_external, temporary};

pub(crate) const ENCODE_UTF8: &str = "incan_stdlib_primitives::encode_utf8";
pub(crate) const ENCODE_FROZEN_UTF8: &str = "incan_stdlib_primitives::encode_frozen_utf8";
pub(crate) const COPY_FROZEN_BYTES: &str = "incan_stdlib_primitives::copy_frozen_bytes";
pub(crate) const DECODE_UTF8: &str = "incan_stdlib_primitives::decode_utf8";
pub(crate) const NUL_TERMINATED_UTF8: &str = "incan_stdlib_primitives::nul_terminated_utf8";

pub(crate) const VALIDATE_ENCODER_LABEL: &str = "incan_native_runtime::validate_encoder_label";
pub(crate) const DECODE_REPLACEMENT_POLICY: &str = "incan_native_runtime::decode_replacement_policy";
pub(crate) const INVALID_DECODER_OPTIONS: &str = "incan_native_runtime::invalid_decoder_options";
pub(crate) const INVALID_UTF8_ERROR: &str = "incan_native_runtime::invalid_utf8_error";

/// Declare the C string bridge with the Result storage selected for this frame.
pub(crate) fn nul_terminated_declaration(result: PlanType, span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        path: NUL_TERMINATED_UTF8.into(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::StringRef],
        return_type: result,
        span: span.clone(),
    }
}

/// One fixed ABI in the checked UTF-8 conversion sequence.
#[derive(Clone, Copy)]
pub(crate) enum TextPrimitive {
    ValidateEncoderLabel,
    Encode,
    EncodeFrozen,
    DecodePolicy,
    InvalidOptions,
    CopyFrozenBytes,
    Decode,
    InvalidUtf8,
}

impl TextPrimitive {
    /// Resolve a checked runtime path whose signature does not depend on an intrinsic layout.
    pub(crate) fn for_path(path: &str) -> Option<Self> {
        Some(match path {
            VALIDATE_ENCODER_LABEL => Self::ValidateEncoderLabel,
            ENCODE_UTF8 => Self::Encode,
            ENCODE_FROZEN_UTF8 => Self::EncodeFrozen,
            DECODE_REPLACEMENT_POLICY => Self::DecodePolicy,
            INVALID_DECODER_OPTIONS => Self::InvalidOptions,
            COPY_FROZEN_BYTES => Self::CopyFrozenBytes,
            DECODE_UTF8 => Self::Decode,
            INVALID_UTF8_ERROR => Self::InvalidUtf8,
            _ => return None,
        })
    }

    /// Issue the native contract shared by declaration preparation and byte/text lowering.
    pub(crate) fn declare(self, span: &SourceSpan) -> ExternalFunction {
        const LABELS: &[PlanType] = &[PlanType::StringRef, PlanType::StringRef];
        let bytes = PlanType::List(ListLeaf::U8, 1);
        let (path, parameters, return_type): (_, &[PlanType], _) = match self {
            Self::ValidateEncoderLabel => (VALIDATE_ENCODER_LABEL, &[PlanType::StringRef], PlanType::Unit),
            Self::Encode => (ENCODE_UTF8, &[PlanType::StringRef], bytes),
            Self::EncodeFrozen => (ENCODE_FROZEN_UTF8, &[PlanType::FrozenStr], bytes),
            Self::DecodePolicy => (
                DECODE_REPLACEMENT_POLICY,
                LABELS,
                PlanType::Tuple(vec![TupleElement::Bool, TupleElement::Bool]),
            ),
            Self::InvalidOptions => (INVALID_DECODER_OPTIONS, LABELS, PlanType::ValidationError),
            Self::CopyFrozenBytes => (COPY_FROZEN_BYTES, &[PlanType::FrozenBytes], bytes),
            Self::Decode => (
                DECODE_UTF8,
                &[PlanType::ListRef(ListLeaf::U8, 1), PlanType::Bool],
                PlanType::Tuple(vec![TupleElement::Bool, TupleElement::String]),
            ),
            Self::InvalidUtf8 => (INVALID_UTF8_ERROR, &[PlanType::String], PlanType::ValidationError),
        };
        ExternalFunction {
            path: path.into(),
            type_arguments: Vec::new(),
            parameters: parameters.to_vec(),
            return_type,
            span: span.clone(),
        }
    }

    /// Emit one conversion and register exactly the result carriers that own allocated storage.
    pub(crate) fn emit(self, builder: &mut Builder, arguments: Vec<Operand>, span: &SourceSpan) -> Place {
        let declaration = self.declare(span);
        let output = temporary(builder, declaration.return_type.clone(), span);
        emit_declared_external(builder, declaration, arguments, output.clone(), span);
        if matches!(
            self,
            Self::Encode | Self::EncodeFrozen | Self::CopyFrozenBytes | Self::Decode
        ) {
            builder.owned.push(output.local);
        }
        output
    }
}

/// Identify the ordered runtime declarations a checked codec or C bridge selects.
pub(crate) fn checked_text_primitives(callee: &Callee) -> &'static [&'static str] {
    use incan_lang::lang::builtins::BuiltinMethodId;
    use incan_lang::lang::surface::{
        bytes_methods::BytesMethodId, frozen_bytes_methods::FrozenBytesMethodId, string_methods::StringMethodId,
    };
    use incan_semantics_core::body_ir::CheckedBridgeOperation;

    match callee {
        Callee::CheckedBridge(call) => match call.operation {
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

/// Count static text operands that lowering materializes before the checked codec sequence.
pub(crate) fn codec_literal_count(paths: &[&str], arguments: &[ArgumentElement]) -> usize {
    let start = match paths {
        [VALIDATE_ENCODER_LABEL, ENCODE_UTF8] => 0,
        [VALIDATE_ENCODER_LABEL, ENCODE_FROZEN_UTF8] | [DECODE_REPLACEMENT_POLICY, ..] => 1,
        _ => return 0,
    };
    arguments
        .iter()
        .skip(start)
        .filter_map(ArgumentElement::as_one)
        .filter(|value| {
            matches!(
                value,
                CheckedOperand::Constant(Constant::Str(_) | Constant::FrozenStr(_))
            )
        })
        .count()
}

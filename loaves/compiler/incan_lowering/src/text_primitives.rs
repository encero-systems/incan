//! Calls into primitive-owned UTF-8 conversion selected by compiler-introduced operations.

use incan_mir_plan_native::{ExternalFunction, ListLeaf, Operand, Place, PlanType, SourceSpan, TupleElement};

use crate::frame::{Builder, temporary};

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
        loan_contract: Default::default(),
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
            loan_contract: Default::default(),
            path: path.into(),
            type_arguments: Vec::new(),
            parameters: parameters.to_vec(),
            return_type,
            span: span.clone(),
        }
    }

    /// Emit one conversion and register exactly the result carriers that own allocated storage.
    pub(crate) fn emit(
        self,
        builder: &mut Builder,
        arguments: Vec<Operand>,
        span: &SourceSpan,
    ) -> Result<Place, String> {
        let declaration = self.declare(span);
        let output = temporary(builder, declaration.return_type.clone(), span);
        builder
            .claim_declared(declaration, span)?
            .emit(builder, arguments, output.clone(), span)?;
        if matches!(
            self,
            Self::Encode | Self::EncodeFrozen | Self::CopyFrozenBytes | Self::Decode
        ) {
            builder.owned.push(output.local);
        }
        Ok(output)
    }
}

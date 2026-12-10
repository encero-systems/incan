//! Runtime signatures selected by a native frame's checked prologue.

use incan_mir_plan_native::{ExternalFunction, Operand, Place, PlanType, SourceSpan};

use crate::frame::{Builder, external_call};

pub(crate) const PRINTLN_TEXT: &str = "incan_native_runtime::println_text";
pub(crate) const REQUIRE_FINITE_F32: &str = "incan_std_primitives::num::require_finite_f32";
pub(crate) const CONCAT_TEXT: &str = "incan_std_primitives::strings::str_concat";

/// A preamble operation whose ABI is independent of every emitted operand.
#[derive(Clone, Copy)]
pub(crate) enum FrameRuntimeCall {
    /// Install the process panic hook for a selected entry.
    InitializePanicHook,
    /// Verify a checked f32 value at the native boundary.
    ValidateFloat,
    /// Materialize an owned string from two static string slices.
    ConcatText,
    /// Print the checked entry effect's owned line.
    PrintLine,
}

impl FrameRuntimeCall {
    /// The governed facade and monomorphic ABI shared by preparation and native emission.
    fn signature(self) -> (&'static str, &'static [PlanType], PlanType) {
        match self {
            Self::InitializePanicHook => ("incan_native_runtime::initialize_panic_hook", &[], PlanType::Unit),
            Self::ValidateFloat => (REQUIRE_FINITE_F32, &[PlanType::F32], PlanType::F32),
            Self::ConcatText => (CONCAT_TEXT, &[PlanType::StrRef, PlanType::StrRef], PlanType::String),
            Self::PrintLine => (PRINTLN_TEXT, &[PlanType::String], PlanType::Unit),
        }
    }

    /// Lend the runtime selection from the same declaration the emitter uses.
    pub(crate) fn path(self) -> &'static str {
        self.signature().0
    }

    /// Produce the linkage declaration for a known checked source position.
    pub(crate) fn declare(self, span: &SourceSpan) -> ExternalFunction {
        let (path, parameters, return_type) = self.signature();
        ExternalFunction {
            path: path.into(),
            type_arguments: Vec::new(),
            parameters: parameters.to_vec(),
            return_type,
            span: span.clone(),
        }
    }

    /// Materialize the selected runtime call. The declaration is independent of the evaluated arguments.
    pub(crate) fn emit(self, builder: &mut Builder, arguments: Vec<Operand>, destination: Place, span: &SourceSpan) {
        let (path, parameters, return_type) = self.signature();
        external_call(
            builder,
            path,
            parameters.to_vec(),
            return_type,
            arguments,
            destination,
            span,
        );
    }
}

//! Runtime signatures selected by a native frame's checked prologue.

use incan_mir_plan_native::{ExternalFunction, ListLeaf, Operand, Place, PlanType, SourceSpan};

use crate::frame::{Builder, temporary};

pub(crate) const PRINTLN_TEXT: &str = "incan_native_runtime::println_text";
pub(crate) const REQUIRE_FINITE_F32: &str = "incan_std_primitives::num::require_finite_f32";
pub(crate) const CONCAT_TEXT: &str = "incan_std_primitives::strings::str_concat";
pub(crate) const FORMAT_TEXT: &str = "incan_std_primitives::strings::fstring";
pub(crate) const CLONE_TEXT: &str = "incan_native_runtime::clone_text";
pub(crate) const CALLABLE_NAME: &str = "incan_native_runtime::callable_name";
pub(crate) const ASSERT_FAILURE: &str = "incan_native_runtime::assert_failure";
pub(crate) const VALIDATE_RANGE: &str = "incan_native_runtime::validate_range";
pub(crate) const VALIDATE_NEWTYPE_CONSTRAINT: &str = "incan_native_runtime::validate_newtype_constraint";
pub(crate) const MAKE_CODED_VALIDATION_ERROR: &str = "incan_native_runtime::make_coded_validation_error";
pub(crate) const MAKE_VALIDATION_ERROR: &str = "incan_native_runtime::make_validation_error";
const FORMAT_VALIDATION_ERROR: &str = "incan_native_runtime::format_validation_error";
const AUTHORITY_SCOPE_TEXT: &str = "incan_native_runtime::authority_scope_text";
const PROVIDER_REFUSAL: &str = "incan_native_runtime::provider_refusal";
const RESTRICTION_SPECIFICATION: &str = "incan_native_runtime::restriction_specification";
const CONSTRUCT_RANGE: &str = "incan_native_runtime::range_generator";
const SQUARE_ROOT: &str = "std::primitive::f64::sqrt";

/// Each monomorphic display primitive, in the same native ABI for declarations and executable calls.
const SCALAR_FORMATTERS: &[(PlanType, &str)] = &[
    (PlanType::Int, "incan_native_runtime::format_int"),
    (PlanType::Float, "incan_native_runtime::format_float"),
    (PlanType::Bool, "incan_native_runtime::format_bool"),
    (PlanType::Decimal, "incan_native_runtime::format_decimal"),
    (PlanType::FrozenStr, "incan_native_runtime::format_frozen"),
    (PlanType::I8, "incan_native_runtime::format_i8"),
    (PlanType::I16, "incan_native_runtime::format_i16"),
    (PlanType::I32, "incan_native_runtime::format_i32"),
    (PlanType::I128, "incan_native_runtime::format_i128"),
    (PlanType::U8, "incan_native_runtime::format_u8"),
    (PlanType::U16, "incan_native_runtime::format_u16"),
    (PlanType::U32, "incan_native_runtime::format_u32"),
    (PlanType::U64, "incan_native_runtime::format_u64"),
    (PlanType::U128, "incan_native_runtime::format_u128"),
    (PlanType::F32, "incan_native_runtime::format_f32"),
    (PlanType::F64, "incan_native_runtime::format_f64"),
    (PlanType::ISize, "incan_native_runtime::format_isize"),
    (PlanType::USize, "incan_native_runtime::format_usize"),
];

/// A checked scalar display operation uses its carrier's matching runtime primitive.
pub(crate) struct ScalarFormatter(&'static PlanType, &'static str);

impl ScalarFormatter {
    /// Select the runtime primitive from the proven native carrier of the displayed value.
    pub(crate) fn for_type(ty: &PlanType) -> Option<Self> {
        SCALAR_FORMATTERS
            .iter()
            .find(|(carrier, _)| carrier == ty)
            .map(|(ty, path)| Self(ty, path))
    }

    /// Restore the same primitive from its checked runtime declaration fact.
    pub(crate) fn for_path(path: &str) -> Option<Self> {
        SCALAR_FORMATTERS
            .iter()
            .find(|(_, candidate)| *candidate == path)
            .map(|(ty, path)| Self(ty, path))
    }

    /// Lend the primitive's canonical facade or native lookup path.
    pub(crate) fn path(&self) -> &'static str {
        self.1
    }

    /// Declare the matching monomorphic call at the displayed value's source position.
    pub(crate) fn declare(&self, span: &SourceSpan) -> ExternalFunction {
        ExternalFunction {
            path: self.1.into(),
            type_arguments: Vec::new(),
            parameters: vec![self.0.clone()],
            return_type: PlanType::String,
            span: span.clone(),
        }
    }

    /// Materialize this scalar as owned display text through the formatter its statement declared.
    pub(crate) fn emit(&self, builder: &mut Builder, value: Operand, span: &SourceSpan) -> Result<Place, String> {
        let call = builder.claim_native(self.1, || self.declare(span), span)?;
        let output = temporary(builder, PlanType::String, span);
        call.emit(builder, vec![value], output.clone(), span)?;
        Ok(output)
    }
}

/// A checked runtime operation whose ABI is independent of every emitted operand.
#[derive(Clone, Copy)]
pub(crate) enum FrameRuntimeCall {
    /// Load the invocation's authority before the selected entry can initialize its module.
    InitializeInvocation,
    /// Install the process panic hook for a selected entry.
    InitializePanicHook,
    /// Verify a checked f32 value at the native boundary.
    ValidateFloat,
    /// Materialize a checked decimal literal at its exact coefficient and written scale.
    DecimalFromParts,
    /// Materialize an owned string from two static string slices.
    ConcatText,
    /// Compare the owned-string borrows prepared for a generated field lookup.
    EqualText,
    /// Create owned text from one already retained shared text value.
    CloneText,
    /// Resolve a checked callable address relative to its registration module.
    CallableName,
    /// Measure the Unicode scalar at a checked text cursor's byte offset, 0 once the text is exhausted.
    TextScalarWidth,
    /// Draw the Unicode scalar at a checked text cursor's byte offset as its own string.
    TextScalarAt,
    /// Print the checked entry effect's owned line.
    PrintLine,
    /// Combine literal fragments and already formatted argument values.
    FormatText,
    /// Transfer an assertion's materialized failure message to the unwinding runtime.
    AssertFailure,
    /// Validate the bounds and step of a checked range.
    ValidateRange,
    /// Create the lazy native carrier for a checked builtin range value.
    ConstructRange,
    /// Evaluate square root at the checked result width, after widening any f32 receiver.
    SquareRoot,
    /// Validate the boolean result of an authored newtype constraint.
    ValidateNewtype,
    /// Construct the checked validation error carrier, with or without a code.
    ValidationError { coded: bool },
    /// Format the checked runtime error through its borrowed native display contract.
    FormatValidationError,
    /// Lend the evaluated text used as an authority scope attribute.
    AuthorityScopeText,
    /// Ask the installed authority policy to decide the complete checked provider request.
    ProviderRefusal,
    /// Construct the restriction specification from its declared capability and scope attributes.
    RestrictionSpecification,
    /// Enter a checked lexical restriction, keeping its guard alive for the enclosed block.
    EnterCapabilityScope,
}

impl FrameRuntimeCall {
    /// The governed facade and monomorphic ABI shared by preparation and native emission.
    fn signature(self) -> (&'static str, &'static [PlanType], PlanType) {
        match self {
            Self::InitializeInvocation => ("incan_native_runtime::initialize_invocation", &[], PlanType::Unit),
            Self::InitializePanicHook => ("incan_native_runtime::initialize_panic_hook", &[], PlanType::Unit),
            Self::ValidateFloat => (REQUIRE_FINITE_F32, &[PlanType::F32], PlanType::F32),
            Self::DecimalFromParts => (
                "incan_native_runtime::decimal_from_parts",
                &[PlanType::I128, PlanType::U8],
                PlanType::Decimal,
            ),
            Self::ConcatText => (CONCAT_TEXT, &[PlanType::StrRef, PlanType::StrRef], PlanType::String),
            Self::EqualText => (
                "incan_native_runtime::equal_text",
                &[PlanType::StringRef, PlanType::StringRef],
                PlanType::Bool,
            ),
            Self::CloneText => (CLONE_TEXT, &[PlanType::StringRef], PlanType::String),
            Self::CallableName => (CALLABLE_NAME, &[PlanType::String, PlanType::USize], PlanType::String),
            Self::TextScalarWidth => (
                "incan_native_runtime::text_scalar_width",
                &[PlanType::StringRef, PlanType::Int],
                PlanType::Int,
            ),
            Self::TextScalarAt => (
                "incan_native_runtime::text_scalar_at",
                &[PlanType::StringRef, PlanType::Int],
                PlanType::String,
            ),
            Self::PrintLine => (PRINTLN_TEXT, &[PlanType::String], PlanType::Unit),
            Self::FormatText => (
                FORMAT_TEXT,
                &[PlanType::StrSlice, PlanType::StringSlice],
                PlanType::String,
            ),
            Self::ValidateRange => (
                VALIDATE_RANGE,
                &[PlanType::Int, PlanType::Int, PlanType::Int],
                PlanType::Unit,
            ),
            Self::ConstructRange => (
                CONSTRUCT_RANGE,
                &[PlanType::Int, PlanType::Int, PlanType::Int],
                PlanType::Generator(ListLeaf::Int, 0),
            ),
            Self::SquareRoot => (SQUARE_ROOT, &[PlanType::Float], PlanType::Float),
            Self::AssertFailure => (ASSERT_FAILURE, &[PlanType::String], PlanType::Unit),
            Self::ValidateNewtype => (
                VALIDATE_NEWTYPE_CONSTRAINT,
                &[PlanType::Bool, PlanType::String, PlanType::String],
                PlanType::Unit,
            ),
            Self::ValidationError { coded: false } => {
                (MAKE_VALIDATION_ERROR, &[PlanType::String], PlanType::ValidationError)
            }
            Self::ValidationError { coded: true } => (
                MAKE_CODED_VALIDATION_ERROR,
                &[PlanType::String, PlanType::String],
                PlanType::ValidationError,
            ),
            Self::FormatValidationError => (
                FORMAT_VALIDATION_ERROR,
                &[PlanType::ValidationErrorRef],
                PlanType::String,
            ),
            Self::AuthorityScopeText => (AUTHORITY_SCOPE_TEXT, &[PlanType::StringRef], PlanType::StrRef),
            Self::ProviderRefusal => (
                PROVIDER_REFUSAL,
                &[PlanType::StrRef, PlanType::StrSlice],
                PlanType::String,
            ),
            Self::EnterCapabilityScope => (
                "incan_native_runtime::enter_capability_scope",
                &[PlanType::StrRef, PlanType::StrSlice],
                PlanType::NativeClosure(vec![PlanType::Unit], true, true),
            ),
            Self::RestrictionSpecification => (
                RESTRICTION_SPECIFICATION,
                &[PlanType::StrRef, PlanType::StrSlice],
                PlanType::String,
            ),
        }
    }

    /// Lend the fixed declarations contributed by a selected ordinary call in its internal emission order.
    pub(crate) fn for_checked_call(path: &str) -> &'static [Self] {
        match path {
            PRINTLN_TEXT => &[Self::FormatText, Self::PrintLine],
            CONCAT_TEXT => &[Self::ConcatText],
            CLONE_TEXT => &[Self::CloneText],
            "incan_native_runtime::decimal_from_parts" => &[Self::DecimalFromParts],
            CALLABLE_NAME => &[Self::ConcatText, Self::CallableName],
            FORMAT_TEXT => &[Self::FormatText],
            ASSERT_FAILURE => &[Self::AssertFailure],
            VALIDATE_RANGE => &[Self::ValidateRange],
            CONSTRUCT_RANGE => &[Self::ConstructRange],
            SQUARE_ROOT => &[Self::SquareRoot],
            VALIDATE_NEWTYPE_CONSTRAINT => &[Self::ConcatText, Self::ValidateNewtype],
            MAKE_VALIDATION_ERROR => &[Self::ValidationError { coded: false }],
            MAKE_CODED_VALIDATION_ERROR => &[Self::ValidationError { coded: true }],
            FORMAT_VALIDATION_ERROR => &[Self::FormatValidationError],
            AUTHORITY_SCOPE_TEXT => &[Self::AuthorityScopeText],
            PROVIDER_REFUSAL => &[Self::ProviderRefusal],
            RESTRICTION_SPECIFICATION => &[Self::RestrictionSpecification],
            "incan_native_runtime::enter_capability_scope" => &[Self::EnterCapabilityScope],
            REQUIRE_FINITE_F32 => &[Self::ValidateFloat],
            _ => &[],
        }
    }

    /// The runtime call a checked operation names at its own address, so its declaration closes the executable call.
    pub(crate) fn positioned_call(path: &str) -> Option<Self> {
        match path {
            MAKE_VALIDATION_ERROR => Some(Self::ValidationError { coded: false }),
            MAKE_CODED_VALIDATION_ERROR => Some(Self::ValidationError { coded: true }),
            _ => None,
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

    /// Materialize the runtime call its statement declared. The declaration is independent of the evaluated arguments.
    pub(crate) fn emit(
        self,
        builder: &mut Builder,
        arguments: Vec<Operand>,
        destination: Place,
        span: &SourceSpan,
    ) -> Result<(), String> {
        builder
            .claim_native(self.path(), || self.declare(span), span)?
            .emit(builder, arguments, destination, span)
    }
}

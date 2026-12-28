//! Native signatures for checked text positions and frozen sequence materialization.

use incan_mir_plan_native::{ExternalFunction, ListLeaf, Operand, Place, PlanType, SourceSpan};

use crate::frame::{Builder, temporary};

/// Native entry point for the uncached checked slice method.
pub(crate) const STRING_SLICE_BOUNDS: &str = "incan_native_runtime::slice_text_bounds";
/// Native entry point for a checked text slice with explicit bound-presence flags.
pub(crate) const STRING_SLICE: &str = "incan_native_runtime::slice_text";

const CACHED_TEXT_INDEX: &str = "incan_native_runtime::index_text_cached";
const CACHED_TEXT_SLICE: &str = "incan_native_runtime::slice_text_cached";
const CACHED_TEXT_LENGTH: &str = "incan_native_runtime::length_text_cached";

/// The checked text selection shared between declaration and emission.
#[derive(Clone, Copy)]
pub(crate) enum TextRead {
    /// Read one signed Unicode-scalar position.
    Index,
    /// Read a range with explicit presence flags for start, end and step.
    Slice,
    /// Read the two bounds of the checked string slice method.
    Bounds,
    /// Read the number of Unicode scalars.
    Length,
}

impl TextRead {
    /// Select the physical native signature, lending the established checkpoint storage if needed.
    pub(crate) fn declare(self, cached: bool, span: &SourceSpan) -> ExternalFunction {
        let (path, mut parameters, result) = match (self, cached) {
            (Self::Index, false) => (
                "incan_std_primitives::strings::str_index",
                vec![PlanType::StringRef, PlanType::Int],
                PlanType::String,
            ),
            (Self::Index, true) => (
                CACHED_TEXT_INDEX,
                vec![PlanType::StringRef, PlanType::Int],
                PlanType::String,
            ),
            (Self::Slice | Self::Bounds, true) => (CACHED_TEXT_SLICE, slice_parameters(), PlanType::String),
            (Self::Slice, false) => (STRING_SLICE, slice_parameters(), PlanType::String),
            (Self::Bounds, false) => (
                STRING_SLICE_BOUNDS,
                vec![PlanType::StringRef, PlanType::Int, PlanType::Int],
                PlanType::String,
            ),
            (Self::Length, true) => (CACHED_TEXT_LENGTH, vec![PlanType::StringRef], PlanType::Int),
            (Self::Length, false) => (
                "incan_native_runtime::length_text",
                vec![PlanType::StringRef],
                PlanType::Int,
            ),
        };
        if cached {
            parameters.push(crate::text_positions::reference_type());
        }
        let type_arguments = if matches!(self, Self::Index) && !cached {
            vec![PlanType::StringRef]
        } else {
            Vec::new()
        };
        ExternalFunction {
            loan_contract: Default::default(),
            path: path.into(),
            type_arguments,
            parameters,
            return_type: result,
            span: span.clone(),
        }
    }
}

/// Emit the text operation through its already declared native signature.
pub(crate) fn emit_text_read(
    builder: &mut Builder,
    declaration: ExternalFunction,
    operands: Vec<Operand>,
    span: &SourceSpan,
) -> Result<Place, String> {
    let output = temporary(builder, declaration.return_type.clone(), span);
    builder
        .claim_declared(declaration, span)?
        .emit(builder, operands, output.clone(), span)?;
    Ok(output)
}

/// Keep each slice bound's presence flag beside its signed value.
fn slice_parameters() -> Vec<PlanType> {
    vec![
        PlanType::StringRef,
        PlanType::Bool,
        PlanType::Int,
        PlanType::Bool,
        PlanType::Int,
        PlanType::Bool,
        PlanType::Int,
    ]
}

/// Declare the materialization that turns baked bytes into a vector without changing their byte values.
pub(crate) fn copy_frozen_bytes_declaration(span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        loan_contract: Default::default(),
        path: "incan_native_runtime::copy_frozen_bytes".into(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::FrozenBytes],
        return_type: PlanType::List(ListLeaf::U8, 1),
        span: span.clone(),
    }
}

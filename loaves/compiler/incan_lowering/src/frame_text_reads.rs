//! Native signatures for checked text positions and frozen sequence materialization.

use incan_lang::lang::surface::string_methods::StringMethodId;
use incan_mir_plan_native::{ExternalFunction, ListLeaf, Operand, Place, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{ArgumentElement, Body, Callee, Operand as CheckedOperand, PlaceElem};
use incan_semantics_core::{IncanPrimitiveType, IncanType};
use internal_models_native::namespace_nominal_records::CheckedSequenceRead;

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
    /// Select the runtime scalar read of an ordinary vector-style string projection.
    pub(crate) fn from_sequence_read(operation: CheckedSequenceRead) -> Option<Self> {
        match operation {
            CheckedSequenceRead::Index(_) | CheckedSequenceRead::BorrowText(_) => Some(Self::Index),
            CheckedSequenceRead::Slice => Some(Self::Slice),
            CheckedSequenceRead::BorrowElement { .. }
            | CheckedSequenceRead::MatchIndex(_)
            | CheckedSequenceRead::IndexAfterSlice => None,
        }
    }

    /// Identify the selected native read of an existing checkpoint vector.
    pub(crate) fn cached_path(self) -> &'static str {
        match self {
            Self::Index => CACHED_TEXT_INDEX,
            Self::Slice | Self::Bounds => CACHED_TEXT_SLICE,
            Self::Length => CACHED_TEXT_LENGTH,
        }
    }

    /// Restore a cached text read's exact typed ABI from its runtime identity.
    pub(crate) fn cached_for_path(path: &str) -> Option<Self> {
        match path {
            CACHED_TEXT_INDEX => Some(Self::Index),
            CACHED_TEXT_SLICE => Some(Self::Slice),
            CACHED_TEXT_LENGTH => Some(Self::Length),
            _ => None,
        }
    }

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
            path: path.into(),
            type_arguments,
            parameters,
            return_type: result,
            span: span.clone(),
        }
    }
}

/// Select the canonical three-operand slice method before the ABI conversion.
pub(crate) fn is_checked_slice(callee: &Callee, arguments: &[ArgumentElement]) -> bool {
    matches!(callee, Callee::Method(target) if target.builtin_str() == Some(StringMethodId::Slice))
        && arguments.len() == 3
        && arguments.iter().all(|argument| argument.as_one().is_some())
}

/// Recognize source string storage whose direct reads can borrow loop-local checkpoints.
pub(crate) fn checked_string_root(body: &Body, slot: usize) -> bool {
    body.locals.get(slot).is_some_and(|local| {
        let ty = match &local.ty {
            IncanType::Ref(inner) => inner.as_ref(),
            ty => ty,
        };
        *ty == IncanType::Primitive(IncanPrimitiveType::Str)
    })
}

/// Keep symbolic receiver roots whose closed specialization can use string checkpoint storage.
pub(crate) fn could_cache_string(body: &Body, slot: usize) -> bool {
    checked_string_root(body, slot)
        || body.locals.get(slot).is_some_and(|local| {
            let ty = match &local.ty {
                IncanType::Ref(inner) => inner.as_ref(),
                ty => ty,
            };
            matches!(ty, IncanType::TypeVar(_) | IncanType::SelfType)
        })
}

/// Select a length or bound-read receiver in the same direct form the emitter can cache.
pub(crate) fn checked_call_checkpoint(callee: &Callee, args: &[ArgumentElement]) -> Option<(TextRead, usize)> {
    let read = if is_checked_slice(callee, args) {
        TextRead::Bounds
    } else if crate::strings::CheckedTextHelper::for_call(callee, args)
        .is_some_and(crate::strings::CheckedTextHelper::measures_length)
    {
        TextRead::Length
    } else {
        return None;
    };
    let CheckedOperand::Place(receiver) = args.first()?.as_one()? else {
        return None;
    };
    if !matches!(receiver.place.projection.as_slice(), [] | [PlaceElem::Deref]) {
        return None;
    }
    Some((read, receiver.place.local_id()?.index()))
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
        path: "incan_native_runtime::copy_frozen_bytes".into(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::FrozenBytes],
        return_type: PlanType::List(ListLeaf::U8, 1),
        span: span.clone(),
    }
}

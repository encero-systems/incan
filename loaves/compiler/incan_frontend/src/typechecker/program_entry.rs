//! Program-entry signature checks shared by fresh checking and admitted namespace declarations.

use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_semantics_core::body_ir::Body;
use incan_semantics_core::{IncanPrimitiveType, IncanType};

use crate::api_metadata::ApiFunction;
use crate::ast::{FunctionDecl, Span};
use crate::diagnostics::CompileError;
use crate::library_manifest::TypeRef;
use crate::symbols::ResolvedType;

use super::FunctionBindingInfo;

/// The return shapes the native entry reports, independent of the error payload's representation.
#[derive(Clone, Copy)]
enum EntryOutput {
    Unit,
    Integer,
    Result,
    Other,
}

impl EntryOutput {
    /// Read the already checked declaration row without loading statements or cloning its error type.
    fn body(ty: &IncanType) -> Self {
        match ty {
            IncanType::Primitive(IncanPrimitiveType::Unit) => Self::Unit,
            IncanType::Primitive(IncanPrimitiveType::Int) => Self::Integer,
            IncanType::Generic { base, args }
                if collections::from_str(base) == Some(CollectionTypeId::Result)
                    && matches!(
                        args.as_slice(),
                        [
                            IncanType::Primitive(IncanPrimitiveType::Unit | IncanPrimitiveType::Int),
                            _
                        ]
                    ) =>
            {
                Self::Result
            }
            _ => Self::Other,
        }
    }
    /// Project only the outer checked return shape; the existing Debug check owns error reportability.
    fn checked(ty: &ResolvedType) -> Self {
        match ty {
            ResolvedType::Unit => Self::Unit,
            ResolvedType::Int => Self::Integer,
            ty if matches!(ty.result_ok_type(), Some(ResolvedType::Unit | ResolvedType::Int)) => Self::Result,
            _ => Self::Other,
        }
    }

    /// Read the same resolved shape from an admitted API without decoding or copying its error payload.
    fn published(ty: &TypeRef) -> Self {
        match ty {
            TypeRef::Named { name, origin: None } => match ResolvedType::builtin_simple(name) {
                Some(ResolvedType::Unit) => Self::Unit,
                Some(ResolvedType::Int) => Self::Integer,
                _ => Self::Other,
            },
            TypeRef::Applied {
                name,
                args,
                origin: None,
            } if collections::from_str(name) == Some(CollectionTypeId::Result)
                && matches!(args.as_slice(), [success, _] if matches!(Self::published(success), Self::Unit | Self::Integer)) =>
            {
                Self::Result
            }
            _ => Self::Other,
        }
    }

    /// Refuse a signature the native entry cannot invoke or report, at its own declaration.
    fn refusal(self, parameters: usize, generics: usize, span: Span) -> Option<CompileError> {
        let output = matches!(self, Self::Unit | Self::Integer | Self::Result);
        if parameters == 0 && generics == 0 && output {
            return None;
        }
        Some(
            CompileError::new(
                "program entry `main` must take no parameters or type parameters and return None, int, \
                 Result[None, E] or Result[int, E]"
                    .into(),
                span,
            )
            .with_hint("The entry may be synchronous or async; the error type E must support Debug."),
        )
    }
}

/// Validate a selected entry from its checked signature and already parsed literals, without typechecking it again.
pub fn checked_entry_error(
    function: &FunctionDecl,
    binding: &FunctionBindingInfo,
    span: Span,
    invalid_status: Option<i64>,
) -> Option<CompileError> {
    EntryOutput::checked(&binding.return_type)
        .refusal(binding.params.len(), function.type_params.len(), span)
        .or_else(|| invalid_status.map(|value| literal_exit_status_error(value, function.return_type.span)))
}

/// Report the checked literal fact at the entry declaration without reconstructing a call from its spelling.
pub fn literal_exit_status_error(value: i64, span: Span) -> CompileError {
    CompileError::new(
        format!("program entry exit status {value} is outside the 32-bit range"),
        span,
    )
}

/// Validate a selected entry's admitted declaration with the same policy as fresh checking.
pub fn published_entry_error(function: &ApiFunction) -> Option<CompileError> {
    EntryOutput::published(&function.return_type).refusal(
        function.params.len(),
        function.type_params.len(),
        function.anchor.span,
    )
}

/// Validate a reused private or public entry from the same declaration row native planning consumes later.
pub fn body_entry_error(body: &Body) -> Option<CompileError> {
    EntryOutput::body(&body.return_type).refusal(body.params.len(), body.type_parameters.len(), body.span)
}

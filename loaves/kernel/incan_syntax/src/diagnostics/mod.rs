//! Diagnostics and error reporting for Incan
//!
//! Provides Python-friendly error messages with source highlighting.
//!
//! ## miette Integration
//!
//! This module provides `IncanDiagnostic` which implements miette's `Diagnostic` trait for rich error output with
//! source context, hints, and related errors.

mod base;
mod catalog;
mod miette;
mod stable;
mod terminal;

pub use base::{
    CompileError, DiagnosticRanges, DiagnosticRecipe, ErrorKind, RelatedDeclaration, RelatedSpan, SourceExcerpt,
    format_error, format_error_with_excerpt, format_error_with_related_sources, print_error,
};
pub use catalog::{errors, lints};
pub use miette::IncanDiagnostic;
pub use stable::{
    CONSTRAINED_SCALAR_VALUE_CODE, DIAGNOSTIC_SCHEMA_VERSION, DiagnosticCatalogEntry, DiagnosticOrigin,
    DiagnosticPhase, DiagnosticPosition, DiagnosticRelatedDeclaration, DiagnosticRelatedSpan, DiagnosticSpan,
    RUST_SOURCE_REFUSED_CODE, SourcePositionIndex, StableDiagnostic, catalog_entries, code_for_error, explain,
    phase_for_typecheck_span, position_for_offset, stable_diagnostic,
};
pub use terminal::standard_error_takes_color;

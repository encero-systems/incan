//! Format compared checked types together before constructing the shared diagnostic catalog's messages.

use super::TypeChecker;
use crate::ast::Span;
use crate::diagnostics::{CompileError, errors};
use crate::symbols::ResolvedType;

impl TypeChecker {
    /// Preserve both declaration origins when reporting assignment type mismatch.
    pub(super) fn assignment_type_mismatch(
        &self,
        binding: &str,
        expected: &ResolvedType,
        found: &ResolvedType,
        span: Span,
    ) -> CompileError {
        let (expected, found) = self.diagnostic_argument_types(expected, found, None);
        errors::assignment_type_mismatch(binding, &expected, &found, span)
    }

    /// Preserve both declaration origins when reporting call argument type mismatch.
    pub(super) fn call_argument_type_mismatch(
        &self,
        callee: &str,
        parameter: Option<&str>,
        expected: &ResolvedType,
        found: &ResolvedType,
        span: Span,
    ) -> CompileError {
        let (expected, found) = self.diagnostic_argument_types(expected, found, None);
        errors::call_argument_type_mismatch(callee, parameter, &expected, &found, span)
    }

    /// Preserve both declaration origins when reporting conflicting type argument bindings.
    pub(super) fn conflicting_type_argument_bindings(
        &self,
        callee: &str,
        type_param: &str,
        bound: &ResolvedType,
        found: &ResolvedType,
        span: Span,
    ) -> CompileError {
        let (bound, found) = self.diagnostic_argument_types(bound, found, None);
        errors::conflicting_type_argument_bindings(callee, type_param, &bound, &found, span)
    }

    /// Preserve both declaration origins when reporting field type mismatch.
    pub(super) fn field_type_mismatch(
        &self,
        field: &str,
        expected: &ResolvedType,
        found: &ResolvedType,
        span: Span,
    ) -> CompileError {
        let (expected, found) = self.diagnostic_argument_types(expected, found, None);
        errors::field_type_mismatch(field, &expected, &found, span)
    }

    /// Preserve both declaration origins when reporting incompatible error type.
    pub(super) fn incompatible_error_type(
        &self,
        expected: &ResolvedType,
        found: &ResolvedType,
        span: Span,
    ) -> CompileError {
        let (expected, found) = self.diagnostic_argument_types(expected, found, None);
        errors::incompatible_error_type(&expected, &found, span)
    }

    /// Preserve both declaration origins when reporting index type mismatch.
    pub(super) fn index_type_mismatch(
        &self,
        expected: &ResolvedType,
        found: &ResolvedType,
        span: Span,
    ) -> CompileError {
        let (expected, found) = self.diagnostic_argument_types(expected, found, None);
        errors::index_type_mismatch(&expected, &found, span)
    }

    /// Preserve both declaration origins when reporting index value type mismatch.
    pub(super) fn index_value_type_mismatch(
        &self,
        expected: &ResolvedType,
        found: &ResolvedType,
        span: Span,
    ) -> CompileError {
        let (expected, found) = self.diagnostic_argument_types(expected, found, None);
        errors::index_value_type_mismatch(&expected, &found, span)
    }

    /// Preserve both declaration origins when reporting interop adapter input mismatch.
    pub(super) fn interop_adapter_input_mismatch(
        &self,
        type_name: &str,
        adapter: &str,
        expected: &ResolvedType,
        found: &ResolvedType,
        span: Span,
    ) -> CompileError {
        let (expected, found) = self.diagnostic_argument_types(expected, found, None);
        errors::interop_adapter_input_mismatch(type_name, adapter, &expected, &found, span)
    }

    /// Preserve both declaration origins when reporting interop adapter output mismatch.
    pub(super) fn interop_adapter_output_mismatch(
        &self,
        type_name: &str,
        adapter: &str,
        expected: &ResolvedType,
        found: &ResolvedType,
        span: Span,
    ) -> CompileError {
        let (expected, found) = self.diagnostic_argument_types(expected, found, None);
        errors::interop_adapter_output_mismatch(type_name, adapter, &expected, &found, span)
    }

    /// Preserve both declaration origins when reporting pattern alternation binding type mismatch.
    pub(super) fn pattern_alternation_binding_type_mismatch(
        &self,
        name: &str,
        expected: &ResolvedType,
        found: &ResolvedType,
        span: Span,
    ) -> CompileError {
        let (expected, found) = self.diagnostic_argument_types(expected, found, None);
        errors::pattern_alternation_binding_type_mismatch(name, &expected, &found, span)
    }

    /// Preserve both declaration origins when reporting pattern literal type mismatch.
    pub(super) fn pattern_literal_type_mismatch(
        &self,
        expected: &ResolvedType,
        found: &ResolvedType,
        span: Span,
    ) -> CompileError {
        let (expected, found) = self.diagnostic_argument_types(expected, found, None);
        errors::pattern_literal_type_mismatch(&expected, &found, span)
    }

    /// Preserve both declaration origins when reporting type mismatch.
    pub(super) fn type_mismatch(&self, expected: &ResolvedType, found: &ResolvedType, span: Span) -> CompileError {
        let (expected, found) = self.diagnostic_argument_types(expected, found, None);
        errors::type_mismatch(&expected, &found, span)
    }
}

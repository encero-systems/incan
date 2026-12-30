//! Source notation for mismatches whose union carries a concrete native type.

use super::{ResolvedType, TypeChecker};
use crate::symbols::resolved_type_contains_rust_path;

impl TypeChecker {
    /// Render a native union mismatch through its structural source types and visible import names, preserving
    /// declaration origins when names collide. The projection is local to this diagnostic and never changes checked
    /// storage or native signatures.
    pub(super) fn native_union_diagnostic_types(
        &self,
        expected: &ResolvedType,
        actual: &ResolvedType,
    ) -> Option<(String, String)> {
        if !actual.is_union()
            || !(resolved_type_contains_rust_path(expected) || resolved_type_contains_rust_path(actual))
        {
            return None;
        }
        let expected = self.rust_inference_type(expected, &[]);
        let actual = self.rust_inference_type(actual, &[]);
        let origins = self.comparison_needs_origins(&expected, &actual);
        let declaration_origin =
            |identity: &incan_semantics_core::CanonicalSymbolId| self.diagnostic_declaration_origin(identity);
        let render = |ty: &ResolvedType| {
            ty.for_module_diagnostic(
                &self.type_info.declarations.named_type_identities,
                &|name| {
                    self.diagnostic_provider_type_name(name)
                        .or_else(|| self.symbols.visible_rust_item_name(name))
                },
                &|name| {
                    if origins {
                        self.diagnostic_comparison_origin(name)
                    } else {
                        self.diagnostic_shadowed_module(name)
                    }
                },
                if origins { Some(&declaration_origin) } else { None },
                true,
            )
            .to_string()
        };
        Some((render(&expected), render(&actual)))
    }
}

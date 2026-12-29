//! Refuse unsupported native static lookup after ordinary member selection has found no declaration.

use super::{MemberBindingSurface, MethodCallSite, ResolvedType, TypeChecker, errors};

impl TypeChecker {
    /// A Rust bound grants value-method authority, but an unresolved type-name call needs a declaring trait or concrete
    /// owner. Use only the active signature's checked native bounds; source traits keep their own selection.
    pub(super) fn refuse_rust_bound_static_call(
        &mut self,
        call: &MethodCallSite<'_>,
        receiver: &ResolvedType,
        surface: MemberBindingSurface,
    ) -> bool {
        if surface != MemberBindingSurface::Type {
            return false;
        }
        let Some(parameter) = self.active_type_param_name(receiver) else {
            return false;
        };
        let Some(bounds) = self.innermost_type_param_bounds(parameter) else {
            return false;
        };
        // Bound resolution marks native traits with a rooted path; no metadata lookup or source-name guess is needed.
        let native_bounds: Vec<_> = bounds
            .iter()
            .filter_map(|bound| bound.name.strip_prefix("::"))
            .collect();
        if native_bounds.is_empty() {
            return false;
        }
        let diagnostic = errors::rust_bound_static_call(parameter, call.method, &native_bounds, call.span);
        self.errors.push(diagnostic);
        true
    }
}

//! A union must prove that every alternative fits its destination before checked lowering.

use super::{Cow, ResolvedType, TypeChecker};
use crate::symbols::resolved_type_contains_rust_path;

impl TypeChecker {
    /// Compare every union alternative against one destination, resolving its native leaves once.
    ///
    /// An opaque native spelling permits ordinary interop comparisons, but cannot erase known alternatives of a source
    /// union. Its available structural type supplies the same destination for arguments, returns and stores, including
    /// target unions and optional payloads. Source destinations stay borrowed, and genuinely opaque native types keep
    /// their existing comparison policy.
    pub(super) fn union_members_fit_destination(
        &self,
        members: &[ResolvedType],
        expected: &ResolvedType,
        normalized: bool,
    ) -> bool {
        let destination = if resolved_type_contains_rust_path(expected) {
            Cow::Owned(self.rust_inference_type(expected, &[]))
        } else {
            Cow::Borrowed(expected)
        };
        match destination.union_members() {
            Some(targets) => members.iter().all(|member| {
                targets
                    .iter()
                    .any(|target| self.compare_nested_types(member, target, normalized))
            }),
            None => members
                .iter()
                .all(|member| self.compare_nested_types(member, &destination, normalized)),
        }
    }
}

//! Resolved RFC 104 grants and task restrictions.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use super::{AuthorityRequest, CanonicalSymbolId};

/// A checked grant value and the relation the capability publisher uses to match it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeMatch {
    /// Require equality with the operation's normalized value.
    Exact(String),
    /// Allow a physical path itself and its descendants. The publisher must resolve symlinks before deciding.
    PathWithin(PathBuf),
}

impl ScopeMatch {
    /// Compare an actual attribute against its grant using the dimension's declared matching rule.
    fn allows(&self, value: &str) -> bool {
        match self {
            Self::Exact(expected) => expected == value,
            Self::PathWithin(root) => {
                let path = Path::new(value);
                physical_path(root) && physical_path(path) && path.starts_with(root)
            }
        }
    }
}

/// Refuse relative paths and unresolved parent components at the decision boundary.
fn physical_path(path: &Path) -> bool {
    path.is_absolute() && !path.components().any(|component| component == Component::ParentDir)
}

/// Constraint for a dimension already resolved against a capability's scope declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeConstraint {
    /// Name of the checked dimension.
    pub dimension: String,
    /// Value prepared under the publisher's matching rule.
    pub matcher: ScopeMatch,
}

impl ScopeConstraint {
    /// Require exactly one actual value for this dimension. Missing or ambiguous evidence cannot authorize a use.
    fn allows(&self, request: &AuthorityRequest) -> bool {
        let mut values = request
            .requested_scope
            .iter()
            .filter(|(dimension, _)| dimension == &self.dimension)
            .map(|(_, value)| value);
        matches!((values.next(), values.next()), (Some(value), None) if self.matcher.allows(value))
    }
}

/// A grant with a canonical capability identity and its validated scope predicates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedGrant {
    /// Identity of the declaration resolved by the host or compiler.
    pub capability: CanonicalSymbolId,
    /// Every supplied constraint must match for this grant to apply.
    pub scope: Vec<ScopeConstraint>,
}

impl ScopedGrant {
    /// Grant all scopes of a resolved capability.
    pub fn unscoped(capability: CanonicalSymbolId) -> Self {
        Self {
            capability,
            scope: Vec::new(),
        }
    }
}

/// Grants from one authority source, indexed by capability for operation-time matching.
#[derive(Debug, Clone, Default)]
pub struct AuthorityGrantSet {
    scopes: BTreeMap<CanonicalSymbolId, Vec<Vec<ScopeConstraint>>>,
}

impl FromIterator<ScopedGrant> for AuthorityGrantSet {
    /// Group grants for the same declaration as alternative scopes.
    fn from_iter<Grants: IntoIterator<Item = ScopedGrant>>(grants: Grants) -> Self {
        let mut scopes = BTreeMap::<_, Vec<_>>::new();
        for ScopedGrant { capability, scope } in grants {
            scopes.entry(capability).or_default().push(scope);
        }
        Self { scopes }
    }
}

impl AuthorityGrantSet {
    /// Return the distinct declarations covered by this source in canonical order.
    pub(super) fn identities(&self) -> impl Iterator<Item = &CanonicalSymbolId> {
        self.scopes.keys()
    }

    /// Check whether this source names a capability, regardless of scope.
    pub(super) fn contains(&self, capability: &CanonicalSymbolId) -> bool {
        self.scopes.contains_key(capability)
    }

    /// Allow the operation if any one complete alternative matches its actual attributes.
    pub(super) fn allows(&self, request: &AuthorityRequest) -> bool {
        self.scopes.get(&request.capability).is_some_and(|alternatives| {
            alternatives
                .iter()
                .any(|scope| scope.iter().all(|constraint| constraint.allows(request)))
        })
    }
}

/// An immutable chain of authority reductions inherited by a spawned task.
///
/// Cloning a chain retains a single shared handle. Leaving a block restores the parent's handle without affecting
/// a child that already inherited the narrower chain.
#[derive(Debug, Clone, Default)]
pub struct AuthorityRestrictions(Option<Arc<RestrictionFrame>>);

#[derive(Debug)]
struct RestrictionFrame {
    grants: AuthorityGrantSet,
    parent: AuthorityRestrictions,
}

impl AuthorityRestrictions {
    /// Derive a narrower context. An empty restriction permits no authority-bearing operations.
    pub fn restrict(&self, grants: AuthorityGrantSet) -> Self {
        Self(Some(Arc::new(RestrictionFrame {
            grants,
            parent: self.clone(),
        })))
    }

    /// Intersect every active restriction against the same operation attributes.
    pub(super) fn allows(&self, request: &AuthorityRequest) -> bool {
        let mut scope = self;
        while let Some(frame) = scope.0.as_deref() {
            if !frame.grants.allows(request) {
                return false;
            }
            scope = &frame.parent;
        }
        true
    }
}

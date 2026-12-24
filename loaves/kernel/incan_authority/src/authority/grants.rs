//! Resolved RFC 104 grants and task restrictions.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{AuthorityRequest, CanonicalSymbolId};

/// A checked grant value and the relation the capability publisher uses to match it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
                physical_path(root) && physical_path(path) && within(path, root, cfg!(windows))
            }
        }
    }

    /// Find a single matcher that accepts exactly the values both of these matchers accept.
    fn intersect<'a>(&'a self, other: &'a Self) -> Option<&'a Self> {
        match (self, other) {
            (Self::Exact(value), _) => other.allows(value).then_some(self),
            (_, Self::Exact(value)) => self.allows(value).then_some(other),
            (Self::PathWithin(left), Self::PathWithin(right)) => {
                if !physical_path(left) || !physical_path(right) {
                    return None;
                }
                if within(left, right, cfg!(windows)) {
                    Some(self)
                } else if within(right, left, cfg!(windows)) {
                    Some(other)
                } else {
                    None
                }
            }
        }
    }
}

/// Whether `path` is `root` or lies below it, comparing whole components. With `ignore_case`, as on Windows, where
/// file names are compared without case, two components that differ only in case are the same, so a folder spelled
/// in another case is still within its own grant.
fn within(path: &Path, root: &Path, ignore_case: bool) -> bool {
    if !ignore_case {
        return path.starts_with(root);
    }
    let mut path = path.components();
    root.components().all(|root| {
        path.next().is_some_and(|part| {
            part == root
                || part.as_os_str().to_string_lossy().to_lowercase()
                    == root.as_os_str().to_string_lossy().to_lowercase()
        })
    })
}

/// Refuse relative paths and unresolved parent components at the decision boundary.
fn physical_path(path: &Path) -> bool {
    path.is_absolute() && !path.components().any(|component| component == Component::ParentDir)
}

/// Constraint for a dimension already resolved against a capability's scope declaration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

    /// Expand alternatives shared by both sources, retaining every dimension required by either side.
    pub(super) fn intersect<'a>(&'a self, ceiling: Option<&'a Self>) -> impl Iterator<Item = ScopedGrant> + 'a {
        self.scopes.iter().flat_map(move |(capability, requested)| {
            let cap: &[Vec<ScopeConstraint>] = match ceiling {
                None => &UNSCOPED,
                Some(ceiling) => ceiling.scopes.get(capability).map_or(&[], Vec::as_slice),
            };
            requested.iter().flat_map(move |scope| {
                cap.iter().filter_map(move |limit| {
                    Some(ScopedGrant {
                        scope: intersect_scopes(scope, limit)?,
                        capability: capability.clone(),
                    })
                })
            })
        })
    }
}

static UNSCOPED: [Vec<ScopeConstraint>; 1] = [Vec::new()];

/// Conjoin two alternative scopes. A contradictory dimension makes the whole alternative unreachable.
fn intersect_scopes(left: &[ScopeConstraint], right: &[ScopeConstraint]) -> Option<Vec<ScopeConstraint>> {
    let mut matched = BTreeMap::<&str, &ScopeMatch>::new();
    for constraint in left.iter().chain(right) {
        let dimension = constraint.dimension.as_str();
        let matcher = match matched.get(dimension) {
            Some(prior) => prior.intersect(&constraint.matcher)?,
            None => &constraint.matcher,
        };
        matched.insert(dimension, matcher);
    }
    Some(
        matched
            .into_iter()
            .map(|(dimension, matcher)| ScopeConstraint {
                dimension: dimension.to_owned(),
                matcher: matcher.clone(),
            })
            .collect(),
    )
}

/// An immutable chain of authority reductions inherited by a spawned task.
///
/// Cloning a chain retains a single shared handle. Leaving a block restores the parent's handle without affecting
/// a child that already inherited the narrower chain.
#[derive(Debug, Clone, Default)]
pub struct AuthorityRestrictions(Option<Arc<RestrictionFrame>>);

#[derive(Debug)]
struct RestrictionFrame {
    grants: RestrictionGrants,
    parent: AuthorityRestrictions,
}

#[derive(Debug)]
enum RestrictionGrants {
    Owned(AuthorityGrantSet),
    Shared(Arc<AuthorityGrantSet>),
}

impl AuthorityRestrictions {
    /// Derive a narrower context. An empty restriction permits no authority-bearing operations.
    pub fn restrict(&self, grants: AuthorityGrantSet) -> Self {
        self.push(RestrictionGrants::Owned(grants))
    }

    /// Append the same immutable checked grant set when a lexical scope is active in a new poll.
    pub fn restrict_shared(&self, grants: Arc<AuthorityGrantSet>) -> Self {
        self.push(RestrictionGrants::Shared(grants))
    }

    /// Add one immutable frame whose parent can be shared by dispatched tasks.
    fn push(&self, grants: RestrictionGrants) -> Self {
        Self(Some(Arc::new(RestrictionFrame {
            grants,
            parent: self.clone(),
        })))
    }

    /// Intersect every active restriction against the same operation attributes.
    pub(super) fn allows(&self, request: &AuthorityRequest) -> bool {
        let mut scope = self;
        while let Some(frame) = scope.0.as_deref() {
            let grants = match &frame.grants {
                RestrictionGrants::Owned(grants) => grants,
                RestrictionGrants::Shared(grants) => grants.as_ref(),
            };
            if !grants.allows(request) {
                return false;
            }
            scope = &frame.parent;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::within;
    use std::path::Path;

    /// Where file names are compared without case, a path spelled in another case is within its root, and a sibling
    /// whose name only starts with the root's is not; where case counts, the root's own spelling is required.
    #[test]
    fn a_path_in_another_case_is_within_its_root_where_case_is_ignored() {
        let root = Path::new("/Data/Reports");
        for path in ["/Data/Reports", "/data/reports/2026.txt", "/DATA/REPORTS/q1"] {
            assert!(within(Path::new(path), root, true), "{path}");
        }
        for path in ["/data/reports2/q1", "/data", "/other/reports"] {
            assert!(!within(Path::new(path), root, true), "{path}");
        }
        assert!(within(Path::new("/Data/Reports/q1"), root, false));
        assert!(!within(Path::new("/data/reports/q1"), root, false));
    }
}

//! Resolved RFC 104 grants and task restrictions.

use std::collections::BTreeMap;
use std::path::{Component, MAIN_SEPARATOR, Path, PathBuf};
use std::sync::Arc;

use incan_lang::lang::stdlib::HostCapability;
use incan_loaf_names::path_spelling::physical_spelling;
use serde::{Deserialize, Serialize};

use super::{AuthorityRequest, CanonicalSymbolId, host_capability};
use crate::environment_names::same_environment_name;

/// A checked grant value and the relation the capability publisher uses to match it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScopeMatch {
    /// Require equality with the operation's normalized value.
    Exact(String),
    /// Allow a physical path itself and its descendants. The publisher must resolve symlinks before deciding.
    PathWithin(PathBuf),
}

impl ScopeMatch {
    /// Compare an actual attribute against its grant, an exact value compared as `values` says.
    fn allows_as(&self, value: &str, values: Values) -> bool {
        match self {
            Self::Exact(expected) => match values {
                Values::Exact => expected == value,
                Values::VariableNames => same_environment_name(expected, value),
            },
            Self::PathWithin(root) => holds(root, Path::new(value)),
        }
    }

    /// Find a single matcher that accepts exactly the values both of these matchers accept, an exact value compared as
    /// `values` says.
    fn intersect<'a>(&'a self, other: &'a Self, values: Values) -> Option<&'a Self> {
        match (self, other) {
            (Self::Exact(value), _) => other.allows_as(value, values).then_some(self),
            (_, Self::Exact(value)) => self.allows_as(value, values).then_some(other),
            (Self::PathWithin(left), Self::PathWithin(right)) => {
                if holds(right, left) {
                    Some(self)
                } else if holds(left, right) {
                    Some(other)
                } else {
                    None
                }
            }
        }
    }
}

/// How a dimension compares an exact value: as text, or as environment variable names, which on Windows are one name
/// in every case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Values {
    /// Equal text.
    Exact,
    /// The same environment variable on this host.
    VariableNames,
}

impl Values {
    /// How `capability`'s `dimension` compares its values: the key of reading the environment names a variable.
    fn of(capability: &CanonicalSymbolId, dimension: &str) -> Self {
        if dimension == "key" && host_capability(capability) == Some(HostCapability::EnvironmentRead) {
            Self::VariableNames
        } else {
            Self::Exact
        }
    }
}

/// Whether the granted folder `root` holds `path`. Both are resolved paths in the spelling the file system stores, so
/// their names are compared exactly: a Windows folder can keep names apart by case, and a grant on its `in` must not
/// hold its `IN`. Both lose a Windows path's verbatim prefix first, which a resolved path has and a folder named by a
/// person has not. A path that only the prefix can name, one without a text, a relative one and one that climbs lies in
/// no granted folder.
fn holds(root: &Path, path: &Path) -> bool {
    let spelled = |path: &Path| {
        let spelled = physical_spelling(path.to_str()?, MAIN_SEPARATOR).ok()?;
        Some(PathBuf::from(spelled.as_ref()))
    };
    match (spelled(root), spelled(path)) {
        (Some(root), Some(path)) => physical_path(&root) && physical_path(&path) && path.starts_with(root),
        _ => false,
    }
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
    /// Require exactly one actual value for this dimension. Missing or ambiguous evidence cannot authorize a use. An
    /// environment variable's key is compared as the host finds variables.
    fn allows(&self, request: &AuthorityRequest) -> bool {
        let mut values = request
            .requested_scope
            .iter()
            .filter(|(dimension, _)| dimension == &self.dimension)
            .map(|(_, value)| value);
        let compared = Values::of(&request.capability, &self.dimension);
        matches!((values.next(), values.next()), (Some(value), None) if self.matcher.allows_as(value, compared))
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
                        scope: intersect_scopes(capability, scope, limit)?,
                        capability: capability.clone(),
                    })
                })
            })
        })
    }
}

static UNSCOPED: [Vec<ScopeConstraint>; 1] = [Vec::new()];

/// Conjoin two alternative scopes of `capability`. A contradictory dimension makes the whole alternative unreachable.
fn intersect_scopes(
    capability: &CanonicalSymbolId,
    left: &[ScopeConstraint],
    right: &[ScopeConstraint],
) -> Option<Vec<ScopeConstraint>> {
    let mut matched = BTreeMap::<&str, &ScopeMatch>::new();
    for constraint in left.iter().chain(right) {
        let dimension = constraint.dimension.as_str();
        let matcher = match matched.get(dimension) {
            Some(prior) => prior.intersect(&constraint.matcher, Values::of(capability, dimension))?,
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

    /// Whether no restriction is active.
    pub fn is_unrestricted(&self) -> bool {
        self.0.is_none()
    }

    /// Narrow `grants` by every active restriction, as a ceiling narrows them: a capability a frame does not name is
    /// gone, and one it names keeps only the scope both allow.
    pub(super) fn narrow(&self, grants: Vec<ScopedGrant>) -> Vec<ScopedGrant> {
        let mut narrowed = grants;
        let mut scope = self;
        while let Some(frame) = scope.0.as_deref() {
            let limit = match &frame.grants {
                RestrictionGrants::Owned(grants) => grants,
                RestrictionGrants::Shared(grants) => grants.as_ref(),
            };
            let selected: AuthorityGrantSet = narrowed.into_iter().collect();
            narrowed = selected.intersect(Some(limit)).collect();
            scope = &frame.parent;
        }
        narrowed
    }

    /// What every active restriction together admits, as grants: the innermost restriction narrowed by each one above
    /// it. `None` when no restriction is active.
    pub(super) fn limit(&self) -> Option<Vec<ScopedGrant>> {
        let frame = self.0.as_deref()?;
        let innermost = match &frame.grants {
            RestrictionGrants::Owned(grants) => grants,
            RestrictionGrants::Shared(grants) => grants.as_ref(),
        };
        Some(frame.parent.narrow(innermost.intersect(None).collect()))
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
    use super::{ScopeMatch, Values};
    #[cfg(windows)]
    use std::path::Path;

    /// A grant holds its folder and what lies below it by the exact names: neither a sibling whose name starts with the
    /// folder's nor one that differs in case alone, which a case-sensitive folder can hold beside it.
    #[test]
    fn a_grant_compares_names_exactly() {
        let base = if cfg!(windows) { r"C:\work" } else { "/work" };
        let slash = std::path::MAIN_SEPARATOR;
        let grant = ScopeMatch::PathWithin(format!("{base}{slash}in").into());
        for held in ["in", "in/secret", "in/IN/secret"] {
            let path = format!("{base}/{held}").replace('/', &slash.to_string());
            assert!(grant.allows_as(&path, Values::Exact), "{path}");
        }
        for refused in ["IN", "IN/secret", "In/secret", "in2/secret", "other/in"] {
            let path = format!("{base}/{refused}").replace('/', &slash.to_string());
            assert!(!grant.allows_as(&path, Values::Exact), "{path}");
            assert_eq!(
                grant.intersect(&ScopeMatch::PathWithin(path.into()), Values::Exact),
                None
            );
        }
    }

    /// A Windows grant compares the verbatim forms of drive and network paths by their plain spelling.
    #[cfg(windows)]
    #[test]
    fn a_windows_grant_holds_the_verbatim_forms_of_its_paths() {
        for (root, held, refused) in [
            (r"C:\work\in", r"\\?\C:\work\in\file", r"\\?\C:\work\IN\file"),
            (
                r"\\host\share\in",
                r"\\?\UNC\host\share\in\file",
                r"\\?\UNC\host\share\IN\file",
            ),
        ] {
            let grant = ScopeMatch::PathWithin(root.into());
            assert!(grant.allows_as(held, Values::Exact), "{held}");
            assert!(!grant.allows_as(refused, Values::Exact), "{refused}");
        }
    }

    /// A path a program spells in another case lies in the grant once it is resolved as a file operation resolves it:
    /// the stored spelling of its deepest existing folder, joined with the names that do not exist yet.
    #[cfg(windows)]
    #[test]
    fn a_windows_grant_holds_a_path_spelled_in_another_case_once_it_is_resolved()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!("incan-authority-Case-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Granted").join("Inner"))?;
        std::fs::write(root.join("Granted").join("Inner").join("File.txt"), b"")?;
        let grant = ScopeMatch::PathWithin(incan_loaf_names::physical(&root.join("GRANTED"))?);
        let text = root.to_str().ok_or("the folder has no text")?.to_uppercase();
        for asked in [
            r"granted",
            r"GRANTED\inner\FILE.TXT",
            r"granted\INNER\new.txt",
            r"granted\new\Deeper\new.txt",
        ] {
            let asked = Path::new(&text).join(asked);
            let existing = asked
                .ancestors()
                .find(|folder| folder.exists())
                .ok_or("no folder of the path exists")?;
            let resolved = existing.canonicalize()?.join(asked.strip_prefix(existing)?);
            let resolved = resolved.to_str().ok_or("the path has no text")?;
            assert!(
                grant.allows_as(resolved.trim_end_matches('\\'), Values::Exact),
                "{resolved}"
            );
        }
        std::fs::remove_dir_all(&root)?;
        Ok(())
    }

    /// A Windows grant holds an operation's path in the spelling the system resolves it to, with the verbatim prefix,
    /// also where the folder's plain spelling is longer than 260 characters; it holds no path beside the folder, none
    /// that climbs out of it, and none that only the prefix can name.
    #[cfg(windows)]
    #[test]
    fn a_windows_grant_holds_the_resolved_spelling_of_its_paths() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!("incan-authority-spelling-{}", std::process::id()));
        for folder in [root.join("granted"), root.join("x".repeat(200)).join("y".repeat(200))] {
            let verbatim = |path: &Path| std::path::absolute(path).map(|path| format!(r"\\?\{}", path.display()));
            std::fs::create_dir_all(verbatim(&folder)?)?;
            std::fs::write(verbatim(&folder.join("file"))?, b"")?;
            let plain = incan_loaf_names::physical(Path::new(&verbatim(&folder)?))?;
            let grant = ScopeMatch::PathWithin(plain.clone());
            let resolved = Path::new(&verbatim(&folder.join("file"))?).canonicalize()?;
            let resolved = resolved.to_str().ok_or("the folder has no text")?;
            assert!(resolved.starts_with(r"\\?\"), "{resolved}");
            assert!(grant.allows_as(resolved, Values::Exact), "{resolved}");
            let resolved_grant = ScopeMatch::PathWithin(verbatim(&folder)?.into());
            let file = plain.join("file");
            assert!(resolved_grant.allows_as(file.to_str().ok_or("the file has no text")?, Values::Exact));
            assert_eq!(resolved_grant.intersect(&grant, Values::Exact), Some(&resolved_grant));
            for refused in [r"\..\other", r"\..\granted2\file", r"\nul", r"\file. "] {
                let path = format!("{}{refused}", verbatim(&folder)?);
                assert!(!grant.allows_as(&path, Values::Exact), "{path}");
            }
        }
        std::fs::remove_dir_all(format!(r"\\?\{}", root.display()))?;
        Ok(())
    }
}

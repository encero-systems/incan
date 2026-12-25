//! Resolved RFC 104 grants and task restrictions.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Component, MAIN_SEPARATOR, Path, PathBuf};
use std::sync::Arc;

use incan_loaf_names::path_spelling::physical_spelling;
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
            Self::PathWithin(root) => holds(root, Path::new(value)),
        }
    }

    /// Find a single matcher that accepts exactly the values both of these matchers accept.
    fn intersect<'a>(&'a self, other: &'a Self) -> Option<&'a Self> {
        match (self, other) {
            (Self::Exact(value), _) => other.allows(value).then_some(self),
            (_, Self::Exact(value)) => self.allows(value).then_some(other),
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

/// Whether the granted folder `root` holds `path`. Both lose a Windows path's verbatim prefix first, which a resolved
/// path has and a folder named by a person has not. A path that only the prefix can name, one without a text, a
/// relative one and one that climbs lies in no granted folder.
fn holds(root: &Path, path: &Path) -> bool {
    let spelled = |path: &Path| {
        let spelled = physical_spelling(path.to_str()?, MAIN_SEPARATOR).ok()?;
        Some(PathBuf::from(spelled.as_ref()))
    };
    match (spelled(root), spelled(path)) {
        (Some(root), Some(path)) => physical_path(&root) && physical_path(&path) && within(&path, &root, same_name),
        _ => false,
    }
}

/// Whether `path` is `root` or lies below it, comparing whole components with `same_name`, the host's rule for two
/// names of one file.
fn within(path: &Path, root: &Path, same_name: fn(&OsStr, &OsStr) -> bool) -> bool {
    let mut path = path.components();
    root.components().all(|root| {
        path.next()
            .is_some_and(|part| same_name(part.as_os_str(), root.as_os_str()))
    })
}

/// Whether two names are one file name on this host: where file names keep case, only equal names are.
#[cfg(not(windows))]
fn same_name(left: &OsStr, right: &OsStr) -> bool {
    left == right
}

/// Whether two names are one file name on Windows, by the system's own uppercase table, one UTF-16 unit at a time, as
/// its file systems compare names. Unicode's case rules join more names than that, the Kelvin sign and `k` among them,
/// so a grant compared by them would also hold another folder. Names that cannot be compared are not the same.
#[cfg(windows)]
fn same_name(left: &OsStr, right: &OsStr) -> bool {
    use std::os::windows::ffi::OsStrExt;

    /// The result of `CompareStringOrdinal` for two equal texts.
    const CSTR_EQUAL: i32 = 2;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CompareStringOrdinal(
            left: *const u16,
            left_length: i32,
            right: *const u16,
            right_length: i32,
            ignore_case: i32,
        ) -> i32;
    }

    if left == right {
        return true;
    }
    let left: Vec<u16> = left.encode_wide().collect();
    let right: Vec<u16> = right.encode_wide().collect();
    let (Ok(left_length), Ok(right_length)) = (i32::try_from(left.len()), i32::try_from(right.len())) else {
        return false;
    };
    // SAFETY: each pointer is valid for the number of units passed with it; the call keeps neither.
    let order = unsafe { CompareStringOrdinal(left.as_ptr(), left_length, right.as_ptr(), right_length, 1) };
    order == CSTR_EQUAL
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
    use super::within;
    use std::ffi::OsStr;
    use std::path::Path;

    /// Where file names are compared without case, a path spelled in another case is within its root, and a sibling
    /// whose name only starts with the root's is not; where case counts, the root's own spelling is required.
    #[test]
    fn a_path_in_another_case_is_within_its_root_where_case_is_ignored() {
        let ignoring: fn(&OsStr, &OsStr) -> bool = |left, right| left.eq_ignore_ascii_case(right);
        let keeping: fn(&OsStr, &OsStr) -> bool = |left, right| left == right;
        let root = Path::new("/Data/Reports");
        for path in ["/Data/Reports", "/data/reports/2026.txt", "/DATA/REPORTS/q1"] {
            assert!(within(Path::new(path), root, ignoring), "{path}");
        }
        for path in ["/data/reports2/q1", "/data", "/other/reports"] {
            assert!(!within(Path::new(path), root, ignoring), "{path}");
        }
        assert!(within(Path::new("/Data/Reports/q1"), root, keeping));
        assert!(!within(Path::new("/data/reports/q1"), root, keeping));
    }

    /// A Windows grant holds its folder in any case and no folder Windows keeps apart from it: each pair of names is
    /// decided as the file system decides it, by looking one up after creating the other.
    #[cfg(windows)]
    #[test]
    fn a_windows_grant_joins_only_the_names_the_file_system_joins() -> Result<(), Box<dyn std::error::Error>> {
        use super::{ScopeMatch, same_name};

        let root = std::env::temp_dir().join(format!("incan-authority-names-{}", std::process::id()));
        std::fs::create_dir_all(&root)?;
        let pairs = [
            ("k", "K", true),
            ("\u{e9}", "\u{c9}", true),
            ("\u{44f}", "\u{42f}", true),
            ("k", "\u{212a}", false),
            ("\u{df}", "\u{1e9e}", false),
            ("\u{3c9}", "\u{2126}", false),
            ("\u{e5}", "\u{212b}", false),
        ];
        let mut found = Vec::new();
        for (index, (created, asked, _)) in pairs.iter().enumerate() {
            let folder = root.join(index.to_string());
            std::fs::create_dir_all(folder.join(created))?;
            found.push(folder.join(asked).try_exists()?);
        }
        std::fs::remove_dir_all(&root)?;
        for ((created, asked, same), found) in pairs.into_iter().zip(found) {
            assert_eq!(found, same, "the file system on {created} and {asked}");
            assert_eq!(
                same_name(OsStr::new(created), OsStr::new(asked)),
                same,
                "{created} {asked}"
            );
            let grant = ScopeMatch::PathWithin(format!(r"C:\work\{created}").into());
            assert_eq!(
                grant.allows(&format!(r"C:\work\{asked}\file")),
                same,
                "{created} {asked}"
            );
        }
        Ok(())
    }

    /// A Windows grant holds an operation's path in the spelling the system resolves it to, with the verbatim prefix,
    /// also where the folder's plain spelling is longer than 260 characters; it holds no path beside the folder, none
    /// that climbs out of it, and none that only the prefix can name.
    #[cfg(windows)]
    #[test]
    fn a_windows_grant_holds_the_resolved_spelling_of_its_paths() -> Result<(), Box<dyn std::error::Error>> {
        use super::ScopeMatch;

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
            assert!(grant.allows(resolved), "{resolved}");
            let resolved_grant = ScopeMatch::PathWithin(verbatim(&folder)?.into());
            let file = plain.join("file");
            assert!(resolved_grant.allows(file.to_str().ok_or("the file has no text")?));
            assert_eq!(resolved_grant.intersect(&grant), Some(&resolved_grant));
            for refused in [r"\..\other", r"\..\granted2\file", r"\nul", r"\file. "] {
                let path = format!("{}{refused}", verbatim(&folder)?);
                assert!(!grant.allows(&path), "{path}");
            }
        }
        std::fs::remove_dir_all(format!(r"\\?\{}", root.display()))?;
        Ok(())
    }

    /// Two different names that no Unicode text can spell stay different names.
    #[cfg(windows)]
    #[test]
    fn two_names_without_a_text_are_not_one_name() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;

        let (left, right) = (OsString::from_wide(&[0xD800]), OsString::from_wide(&[0xD801]));
        assert!(super::same_name(&left, &left));
        assert!(!super::same_name(&left, &right));
    }
}

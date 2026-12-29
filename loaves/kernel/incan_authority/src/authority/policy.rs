//! Resolve invocation grant spellings and concrete scope values against checked declarations.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use incan_lang::lang::stdlib::HostCapability;

use crate::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolOrigin};

use super::{AuthorityGrantSet, ScopeConstraint, ScopeMatch, ScopedGrant};

/// How a checked scope dimension validates and normalizes a command line or manifest value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScopeValueKind {
    /// Literal text matched against the publisher's normalized attribute.
    Text,
    /// An exact signed integer, normalized to decimal.
    Integer,
    /// The literals `true` and `false`.
    Boolean,
    /// A physical filesystem root. The publisher supplies a resolved path underneath it.
    PhysicalPath,
}

/// One compiler-checked capability and its publisher's accepted scope dimensions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityGrantDeclaration {
    /// The compiler's exact declaration identity.
    pub identity: CanonicalSymbolId,
    /// Scope keys and their corresponding value rules, derived from the checked declaration.
    pub scope: BTreeMap<String, ScopeValueKind>,
}

/// Select a reserved host capability only when its canonical declaration belongs to the bundled package.
pub fn host_capability(identity: &CanonicalSymbolId) -> Option<HostCapability> {
    let SymbolOrigin::Package { library, module_path } = &identity.origin else {
        return None;
    };
    if identity.kind != SemanticSourceTargetKind::Capability {
        return None;
    }
    HostCapability::from_declaration(library, module_path, &identity.declaration_name)
}

/// Render the selected declaration's policy path, including the reserved spellings of bundled host capabilities.
pub fn capability_policy_path(identity: &CanonicalSymbolId) -> String {
    host_capability(identity).map_or_else(
        || identity.declaration_path(),
        |capability| capability.policy_path().to_owned(),
    )
}

/// Resolve one checked source restriction against actual evaluated attributes.
pub fn resolve_restriction(
    declaration: CapabilityGrantDeclaration,
    values: &[&str],
    directory: &Path,
) -> Result<ScopedGrant, GrantPolicyError> {
    let path = capability_policy_path(&declaration.identity);
    let mut matched = Vec::new();
    let mut seen = BTreeSet::new();
    let mut pairs = values.chunks_exact(2);
    for pair in &mut pairs {
        let [key, value] = pair else {
            return Err(GrantPolicyError::InvalidGrant);
        };
        let kind = declaration
            .scope
            .get(*key)
            .ok_or_else(|| GrantPolicyError::UnknownDimension {
                capability: path.clone(),
                dimension: (*key).to_owned(),
            })?;
        if !seen.insert(*key) {
            return Err(GrantPolicyError::RepeatedDimension {
                capability: path,
                dimension: (*key).to_owned(),
            });
        }
        let matcher = scope_value(*kind, value, directory).ok_or_else(|| GrantPolicyError::InvalidValue {
            capability: path.clone(),
            dimension: (*key).to_owned(),
        })?;
        matched.push(ScopeConstraint {
            dimension: (*key).to_owned(),
            matcher,
        });
    }
    if !pairs.remainder().is_empty() || declaration.identity.kind != SemanticSourceTargetKind::Capability {
        return Err(GrantPolicyError::InvalidGrant);
    }
    Ok(ScopedGrant {
        capability: declaration.identity,
        scope: matched,
    })
}

/// Stable tooling diagnostic for a refused grant whose declared capability needs its full name.
pub const UNQUALIFIED_CAPABILITY_CODE: &str = "INCAN-C0002";

/// A checked grant declaration or a conflict that prevents it from being named by policy.
#[derive(Debug, Default)]
pub struct GrantCatalog(BTreeMap<String, Option<CapabilityGrantDeclaration>>);

/// A policy entry could not be resolved to a complete checked grant.
#[derive(Debug, PartialEq, Eq)]
pub enum GrantPolicyError {
    /// The policy expression has no capability or no named value after a scope separator.
    InvalidGrant,
    /// A policy names a capability absent from the selected executable's declarations.
    UnknownCapability(String),
    /// A grant uses a shorter suffix of one uniquely named, checked package capability; it is still refused.
    UnqualifiedCapability {
        /// The unrecognized capability name supplied by the grant, without scope values.
        written: String,
        /// The capability's declaration name.
        declared_name: String,
        /// The one full policy name the grant must use.
        qualified: String,
    },
    /// Two distinct declarations share this spelling in the selected executable.
    AmbiguousCapability(String),
    /// An input to the catalog was not a capability declaration.
    InvalidDeclaration(String),
    /// The selected declaration does not define this dimension.
    UnknownDimension { capability: String, dimension: String },
    /// The same constraint was supplied more than once for this grant.
    RepeatedDimension { capability: String, dimension: String },
    /// A recognized scope value could not be validated or physically resolved.
    InvalidValue { capability: String, dimension: String },
    /// A ceiling term the executable does not declare directly follows a path of `scoped`, and that path with a comma
    /// and the term added also names an existing path, so the line reads two ways.
    CommaInPath { capability: String, scoped: String },
}

impl GrantCatalog {
    /// Index the checked declaration path. Re-exports of the same declaration do not make a spelling ambiguous.
    pub fn insert(&mut self, declaration: CapabilityGrantDeclaration) -> Result<(), GrantPolicyError> {
        let path = capability_policy_path(&declaration.identity);
        if declaration.identity.kind != SemanticSourceTargetKind::Capability {
            return Err(GrantPolicyError::InvalidDeclaration(path));
        }
        match self.0.entry(path) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(Some(declaration));
            }
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                if slot.get().as_ref() != Some(&declaration) {
                    slot.insert(None);
                }
            }
        }
        Ok(())
    }

    /// Resolve separate policy values. A value may contain comma-separated grants or further dimensions.
    ///
    /// Filesystem scope is relative to the supplying policy's directory. Resolve CLI and manifest sources with
    /// their own directories before constructing the invocation's grant set.
    pub fn resolve(&self, value: &str, directory: &Path) -> Result<Vec<ScopedGrant>, GrantPolicyError> {
        self.resolve_terms(value, directory, false)
    }

    /// Resolve a ceiling's value as [`Self::resolve`] does, except that a grant of a capability the executable does
    /// not declare is left out with its scope: a ceiling bounds what the program may do, and the program cannot use
    /// a capability it does not declare, so such a grant bounds nothing. Only a term shaped as a capability path
    /// ([`capability_shaped`]) is left out: a bare word is what remains of a scope value that held a comma, such as
    /// `host.fs.read:path=/srv/a,b`, and leaving it out would bound the ceiling to a path the host did not name. A term
    /// that directly follows a path is left out only when that path, a comma and the term name no existing path: a
    /// path grant names an existing path, so only then is the line read one way. Every other fault refuses as in
    /// `resolve`.
    pub fn resolve_bound(&self, value: &str, directory: &Path) -> Result<Vec<ScopedGrant>, GrantPolicyError> {
        self.resolve_terms(value, directory, true)
    }

    /// Resolve the grants of one policy value; `skip_undeclared` leaves out a grant of a capability the catalog lacks.
    fn resolve_terms(
        &self,
        value: &str,
        directory: &Path,
        skip_undeclared: bool,
    ) -> Result<Vec<ScopedGrant>, GrantPolicyError> {
        let mut terms = value.split(',').peekable();
        let mut grants = Vec::new();
        // The capability and the value of the path that ends the previous term, which a comma may have split.
        let mut last_path: Option<(&str, &str)> = None;
        while let Some(written) = terms.next() {
            let term = written.trim_start();
            let (path, first_scope) = term
                .split_once(':')
                .map_or((term, None), |(path, scope)| (path, Some(scope)));
            if path.is_empty() || path.contains('=') {
                return Err(GrantPolicyError::InvalidGrant);
            }
            let declaration = match self.lookup(path) {
                Err(GrantPolicyError::UnknownCapability(_)) if skip_undeclared && capability_shaped(path) => {
                    if let Some((scoped, before)) = last_path
                        && scope_value(ScopeValueKind::PhysicalPath, &format!("{before},{written}"), directory)
                            .is_some()
                    {
                        return Err(GrantPolicyError::CommaInPath {
                            capability: path.to_owned(),
                            scoped: scoped.to_owned(),
                        });
                    }
                    last_path = None;
                    while terms.next_if(|next| scope_continuation(next.trim_start())).is_some() {}
                    continue;
                }
                Err(GrantPolicyError::UnknownCapability(path)) => return Err(self.unknown_capability(path)),
                found => found?,
            };
            let mut dimensions = BTreeSet::new();
            let mut scope = Vec::new();
            last_path = None;
            if let Some(first) = first_scope {
                scope.push(checked_scope(path, declaration, first, directory, &mut dimensions)?);
                last_path = path_value(declaration, first).map(|value| (path, value));
                while terms.peek().is_some_and(|next| scope_continuation(next.trim_start())) {
                    if let Some(next) = terms.next().map(str::trim_start) {
                        scope.push(checked_scope(path, declaration, next, directory, &mut dimensions)?);
                        last_path = path_value(declaration, next).map(|value| (path, value));
                    }
                }
            }
            grants.push(ScopedGrant {
                capability: declaration.identity.clone(),
                scope,
            });
        }
        Ok(grants)
    }

    /// Resolve a manifest or CLI value set with one physical base directory.
    pub fn resolve_set(&self, values: &[String], directory: &Path) -> Result<AuthorityGrantSet, GrantPolicyError> {
        let mut grants = Vec::new();
        for value in values {
            grants.extend(self.resolve(value, directory)?);
        }
        Ok(grants.into_iter().collect())
    }

    /// Select exactly one declaration from the retained executable scope.
    fn lookup(&self, path: &str) -> Result<&CapabilityGrantDeclaration, GrantPolicyError> {
        match self.0.get(path) {
            Some(Some(declaration)) => Ok(declaration),
            Some(None) => Err(GrantPolicyError::AmbiguousCapability(path.to_owned())),
            None => Err(GrantPolicyError::UnknownCapability(path.to_owned())),
        }
    }

    /// Explain the first fatal unknown-name error with one borrowed catalog scan. Only a unique package declaration
    /// ending in the written name supplies a remedy; standalone, host and ambiguous declarations do not. This path
    /// always returns an error, so a launch never repeats the scan for later grant terms.
    fn unknown_capability(&self, written: String) -> GrantPolicyError {
        let mut candidates = self.0.iter().filter(|(full, _)| {
            full.strip_suffix(written.as_str())
                .is_some_and(|prefix| prefix.ends_with('.'))
        });
        let Some((full, Some(declaration))) = candidates.next() else {
            return GrantPolicyError::UnknownCapability(written);
        };
        if candidates.next().is_some() {
            return GrantPolicyError::UnknownCapability(written);
        }
        if !matches!(declaration.identity.origin, SymbolOrigin::Package { .. })
            || host_capability(&declaration.identity).is_some()
        {
            return GrantPolicyError::UnknownCapability(written);
        }
        GrantPolicyError::UnqualifiedCapability {
            written,
            declared_name: declaration.identity.declaration_name.clone(),
            qualified: full.to_string(),
        }
    }
}

/// Whether `path` has the shape of a capability path: two or more dot-separated names of letters, digits, `_` and `-`.
fn capability_shaped(path: &str) -> bool {
    path.contains('.')
        && path.split('.').all(|name| {
            !name.is_empty()
                && name
                    .chars()
                    .all(|character| character.is_alphanumeric() || character == '_' || character == '-')
        })
}

/// The value of a scope term `key=value` whose dimension the declaration takes as a path; `None` for any other.
fn path_value<'a>(declaration: &CapabilityGrantDeclaration, term: &'a str) -> Option<&'a str> {
    let (key, value) = term.split_once('=')?;
    (declaration.scope.get(key) == Some(&ScopeValueKind::PhysicalPath)).then_some(value)
}

/// Distinguish `key=value` continuing a scope from `capability:key=value` starting a grant.
fn scope_continuation(term: &str) -> bool {
    term.split_once('=').is_some_and(|(key, _)| !key.contains(':'))
}

/// Validate a named constraint against its declaration. Policy errors avoid echoing the supplied value.
fn checked_scope(
    path: &str,
    declaration: &CapabilityGrantDeclaration,
    term: &str,
    directory: &Path,
    seen: &mut BTreeSet<String>,
) -> Result<ScopeConstraint, GrantPolicyError> {
    let (key, value) = term.split_once('=').ok_or(GrantPolicyError::InvalidGrant)?;
    let (dimension, kind) = declaration
        .scope
        .get_key_value(key)
        .ok_or_else(|| GrantPolicyError::UnknownDimension {
            capability: path.to_owned(),
            dimension: key.to_owned(),
        })?;
    if !seen.insert(dimension.clone()) {
        return Err(GrantPolicyError::RepeatedDimension {
            capability: path.to_owned(),
            dimension: dimension.clone(),
        });
    }
    let matcher = scope_value(*kind, value, directory).ok_or_else(|| GrantPolicyError::InvalidValue {
        capability: path.to_owned(),
        dimension: dimension.clone(),
    })?;
    Ok(ScopeConstraint {
        dimension: dimension.clone(),
        matcher,
    })
}

/// Whether `path` names a drive but no folder on it from the root, as `C:in` does. Windows reads it from the folder the
/// process last used on that drive, so it would grant a folder that the policy does not name. No Unix path is one.
fn drive_relative(path: &Path) -> bool {
    matches!(path.components().next(), Some(Component::Prefix(_))) && !path.has_root()
}

/// Convert an authored value to the same representation used to match the publisher's operation.
fn scope_value(kind: ScopeValueKind, value: &str, directory: &Path) -> Option<ScopeMatch> {
    match kind {
        ScopeValueKind::Text => Some(ScopeMatch::Exact(value.to_owned())),
        ScopeValueKind::Integer => Some(ScopeMatch::Exact(value.parse::<i64>().ok()?.to_string())),
        ScopeValueKind::Boolean => Some(ScopeMatch::Exact(value.parse::<bool>().ok()?.to_string())),
        ScopeValueKind::PhysicalPath if value.is_empty() || drive_relative(Path::new(value)) => None,
        ScopeValueKind::PhysicalPath => {
            let physical = incan_loaf_names::physical(&directory.join(value)).ok()?;
            physical.to_str()?;
            Some(ScopeMatch::PathWithin(physical))
        }
    }
}

impl fmt::Display for GrantPolicyError {
    /// Render a grant refusal without echoing scope values; a unique package-name correction gives one remedy.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidGrant => f.write_str("expected a capability grant with optional name=value scope"),
            Self::UnknownCapability(path) => write!(f, "unknown capability `{path}`"),
            Self::UnqualifiedCapability {
                written,
                declared_name,
                qualified,
            } => write!(
                f,
                "{UNQUALIFIED_CAPABILITY_CODE}: unknown capability `{written}`; capability `{declared_name}` must be granted as `{qualified}`"
            ),
            Self::AmbiguousCapability(path) => write!(f, "ambiguous capability `{path}`"),
            Self::InvalidDeclaration(path) => write!(f, "`{path}` is not a capability declaration"),
            Self::UnknownDimension { capability, dimension } => {
                write!(f, "capability `{capability}` has no `{dimension}` scope")
            }
            Self::RepeatedDimension { capability, dimension } => {
                write!(f, "capability `{capability}` repeats the `{dimension}` scope")
            }
            Self::InvalidValue { capability, dimension } => {
                write!(f, "invalid `{dimension}` scope for capability `{capability}`")
            }
            Self::CommaInPath { capability, scoped } => write!(
                f,
                "`{capability}` follows a path of `{scoped}`, and that path with `,{capability}` added names an \
                 existing path too, so the ceiling reads either as that longer path or as a capability this program \
                 does not declare; a ceiling value cannot hold a comma: grant the folder above it or rename the path"
            ),
        }
    }
}

impl std::error::Error for GrantPolicyError {}

#[cfg(test)]
mod tests;

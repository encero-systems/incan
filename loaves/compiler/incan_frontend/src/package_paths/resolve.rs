//! Resolve a package declaration's stable path to the identity its library declares now.
//!
//! A path names a top-level declaration as its library's declaration row is keyed, then members by name. The current
//! identity of the top-level declaration is read from the library's identity graph, or, for one the library does not
//! export, from its declaration row; a member's from its owner's layout, built as an install builds it. Only the
//! records of the declarations the path names are read, and the index keeps each it read.

use incan_semantics_core::stable_identity::package_path::PackageDeclarationPath;
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolOrigin};

use super::write::declared_members;
use crate::library_manifest::declaration_key;
use crate::loaf_index::LoafIndexError;
use crate::typechecker::TypeChecker;

/// Why a package identity has no stable path, or a stable path no current identity. Each refusal leaves the record that
/// names it to be checked again; none is an error of the build.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PackagePathRefusal {
    /// The identity is not a package declaration.
    #[error("not a package declaration")]
    NotPackage,
    /// The identity is a scoped binding (a parameter, receiver or generic binder) of a package declaration.
    #[error("a scoped binding of a package declaration has no path")]
    Binder,
    /// The member's owner is not known to the checker that recorded it.
    #[error("the member's owner is unknown")]
    NoOwner,
    /// The path names a member below a member.
    #[error("a member below a member has no path")]
    Nested,
    /// No current declaration has the path.
    #[error("no declaration has the path")]
    Absent,
    /// More than one current declaration has the path: an overload the path does not tell apart.
    #[error("more than one declaration has the path")]
    Ambiguous,
    /// No indexed Loaf is the package the path starts in.
    #[error("no indexed Loaf is the package `{0}`")]
    LoafAbsent(String),
    /// More than one indexed Loaf is the package the path starts in; each is named.
    #[error("more than one indexed Loaf is the package `{library}`: {}", keys.join(", "))]
    LoafAmbiguous { library: String, keys: Vec<String> },
    /// The library's records could not be read.
    #[error("the library's records are unreadable: {0}")]
    Unreadable(String),
}

impl PackagePathRefusal {
    /// The refusal's name, as a trace counts it.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::NotPackage => "not-package",
            Self::Binder => "binder",
            Self::NoOwner => "no-owner",
            Self::Nested => "nested",
            Self::Absent | Self::LoafAbsent(_) => "absent",
            Self::Ambiguous | Self::LoafAmbiguous { .. } => "ambiguous",
            Self::Unreadable(_) => "unreadable",
        }
    }
}

impl From<LoafIndexError> for PackagePathRefusal {
    fn from(error: LoafIndexError) -> Self {
        Self::Unreadable(error.to_string())
    }
}

impl TypeChecker {
    /// The identity the library declares now at `path`, read from this checker's Loaf index. A method step names the
    /// one method of its name whose overload signature, as the Loaf lays its owner out, is the step's.
    pub fn resolve_package_path(&self, path: &PackageDeclarationPath) -> Result<CanonicalSymbolId, PackagePathRefusal> {
        let (library, _) = path.package().ok_or(PackagePathRefusal::NotPackage)?;
        let key = self.package_key(library)?;
        let top = PackageDeclarationPath::new(path.declaration().clone(), Vec::new())
            .ok_or(PackagePathRefusal::NotPackage)?;
        let owner = self.current_top_level(key, &top)?;
        match path.steps() {
            [] => Ok(owner),
            [step] if step.generated => Ok(owner.generated_member(step.name.clone(), step.kind.clone())),
            [step] => {
                let owner = self.package_owner(key, &owner)?;
                if step.kind != SemanticSourceTargetKind::Method {
                    return single(
                        declared_members(owner.layout())
                            .into_iter()
                            .filter(|member| path.names(member, None))
                            .cloned(),
                    );
                }
                let mut found = Vec::new();
                for method in owner.methods(&step.name) {
                    let Some(identity) = &method.identity else { continue };
                    if path.names(identity, owner.overload_signature(method)?.as_ref()) {
                        found.push(identity.clone());
                    }
                }
                single(found.into_iter())
            }
            _ => Err(PackagePathRefusal::Nested),
        }
    }

    /// The key of the one indexed Loaf whose package is `library`.
    pub(super) fn package_key(&self, library: &str) -> Result<&str, PackagePathRefusal> {
        match self.loaves.package_keys(library) {
            [] => Err(PackagePathRefusal::LoafAbsent(library.to_owned())),
            [key] => Ok(key.as_str()),
            keys => Err(PackagePathRefusal::LoafAmbiguous {
                library: library.to_owned(),
                keys: keys.to_vec(),
            }),
        }
    }

    /// The current identity of a top-level declaration: an export's from the identity graph, otherwise its declaration
    /// row's, at the row's anchor.
    fn current_top_level(
        &self,
        key: &str,
        path: &PackageDeclarationPath,
    ) -> Result<CanonicalSymbolId, PackagePathRefusal> {
        let record = self.loaves.install_record(key)?;
        let graph = match &record {
            Some(record) => Some(&record.identity_graph.exports),
            None => self
                .loaves
                .manifest(key)
                .map(|manifest| &manifest.contract_metadata.identity_graph.exports),
        };
        let exported = graph
            .into_iter()
            .flatten()
            .filter_map(|export| Some((export.canonical.as_ref()?.hydrate()?, export.source_signature.as_ref())))
            .filter(|(identity, signature)| path.names(identity, *signature))
            .map(|(identity, _)| identity);
        match single(exported) {
            Err(PackagePathRefusal::Absent) => {}
            found => return found,
        }
        let unplaced = placed(path, HirSourceSpan::new(0, 0)).ok_or(PackagePathRefusal::NotPackage)?;
        let row =
            declaration_key(&unplaced, path.declaration().signature.clone()).ok_or(PackagePathRefusal::NotPackage)?;
        let declaration = self
            .loaves
            .scoped_declaration(key, &row)?
            .ok_or(PackagePathRefusal::Absent)?;
        placed(path, declaration.anchor_span()).ok_or(PackagePathRefusal::NotPackage)
    }
}

/// The top-level declaration `path` names, at `span`.
fn placed(path: &PackageDeclarationPath, span: HirSourceSpan) -> Option<CanonicalSymbolId> {
    let declaration = path.declaration();
    matches!(declaration.origin, SymbolOrigin::Package { .. }).then(|| CanonicalSymbolId {
        namespace: declaration.namespace,
        origin: declaration.origin.clone(),
        declaration_name: declaration.declaration_name.clone(),
        kind: declaration.kind.clone(),
        scope_discriminant: None,
        declaration_span: span,
    })
}

/// The one identity of `found`, counting identical candidates once.
fn single(found: impl Iterator<Item = CanonicalSymbolId>) -> Result<CanonicalSymbolId, PackagePathRefusal> {
    let mut found = found.collect::<Vec<_>>();
    found.sort();
    found.dedup();
    match found.len() {
        0 => Err(PackagePathRefusal::Absent),
        1 => Ok(found.remove(0)),
        _ => Err(PackagePathRefusal::Ambiguous),
    }
}

//! The signature a stable path gives one of a package type's overloaded methods, so that the path names that overload
//! and not every method of its name. The writer and the resolver read it the same way: from the layout the Loaf's
//! records give the owner, with the nominal names the Loaf's identity graph publishes, and nothing of either checker's
//! own scope. A path a consumer wrote therefore resolves in a checker that holds nothing but the Loaves.

use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use incan_semantics_core::stable_identity::DeclarationSignature;
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};

use super::PackagePathRefusal;
use crate::symbols::{MethodInfo, SymbolKind, TypeInfo};
use crate::typechecker::TypeChecker;

/// A package type or trait as its Loaf's records lay it out. The nominal names the Loaf publishes are read at the
/// first signature asked for, so a path that names a field or a single method reads only the layout.
pub(super) struct PackageOwner<'a> {
    checker: &'a TypeChecker,
    key: &'a str,
    owner: CanonicalSymbolId,
    layout: SymbolKind,
    nominals: OnceCell<BTreeMap<String, CanonicalSymbolId>>,
}

impl TypeChecker {
    /// `owner` as the Loaf indexed as `key` lays it out.
    pub(super) fn package_owner<'a>(
        &'a self,
        key: &'a str,
        owner: &CanonicalSymbolId,
    ) -> Result<PackageOwner<'a>, PackagePathRefusal> {
        let layout = self
            .package_owner_layout(key, owner)
            .ok_or(PackagePathRefusal::Absent)?;
        Ok(PackageOwner {
            checker: self,
            key,
            owner: owner.clone(),
            layout,
            nominals: OnceCell::new(),
        })
    }

    /// The nominal types the Loaf indexed as `key` publishes, by declared name; a name two of them share names neither.
    fn published_nominals(&self, key: &str) -> Result<BTreeMap<String, CanonicalSymbolId>, PackagePathRefusal> {
        let record = self.loaves.install_record(key)?;
        let exports = match &record {
            Some(record) => Some(&record.identity_graph.exports),
            None => self
                .loaves
                .manifest(key)
                .map(|manifest| &manifest.contract_metadata.identity_graph.exports),
        };
        let mut nominals = BTreeMap::new();
        let mut shared = Vec::new();
        for identity in exports
            .into_iter()
            .flatten()
            .filter_map(|export| export.canonical.as_ref()?.hydrate())
            .filter(|identity| is_nominal(&identity.kind))
        {
            match nominals.entry(identity.declaration_name.clone()) {
                Entry::Vacant(entry) => {
                    entry.insert(identity);
                }
                Entry::Occupied(entry) if *entry.get() != identity => shared.push(entry.key().clone()),
                Entry::Occupied(_) => {}
            }
        }
        for name in shared {
            nominals.remove(&name);
        }
        Ok(nominals)
    }
}

impl PackageOwner<'_> {
    /// The layout's members, as [`super::write::declared_members`] lists them.
    pub(super) fn layout(&self) -> &SymbolKind {
        &self.layout
    }

    /// The distinct methods the owner declares under `name`, overloads included.
    pub(super) fn methods(&self, name: &str) -> Vec<&MethodInfo> {
        let (methods, overloads) = match &self.layout {
            SymbolKind::Type(TypeInfo::Model(info)) => (&info.methods, Some(&info.method_overloads)),
            SymbolKind::Type(TypeInfo::Class(info)) => (&info.methods, Some(&info.method_overloads)),
            SymbolKind::Type(TypeInfo::Enum(info)) => (&info.methods, Some(&info.method_overloads)),
            SymbolKind::Type(TypeInfo::Newtype(info)) => (&info.methods, Some(&info.method_overloads)),
            SymbolKind::Trait(info) => (&info.methods, None),
            _ => return Vec::new(),
        };
        let mut found = Vec::<&MethodInfo>::new();
        for method in methods
            .get(name)
            .into_iter()
            .chain(overloads.and_then(|groups| groups.get(name)).into_iter().flatten())
        {
            if !found.iter().any(|other| other.identity == method.identity) {
                found.push(method);
            }
        }
        found
    }

    /// The signature of `method`, one of the owner's methods: none when it is the only method of its name, or when its
    /// signature names a type the Loaf does not publish.
    pub(super) fn overload_signature(
        &self,
        method: &MethodInfo,
    ) -> Result<Option<DeclarationSignature>, PackagePathRefusal> {
        let Some(identity) = method.identity.as_ref() else {
            return Ok(None);
        };
        if self.methods(&identity.declaration_name).len() < 2 {
            return Ok(None);
        }
        let nominals = match self.nominals.get() {
            Some(nominals) => nominals,
            None => {
                let read = self.checker.published_nominals(self.key)?;
                self.nominals.get_or_init(|| read)
            }
        };
        Ok(TypeChecker::package_method_signature(
            method,
            &self.owner,
            self.type_params(),
            nominals,
        ))
    }

    /// The type parameters the owner's method signatures can name.
    fn type_params(&self) -> &[String] {
        match &self.layout {
            SymbolKind::Type(TypeInfo::Model(info)) => &info.type_params,
            SymbolKind::Type(TypeInfo::Class(info)) => &info.type_params,
            SymbolKind::Type(TypeInfo::Enum(info)) => &info.type_params,
            SymbolKind::Type(TypeInfo::Newtype(info)) => &info.type_params,
            SymbolKind::Trait(info) => &info.type_params,
            _ => &[],
        }
    }
}

/// Whether a declaration of `kind` is a nominal type a method signature can name.
fn is_nominal(kind: &SemanticSourceTargetKind) -> bool {
    matches!(
        kind,
        SemanticSourceTargetKind::Model
            | SemanticSourceTargetKind::Class
            | SemanticSourceTargetKind::Enum
            | SemanticSourceTargetKind::Newtype
            | SemanticSourceTargetKind::Trait
    )
}

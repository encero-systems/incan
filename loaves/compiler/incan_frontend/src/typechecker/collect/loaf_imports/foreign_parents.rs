//! How a published class names a parent that another Loaf declares.
//!
//! A class names its parent as its own module spells it, and a consumer resolves such a spelling among the declarations
//! of the package that published the class. That fails for a parent which the module imports from another package. So a
//! published class names that parent by the package that declares it and its public path there, and the install record
//! counts the parent among the foreign types that the Loaf's declarations need. A consumer then lays the parent out as
//! it does any foreign type of a published signature, and every walk to an ancestor's members and traits reaches it.

use super::{
    CanonicalSymbolId, LibraryManifest, NominalTypeOriginExport, SymbolOrigin, TypeChecker,
    canonical_public_library_type_name, export_public_name,
};
use crate::api_metadata::ApiDeclaration;
use crate::library_manifest::CanonicalIdentityExport;
use crate::typechecker::split_canonical_public_library_type_name;

impl TypeChecker {
    /// The name under which a public class of this module publishes its parent: `parent` itself, or the parent's
    /// package and public path when another Loaf declares it.
    pub(crate) fn published_parent_name(&self, parent: &str) -> String {
        self.foreign_parent_name(parent).unwrap_or_else(|| parent.to_owned())
    }

    /// The package and public path of the class that `parent` names, when another Loaf declares it.
    fn foreign_parent_name(&self, parent: &str) -> Option<String> {
        let canonical = self.symbols.module_type_identity(parent)?;
        let SymbolOrigin::Package { library, .. } = &canonical.origin else {
            return None;
        };
        let (_, record) = self.install_declaring_loaf(canonical)?;
        let export = record.identity_graph.public_nominal(canonical)?;
        Some(canonical_public_library_type_name(library, &export_public_name(export)))
    }

    /// The origins of the parents that another Loaf declares, for the classes that `manifest` publishes.
    pub(super) fn foreign_parent_origins(&self, manifest: &LibraryManifest) -> Vec<NominalTypeOriginExport> {
        let modules = manifest.contract_metadata.api.iter().flat_map(|api| &api.modules);
        let declared = modules
            .flat_map(|module| &module.declarations)
            .filter_map(|declaration| match declaration {
                ApiDeclaration::Class(class) => class.extends.as_deref(),
                _ => None,
            });
        manifest
            .exports
            .classes
            .iter()
            .filter_map(|class| class.extends.as_deref())
            .chain(declared)
            .filter_map(|parent| self.published_parent_origin(parent))
            .collect()
    }

    /// Read the origin of a parent back from its published name.
    fn published_parent_origin(&self, parent: &str) -> Option<NominalTypeOriginExport> {
        let (package, public_name) = split_canonical_public_library_type_name(parent)?;
        let public_path = std::iter::once(package)
            .chain(public_name.split("::"))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        self.loaves
            .package_names()
            .filter(|(_, name)| *name == package)
            .find_map(|(key, _)| {
                let record = self.prepared_install_record(key)?;
                let canonical = record.identity_graph.canonical_for_public_path(&public_path)?;
                Some(NominalTypeOriginExport {
                    provider: self.loaves.package_identity(key).ok()??.clone(),
                    canonical: CanonicalIdentityExport::from_canonical(package, &canonical)?,
                })
            })
    }
}

/// The spelling that a published class uses for the parent `canonical`, when this consumer binds the parent's package
/// under another key and so knows the parent as `qualified`.
pub(super) fn published_parent_spelling(canonical: &CanonicalSymbolId, qualified: &str) -> Option<String> {
    let SymbolOrigin::Package { library, .. } = &canonical.origin else {
        return None;
    };
    let (key, public_name) = split_canonical_public_library_type_name(qualified)?;
    (key != library).then(|| canonical_public_library_type_name(library, public_name))
}

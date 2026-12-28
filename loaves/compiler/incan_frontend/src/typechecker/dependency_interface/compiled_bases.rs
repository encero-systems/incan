//! Compiled-library tables shared by every module selecting the same dependency set in one check.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use super::{ModuleDependencyInterface, NominalBoundTable, TraitInfo, TransitiveLayout, TypeChecker, TypeInfo};
use crate::diagnostics::CompileError;
use crate::typechecker::TypeAliasTarget;
use crate::typechecker::collect::declaration_scopes::RegisteredLibraries;

/// A build's exact compiled dependency sets. The owning preparation cache fixes the admitted LoafIndex.
pub(super) type CompiledBases = Arc<Mutex<HashMap<Vec<String>, Arc<OnceLock<Arc<CompiledBase>>>>>>;

/// Immutable results of the existing compiled-library installer. Layout cells remain shared and lazy.
#[derive(Debug)]
pub(super) struct CompiledBase {
    identities: Arc<super::super::public_library_types::LibraryIdentityBase>,
    types: Arc<HashMap<String, Vec<TransitiveLayout<TypeInfo>>>>,
    traits: Arc<HashMap<String, Vec<TransitiveLayout<TraitInfo>>>>,
    aliases: Arc<HashMap<String, TypeAliasTarget>>,
    bounds: NominalBoundTable,
    cached: Arc<HashMap<String, ()>>,
    registered: RegisteredLibraries,
    remappings: HashMap<String, Arc<HashMap<String, String>>>,
    errors: Vec<CompileError>,
}

#[cfg(test)]
mod tests {
    use super::super::{source_layouts::append_layouts, stable_encoding::stable_encode};
    use super::{Arc, HashMap, TypeChecker};

    /// The shared base preserves every identity's meaning and each layout multiset of the per-module installer.
    /// A second consumer of the same closure shares the prepared maps instead of replaying their rows.
    #[test]
    fn compiled_bases_preserve_installed_rows() -> Result<(), Box<dyn std::error::Error>> {
        canonical_binding_index_tracks_its_owners();
        let directory = tempfile::tempdir()?;
        let loaves = crate::typechecker::collect::loaf_imports::lazy_layout_tests::shapes(directory.path())?;
        let source = "from pub::shapes import Outer\nfrom pub::base import Inner\n\npub model Other:\n    pub name: str\n\npub def make() -> Outer:\n    return Outer(inner=Inner(value=1))\n";
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut provider = TypeChecker::new();
        provider.set_loaves(Arc::clone(&loaves));
        provider.set_current_module_path(Some(vec!["provider".into()]));
        provider
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let interface = provider.seal_current_module_dependency_interface(
            "provider",
            &program,
            crate::module::exported_symbols(&program).into(),
            true,
        );
        let cache = provider.dependency_interface_preparation_cache.clone();
        let mut reference = TypeChecker::new();
        reference.set_loaves(Arc::clone(&loaves));
        reference.set_dependency_interface_preparation_cache(cache.clone());
        append_layouts(&mut reference.transitive_pub_types, &interface.transitive_public_types);
        append_layouts(
            &mut reference.transitive_pub_traits,
            &interface.transitive_public_traits,
        );
        for library in interface.compiled_libraries.iter() {
            reference.cache_transitive_pub_export_semantics(library);
        }
        for (name, identity) in interface.public_library_type_identities.iter() {
            reference.public_library_type_identities.install_scoped(name, identity);
        }
        let mut actual = TypeChecker::new();
        actual.set_loaves(Arc::clone(&loaves));
        actual.set_dependency_interface_preparation_cache(cache.clone());
        actual.install_dependency_interfaces(&[Arc::clone(&interface)]);
        assert_eq!(
            actual.public_library_type_identities.iter().collect::<HashMap<_, _>>(),
            reference
                .public_library_type_identities
                .iter()
                .collect::<HashMap<_, _>>()
        );
        let types = |checker: &TypeChecker| {
            checker
                .transitive_pub_types
                .iter()
                .map(|(name, layouts)| {
                    let mut rows = layouts
                        .iter()
                        .map(|layout| stable_encode(&layout.get(checker)))
                        .collect::<Vec<_>>();
                    rows.sort();
                    (name.clone(), rows)
                })
                .collect::<HashMap<_, _>>()
        };
        assert_eq!(types(&actual), types(&reference));
        let mut second = TypeChecker::new();
        second.set_loaves(loaves);
        second.set_dependency_interface_preparation_cache(cache.clone());
        second.install_dependency_interfaces(&[interface]);
        let bases = cache.compiled_bases.lock().map_err(|error| error.to_string())?;
        assert_eq!(bases.len(), 1);
        assert_eq!(types(&actual), types(&second));
        Ok(())
    }

    /// The reverse directory visits only matching qualified routes and follows local overrides, mutation and reuse.
    fn canonical_binding_index_tracks_its_owners() {
        lexical_rows_restore_their_owners();
        use crate::typechecker::public_library_types::{LibraryTypeRows, PublicLibraryTypeIdentity};
        let identity = PublicLibraryTypeIdentity::new("provider", &["Value".into()]);
        let other = PublicLibraryTypeIdentity::new("other", &["Value".into()]);
        let names = |rows: &LibraryTypeRows, identity: &PublicLibraryTypeIdentity| {
            let mut visited = Vec::new();
            rows.find_canonical(identity, |name| {
                visited.push(name.to_owned());
                None::<()>
            });
            visited.sort();
            visited
        };
        let mut builder = LibraryTypeRows::default();
        builder.install("pub::provider::Value".into(), identity.clone());
        for number in 0..1000 {
            builder.install(format!("pub::other::Value{number}"), other.clone());
        }
        let base = Arc::new(builder.into_base());
        let mut rows = LibraryTypeRows::default();
        rows.install_base(Arc::clone(&base));
        assert_eq!(rows.iter().count(), 1001);
        assert_eq!(names(&rows, &identity), ["pub::provider::Value"]);
        rows.insert("local".into(), identity.clone());
        rows.insert("pub::alias::Value".into(), identity.clone());
        assert_eq!(names(&rows, &identity), ["pub::alias::Value", "pub::provider::Value"]);
        rows.remove("pub::provider::Value");
        assert_eq!(names(&rows, &identity), ["pub::alias::Value"]);
        rows.install_base(Arc::clone(&base));
        assert_eq!(names(&rows, &identity), ["pub::alias::Value"]);
        if let Some(value) = rows.get_mut("pub::alias::Value") {
            *value = other.clone();
        }
        assert!(names(&rows, &identity).is_empty());
        rows.install("pub::alias::Value".into(), identity.clone());
        let copy = rows.clone();
        rows.clear();
        assert!(names(&rows, &identity).is_empty());
        assert_eq!(names(&copy, &identity), ["pub::alias::Value"]);
        rows.install_base(base);
        assert_eq!(names(&rows, &identity), ["pub::provider::Value"]);
    }

    /// Provider collection restores displaced aliases and their publication ownership, including repeated writes,
    /// removals and in-place mutation; declaration-qualified evidence remains available afterwards.
    fn lexical_rows_restore_their_owners() {
        use crate::typechecker::public_library_types::{LibraryTypeRows, PublicLibraryTypeIdentity};
        scoped_admission_keeps_aliases_out();
        let original = PublicLibraryTypeIdentity::new("original", &["Value".into()]);
        let foreign = PublicLibraryTypeIdentity::new("foreign", &["Value".into()]);
        let mut rows = LibraryTypeRows::default();
        rows.insert("Own".into(), original.clone());
        rows.install("Installed".into(), original.clone());
        rows.install("Mutated".into(), original.clone());
        let before = rows.published();
        rows.begin_lexical_scope();
        rows.insert("Own".into(), foreign.clone());
        rows.insert("Own".into(), foreign.clone());
        rows.remove("Installed");
        rows.insert("New".into(), foreign.clone());
        if let Some(row) = rows.get_mut("Own") {
            *row = foreign.clone();
        }
        if let Some(row) = rows.get_mut("Mutated") {
            *row = foreign.clone();
        }
        rows.install("pub::foreign::Value".into(), foreign.clone());
        rows.finish_lexical_scope();
        assert_eq!(rows.get("Own"), Some(&original));
        assert_eq!(rows.get("Installed"), Some(&original));
        assert_eq!(rows.get("Mutated"), Some(&original));
        assert!(rows.get("New").is_none());
        assert_eq!(rows.get("pub::foreign::Value"), Some(&foreign));
        assert_eq!(rows.published(), before);
    }

    /// A declaration scope owns lexical aliases; copying one must not create a global public-artifact carrier row.
    fn scoped_admission_keeps_aliases_out() {
        use crate::typechecker::public_library_types::{LibraryTypeRows, PublicLibraryTypeIdentity};
        let canonical = incan_semantics_core::CanonicalSymbolId::module_declaration(
            vec!["provider".into()],
            "Value",
            incan_semantics_core::SemanticSourceTargetKind::Model,
            incan_semantics_core::HirSourceSpan::new(0, 4),
        );
        let identity = PublicLibraryTypeIdentity::new("provider", &["Value".into()]).with_canonical(Some(canonical));
        let mut rows = LibraryTypeRows::default();
        rows.install_scoped("LocalAlias", &identity);
        assert!(rows.is_empty(), "a lexical contribution became an artifact binding");
        rows.install_scoped("pub::provider::Value", &identity);
        assert_eq!(rows.get("pub::provider::Value"), Some(&identity));
        assert_eq!(rows.len(), 1);
    }
}

impl TypeChecker {
    /// Prepare a closure's compiled rows once, then adopt shared maps before overlaying the source interfaces.
    pub(super) fn install_compiled_dependency_base(&mut self, interfaces: &[Arc<ModuleDependencyInterface>]) {
        let libraries = interfaces
            .iter()
            .flat_map(|interface| interface.compiled_libraries.iter().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        if libraries.is_empty() {
            return;
        }
        let entry = {
            let mut bases = self
                .dependency_interface_preparation_cache
                .compiled_bases
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Arc::clone(bases.entry(libraries.clone()).or_default())
        };
        let base = entry.get_or_init(|| self.prepare_compiled_dependency_base(&libraries));
        self.public_library_type_identities
            .install_base(Arc::clone(&base.identities));
        self.transitive_pub_types.install_base(Arc::clone(&base.types));
        self.transitive_pub_traits.install_base(Arc::clone(&base.traits));
        self.type_aliases.install_base(Arc::clone(&base.aliases));
        self.cached_pub_libraries.install_base(Arc::clone(&base.cached));
        self.nominal_type_param_bounds
            .extend(base.bounds.iter().map(|(key, value)| (key.clone(), Arc::clone(value))));
        self.registered_libraries = base.registered.clone();
        self.foreign_pub_type_remappings.clone_from(&base.remappings);
        self.errors.extend(base.errors.iter().cloned());
    }

    /// Run the canonical installer in an empty checker of this same admitted build. Each stored row is moved into
    /// its base once; no source-module facts enter the shared result and no persistent cache is created.
    fn prepare_compiled_dependency_base(&self, libraries: &[String]) -> Arc<CompiledBase> {
        let mut builder = TypeChecker::new();
        builder.set_loaves(Arc::clone(&self.loaves));
        builder.set_dependency_interface_preparation_cache(self.dependency_interface_preparation_cache.clone());
        for library in libraries {
            builder.cache_transitive_pub_export_semantics(library);
        }
        Arc::new(CompiledBase {
            identities: Arc::new(builder.public_library_type_identities.into_base()),
            types: Arc::new(builder.transitive_pub_types.into_entries()),
            traits: Arc::new(builder.transitive_pub_traits.into_entries()),
            aliases: Arc::new(builder.type_aliases.into_entries()),
            bounds: builder.nominal_type_param_bounds,
            cached: Arc::new(builder.cached_pub_libraries.into_entries()),
            registered: builder.registered_libraries,
            remappings: builder.foreign_pub_type_remappings,
            errors: builder.errors,
        })
    }
}

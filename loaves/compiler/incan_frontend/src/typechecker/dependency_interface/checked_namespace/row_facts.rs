//! The facts a namespace built from its checked rows holds beside its declarations, as its module's own check seals
//! them: the targets of its type aliases, its derive bundle, and the aliases of its own overload sets and re-exports.

use super::{
    CanonicalSymbolId, CheckedNamespaceInterface, DependencyMemberReexport, HashMap, RestoredDeclarations, Symbol,
    SymbolKind, SymbolOrigin, TypeChecker, alias_target_module,
};
use crate::api_metadata::ApiDeclaration;
use crate::ast::Span;
use crate::library_manifest::resolved_type_from_manifest_type_ref;
use crate::symbols::TraitInfo;
use crate::typechecker::TypeAliasTarget;

/// A public alias whose target is a name of its own module, installed once every declaration it can name is.
pub(super) struct LocalAlias {
    pub(super) name: String,
    pub(super) target: String,
    pub(super) identity: CanonicalSymbolId,
    pub(super) span: Span,
}

/// A module's RFC 024 derive bundle and its traits, by the module keys a consumer names them with.
#[derive(Default)]
pub(super) struct DeriveBundle {
    pub(super) modules: HashMap<String, Vec<String>>,
    pub(super) identities: HashMap<String, CanonicalSymbolId>,
    pub(super) traits: HashMap<String, TraitInfo>,
    pub(super) rust_derive_paths: HashMap<String, Vec<String>>,
}

/// The scope key under which a namespace keeps the trait its derive bundle entry names. A type name cannot spell it.
fn derive_entry_key(name: &str) -> String {
    format!("__derives__.{name}")
}

impl CheckedNamespaceInterface {
    /// Keep the trait each derive bundle entry names, as the module's check bound it: an entry the module imports
    /// names a declaration of another module, which its rows do not otherwise hold.
    pub(super) fn capture_derive_entries(
        checker: &TypeChecker,
        names: &[String],
        scope: &mut incan_semantics_core::body_ir::IdentityScope,
    ) {
        for name in names {
            let identity = checker
                .symbols
                .lookup(name)
                .filter(|&symbol| {
                    matches!(
                        checker.symbols.get(symbol).map(|symbol| &symbol.kind),
                        Some(SymbolKind::Trait(_))
                    )
                })
                .and_then(|symbol| checker.symbols.identity_of(symbol));
            if let Some(identity) = identity {
                scope.insert(derive_entry_key(name), identity.clone());
            }
        }
    }

    /// The owner whose coordinates a re-export written in this namespace uses.
    pub(super) fn reexport_origin(&self) -> SymbolOrigin {
        match &self.publication {
            Some(publication) => SymbolOrigin::Package {
                library: publication.value.package.clone(),
                module_path: self.module_path.clone(),
            },
            None => SymbolOrigin::Module(self.module_path.clone()),
        }
    }

    /// Install each alias of a name of this module as the check bound it: an alias of an overload set is that set under
    /// the alias's name and identity, and an alias of a re-exported name re-exports that name's target.
    pub(super) fn install_local_aliases(&self, aliases: Vec<LocalAlias>, restored: &mut RestoredDeclarations) {
        for alias in aliases {
            if let Some(SymbolKind::FunctionOverloads(overloads)) = restored.symbols.get(&alias.target) {
                let kind = SymbolKind::FunctionOverloads(overloads.clone());
                restored.symbols.insert(alias.name.clone(), kind.clone());
                restored.symbol_rows.push((
                    Symbol {
                        name: alias.name,
                        kind,
                        span: alias.span,
                        scope: 0,
                    },
                    Some(alias.identity),
                ));
                continue;
            }
            let link = match restored.reexports.get(&alias.target) {
                Some(link) => DependencyMemberReexport {
                    declaration_span: alias.span,
                    ..link.clone()
                },
                None => DependencyMemberReexport {
                    target_module: alias_target_module(&[]),
                    target_name: alias.target,
                    declaration_origin: self.reexport_origin(),
                    declaration_span: alias.span,
                },
            };
            restored.reexports.insert(alias.name, link);
        }
    }

    /// Restore each public transparent alias from its producer-owned target, including an alias imported from a
    /// compiled Loaf. The canonical declaration kind distinguishes an alias from a generic nominal re-export.
    pub(super) fn restore_type_aliases(&self, foreign: &HashMap<String, String>) -> HashMap<String, TypeAliasTarget> {
        self.api
            .declarations
            .iter()
            .filter_map(|declaration| {
                let (name, parameters, target) = match declaration {
                    ApiDeclaration::TypeAlias(item) => (
                        &item.name,
                        item.type_alias
                            .type_params
                            .iter()
                            .map(|param| param.name.clone())
                            .collect(),
                        &item.type_alias.target,
                    ),
                    ApiDeclaration::Alias(item)
                        if self.identities.get(&item.name).is_some_and(|identity| {
                            identity.kind == incan_semantics_core::SemanticSourceTargetKind::TypeAlias
                        }) =>
                    {
                        (&item.name, Vec::new(), item.projected_type.as_ref()?)
                    }
                    _ => return None,
                };
                let mut target = resolved_type_from_manifest_type_ref(target);
                TypeChecker::remap_checked_namespace_type(&mut target, &self.nominal_scope, foreign);
                Some((
                    name.clone(),
                    TypeAliasTarget {
                        type_params: parameters,
                        target,
                        nominal_identities: Default::default(),
                    },
                ))
            })
            .collect()
    }

    /// The module's derive bundle and the traits it declares, keyed by its module path. An entry the module imports
    /// keeps the identity of the trait it names, which a consumer follows to that trait's own module.
    pub(super) fn derive_bundle(&self, symbols: &HashMap<String, SymbolKind>) -> DeriveBundle {
        let mut bundle = DeriveBundle::default();
        let module = self.module_path.join(".");
        for declaration in &self.api.declarations {
            let ApiDeclaration::Trait(item) = declaration else {
                continue;
            };
            let key = format!("{module}.{}", item.name);
            if let Some(SymbolKind::Trait(info)) = symbols.get(&item.name) {
                bundle.traits.insert(key.clone(), info.clone());
            }
            let paths = TypeChecker::api_trait_rust_derive_paths(item);
            if !paths.is_empty() {
                bundle.rust_derive_paths.insert(key, paths);
            }
        }
        if self.api.derivable_traits.is_empty() {
            return bundle;
        }
        for name in &self.api.derivable_traits {
            let entry = self.nominal_scope.get(&derive_entry_key(name));
            if let Some(identity) = entry.or_else(|| self.identities.get(name)) {
                bundle.identities.insert(format!("{module}.{name}"), identity.clone());
            }
        }
        bundle.modules.insert(module, self.api.derivable_traits.clone());
        bundle
    }
}

//! Dependency registry definitions, adopted traits, partial projections, and derivable metadata.

use super::{
    CanonicalSymbolId, ConstValue, Declaration, DecoratorArg, DecoratorId, DependencyRegistryDefinitions, Expr,
    HashMap, ImportPath, ImportedRegistryDefinitionInfo, ListEntry, Literal, PartialProjectionInfo, Program,
    RegistryDefinitionInfo, ResolvedType, SemanticSourceTargetKind, SymbolKind, SymbolOrigin, TraitDecl, TypeChecker,
    TypeInfo, Visibility, core_decorators,
};
use crate::library_manifest::ExportIdentityProjection;
use crate::registry_metadata::{CHECKED_REGISTRY_METADATA_SCHEMA_VERSION, LIBRARY_REGISTRY_ENTRY_MODULE};

impl TypeChecker {
    /// Cache exact provider traits referenced by dependency-owned type adoptions.
    ///
    /// A dependency may write `@derive(json)` and therefore store `json.Serialize` on its exported model. The
    /// dependency's local `json` binding must not become ambient in a consumer, but method and bound resolution still
    /// need the trait interface. Cache it under the provider module plus source trait name; lookup remains
    /// semantic-only through [`Self::lookup_trait_adoption_info`].
    pub(super) fn cache_dependency_adoption_traits(&mut self) {
        let adoptions = self
            .dependency_direct_member_symbols
            .values()
            .flat_map(|members| members.values())
            .filter_map(|kind| match kind {
                SymbolKind::Type(TypeInfo::Model(info)) => Some(info.trait_adoptions.as_slice()),
                SymbolKind::Type(TypeInfo::Class(info)) => Some(info.trait_adoptions.as_slice()),
                SymbolKind::Type(TypeInfo::Newtype(info)) => Some(info.trait_adoptions.as_slice()),
                SymbolKind::Type(TypeInfo::Enum(info)) => Some(info.trait_adoptions.as_slice()),
                _ => None,
            })
            .flatten()
            .filter_map(|adoption| {
                let module_path = adoption.module_path.as_ref()?;
                let source_name = adoption
                    .source_name
                    .as_deref()
                    .or_else(|| adoption.name.rsplit('.').next())?;
                Some((module_path.clone(), source_name.to_string()))
            })
            .collect::<Vec<_>>();

        for (module_path, source_name) in adoptions {
            let key = format!("{}.{}", module_path.join("."), source_name);
            if self.dependency_module_traits.contains_key(&key) {
                continue;
            }
            if let Some((library, rest)) = self.loaf_module(&module_path)
                && let Some((SymbolKind::Trait(info), _)) =
                    self.lookup_pub_library_module_symbol_member(&library, &rest, &source_name)
            {
                self.dependency_module_traits.insert(key, info);
            }
        }
    }

    /// Cache canonical `Registry.define(...)` contracts from one dependency's owned static declarations.
    ///
    /// This accepts only actual `Registry.define(subjects=[...])` initializers. An imported `Registry[K, T]` type
    /// therefore never acquires registry authority by itself, while a consumer can use the defining contract without
    /// creating a second registry definition in its own `TypeCheckInfo`.
    pub(super) fn cache_dependency_registry_definitions(
        &mut self,
        module_name: &str,
        module_ast: &Program,
        public_only: bool,
    ) {
        let mut definitions = HashMap::new();
        for declaration in &module_ast.declarations {
            let Declaration::Static(static_decl) = &declaration.node else {
                continue;
            };
            if public_only && static_decl.visibility != Visibility::Public {
                continue;
            }
            let static_type = self.resolve_type_checked(&static_decl.ty);
            if Self::registry_type_arguments(&static_type).is_none() {
                continue;
            }
            let Some(SymbolKind::Static(binding)) = self
                .dependency_direct_member_symbols
                .get(module_name)
                .and_then(|members| members.get(&static_decl.name))
            else {
                continue;
            };
            let Ok(subjects) = self.registry_definition_subjects(static_decl) else {
                continue;
            };
            if let Some(definition) = RegistryDefinitionInfo::from_static_type(
                &binding.ty,
                subjects,
                static_decl.visibility == Visibility::Public,
            ) {
                definitions.insert(static_decl.name.clone(), definition);
            }
        }
        let owner_module_path = self
            .dependency_module_path_segments
            .get(module_name)
            .cloned()
            .or_else(|| self.current_module_path.clone())
            .unwrap_or_else(|| vec![module_name.to_owned()]);
        self.dependency_registry_definitions.insert(
            module_name.to_owned(),
            DependencyRegistryDefinitions {
                owner_module_path,
                definitions,
            },
        );
    }

    /// Return the checked contract carried by a source import or demanded from the selected compiled owner.
    pub(super) fn imported_registry_definition(
        &mut self,
        name: &str,
        ty: &ResolvedType,
    ) -> Option<ImportedRegistryDefinitionInfo> {
        if let Some(definition) = self.type_info.registry.imported_definitions.get(name) {
            return Some(definition.clone());
        }
        let definition = self.compiled_registry_definition(name, ty)?;
        self.type_info
            .registry
            .imported_definitions
            .insert(name.to_owned(), definition.clone());
        Some(definition)
    }

    /// Recover the defining contract of the exact public static selected by a compiled Loaf import.
    /// The published registry definition proves initialization and subject kinds. Its static signature carries the
    /// checked type arguments in the provider's nominal scope, so metadata display names are never resolved as types.
    fn compiled_registry_definition(&self, name: &str, ty: &ResolvedType) -> Option<ImportedRegistryDefinitionInfo> {
        if !matches!(ty, ResolvedType::Generic(_, arguments) if arguments.len() == 2) {
            return None;
        }
        let canonical = self.symbols.identity_of(self.symbols.lookup(name)?)?;
        let manifest = &self.loaves.declaring_loaf(canonical)?.artifact.manifest;
        let declaration = manifest
            .contract_metadata
            .identity_graph
            .exports
            .iter()
            .filter(|export| {
                export.projection == ExportIdentityProjection::Direct
                    && export
                        .canonical
                        .as_ref()
                        .is_some_and(|identity| identity.represents(canonical))
            })
            .min_by_key(|export| export.public_path.len())?;
        let (binding, owner_module) = declaration.source_path.split_last()?;
        let registry = manifest.contract_metadata.registry.as_ref()?;
        if registry.schema_version != CHECKED_REGISTRY_METADATA_SCHEMA_VERSION {
            return None;
        }
        // The native entrypoint's declaration path uses the compiler's root module. Its checked registry
        // is published under the library entrypoint name, while ordinary modules keep their source paths.
        let module = registry.modules.iter().find(|module| {
            if declaration.public_path.len() == 2 {
                module.module_path.as_slice() == [LIBRARY_REGISTRY_ENTRY_MODULE]
            } else {
                module.module_path == owner_module
            }
        })?;
        let definition = module
            .registries
            .iter()
            .find(|definition| definition.public && &definition.binding == binding)?;
        Some(ImportedRegistryDefinitionInfo {
            definition: RegistryDefinitionInfo::from_static_type(
                ty,
                definition.subjects.iter().copied().map(Into::into).collect(),
                true,
            )?,
            owner_module_path: std::iter::once(manifest.name.clone())
                .chain(module.module_path.iter().cloned())
                .collect(),
            owner_binding: binding.clone(),
        })
    }

    /// Record each `pub const` of one dependency module as the registry structural value it denotes, computed with the
    /// module's own consts and names, so a consumer's descriptor can name it as it names a local const (#2605). A
    /// const that is not structural, or whose expansion is cyclic, records its refusal instead. Each also records the
    /// digest of the module's const declarations, which a body that reads it is checked against (#3617).
    /// Only sealing the current checked provider may publish an evaluated numeric value from its typechecking facts.
    pub(super) fn cache_dependency_registry_consts(&mut self, module_ast: &Program, checked_current_provider: bool) {
        let witness = const_declarations_witness(module_ast);
        let module_consts = module_ast
            .declarations
            .iter()
            .filter_map(|declaration| match &declaration.node {
                Declaration::Const(konst) => Some((konst.name.clone(), (konst.clone(), declaration.span))),
                _ => None,
            })
            .collect::<HashMap<_, _>>();
        let consumer_consts = std::mem::replace(&mut self.const_decls, module_consts);
        let mut values = Vec::new();
        for declaration in &module_ast.declarations {
            let Declaration::Const(konst) = &declaration.node else {
                continue;
            };
            if konst.visibility != Visibility::Public {
                continue;
            }
            let Some(identity) = self
                .symbols
                .lookup(&konst.name)
                .and_then(|id| self.symbols.identity_of(id))
                .filter(|identity| identity.kind == SemanticSourceTargetKind::Const)
                .cloned()
            else {
                continue;
            };
            self.dependency_const_witnesses.insert(identity.clone(), witness);
            let checked_numeric = if checked_current_provider {
                self.type_info
                    .evaluated_const_scalar(&konst.name)
                    .and_then(ConstValue::registry_numeric_value)
            } else {
                None
            };
            let value = checked_numeric.map_or_else(|| self.registry_structural_value(&konst.value), Ok);
            values.push((identity, value));
        }
        self.const_decls = consumer_consts;
        self.dependency_registry_consts.extend(values);
    }

    /// Select a source registry by the declaration already resolved by import binding, including through re-exports.
    /// Check the exact module path against its registry table because source cache keys flatten module segments.
    pub(super) fn source_registry_definition(
        &self,
        canonical: &CanonicalSymbolId,
    ) -> Option<ImportedRegistryDefinitionInfo> {
        let owner = match &canonical.origin {
            SymbolOrigin::Module(path) => path,
            SymbolOrigin::Package { library, module_path }
                if self.symbols.package_identity() == Some(library.as_str()) =>
            {
                module_path
            }
            _ => return None,
        };
        let registries = self.dependency_registry_definitions.get(&owner.join("_"))?;
        if &registries.owner_module_path != owner {
            return None;
        }
        let definition = registries.definitions.get(&canonical.declaration_name)?;
        definition.is_public.then(|| ImportedRegistryDefinitionInfo {
            definition: definition.clone(),
            owner_module_path: owner.clone(),
            owner_binding: canonical.declaration_name.clone(),
        })
    }

    /// Return the exact partial projection metadata for one dependency module member path.
    pub fn dependency_member_partial_projection_for_path(
        &self,
        module: &ImportPath,
        item_name: &str,
    ) -> Option<PartialProjectionInfo> {
        self.dependency_module_entry_for_path(module, &self.dependency_member_partial_projections)?
            .get(item_name)
            .cloned()
    }

    /// Return one dependency member's partial projection, resolving against an explicit base module.
    pub fn dependency_member_partial_projection_for_path_from(
        &self,
        base_module_path: &[String],
        module: &ImportPath,
        item_name: &str,
    ) -> Option<PartialProjectionInfo> {
        self.dependency_module_entry_for_path_from(
            base_module_path,
            module,
            &self.dependency_member_partial_projections,
        )?
        .get(item_name)
        .cloned()
    }

    /// Register RFC 024 metadata exported by a dependency source module.
    ///
    /// `__derives__` is compiler metadata rather than a public const, so consumers need this side channel even when the
    /// declaration itself is not imported as a symbol.
    pub(super) fn register_dependency_derivable_metadata(&mut self, module_name: &str, module_ast: &Program) {
        let mut module_paths = vec![module_name.to_string()];
        if let Some(segments) = self.canonical_owner_segments(module_name) {
            let dotted = segments.join(".");
            if !module_paths.contains(&dotted) {
                module_paths.push(dotted);
            }
            let public = std::iter::once("std".to_owned()).chain(segments).collect::<Vec<_>>();
            if self.owns_standard_module(&public) {
                module_paths.push(public.join("."));
            }
        }
        let traits = Self::derivable_traits_from_program(module_ast);
        if !traits.is_empty() {
            for module_path in &module_paths {
                self.dependency_derivable_modules
                    .insert(module_path.clone(), traits.clone());
            }
        }

        for decl in &module_ast.declarations {
            let Declaration::Trait(tr) = &decl.node else {
                continue;
            };
            if let Some(info) = self.lookup_trait_info(&tr.name).cloned() {
                for module_path in &module_paths {
                    self.dependency_module_traits
                        .insert(format!("{module_path}.{}", tr.name), info.clone());
                }
            }
            let paths = Self::rust_derive_paths_from_trait(tr);
            if paths.is_empty() {
                continue;
            }
            for module_path in &module_paths {
                let qualified = format!("{module_path}.{}", tr.name);
                self.dependency_trait_rust_derive_paths.insert(qualified, paths.clone());
            }
        }
        self.retain_derivable_trait_bindings(&module_paths, &traits);
    }

    /// Retain each module derive entry while its lexical imports still identify the selected trait declaration.
    /// Imported names are metadata references, not declarations owned by the bundle. Keeping their checked identities,
    /// contracts and native derive paths here prevents a later consumer's equal-spelled binding from answering them.
    pub(super) fn retain_derivable_trait_bindings(&mut self, module_paths: &[String], trait_names: &[String]) {
        for name in trait_names {
            let Some(symbol_id) = self.symbols.lookup(name) else {
                continue;
            };
            let Some(identity) = self.symbols.identity_of(symbol_id).cloned() else {
                continue;
            };
            let Some(SymbolKind::Trait(info)) = self.symbols.get(symbol_id).map(|symbol| &symbol.kind) else {
                continue;
            };
            let info = info.clone();
            let Some((owner, source_name)) = self.canonical_trait_source_target(&identity) else {
                continue;
            };
            let owner_key = format!("{}.{}", owner.join("."), source_name);
            let paths = self
                .dependency_trait_rust_derive_paths
                .get(&owner_key)
                .cloned()
                .or_else(|| self.loaf_trait_rust_derive_paths(&owner, &source_name))
                .unwrap_or_default();
            for module_path in module_paths {
                let key = format!("{module_path}.{name}");
                self.dependency_derivable_trait_identities
                    .insert(key.clone(), identity.clone());
                self.dependency_module_traits.insert(key.clone(), info.clone());
                if !paths.is_empty() {
                    self.dependency_trait_rust_derive_paths.insert(key, paths.clone());
                }
            }
        }
    }

    /// Extract RFC 024 `__derives__` trait names from an imported dependency AST.
    pub fn derivable_traits_from_program(program: &Program) -> Vec<String> {
        for decl in &program.declarations {
            let Declaration::Const(konst) = &decl.node else {
                continue;
            };
            if konst.name != "__derives__" {
                continue;
            }
            let Expr::List(entries) = &konst.value.node else {
                return Vec::new();
            };
            return entries
                .iter()
                .filter_map(|entry| match entry {
                    ListEntry::Element(expr) => match &expr.node {
                        Expr::Ident(name) => Some(name.clone()),
                        _ => None,
                    },
                    ListEntry::Spread(_) => None,
                })
                .collect();
        }
        Vec::new()
    }

    /// Extract `@rust.derive(...)` path strings from one imported trait declaration.
    pub(super) fn rust_derive_paths_from_trait(tr: &TraitDecl) -> Vec<String> {
        let mut paths = Vec::new();
        for decorator in &tr.decorators {
            let path = decorator.node.path.segments.join(".");
            if core_decorators::from_str(&path) != Some(DecoratorId::RustDerive) {
                continue;
            }
            for arg in &decorator.node.args {
                let DecoratorArg::Positional(expr) = arg else {
                    continue;
                };
                let Expr::Literal(Literal::String(path)) = &expr.node else {
                    continue;
                };
                if !paths.iter().any(|existing| existing == path) {
                    paths.push(path.clone());
                }
            }
        }
        paths
    }
}

/// The digest of a module's const declarations, in source order and with their spans. A const initializer reads only
/// its own module's consts, so the digest changes whenever any const of the module can take another value.
fn const_declarations_witness(module_ast: &Program) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let declarations = module_ast
        .declarations
        .iter()
        .filter(|declaration| matches!(declaration.node, Declaration::Const(_)))
        .collect::<Vec<_>>();
    Sha256::digest(format!("{declarations:?}")).into()
}

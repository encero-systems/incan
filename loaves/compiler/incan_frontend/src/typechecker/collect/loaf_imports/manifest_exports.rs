//! Manifest export lookup, symbol kinds for manifest and API targets, and public import symbols.

use super::{
    AliasExport, ApiDeclaration, Arc, CanonicalSymbolId, CheckedApiMetadataPackage, HashMap, HashSet, LibraryManifest,
    ManifestExportRef, NominalTypeOriginExport, RustImportBindingKind, RustItemInfo, SemanticSourceTargetKind, Span,
    StaticInfo, Symbol, SymbolKind, SymbolOrigin, TypeChecker, TypeInfo, VariableInfo, VariantInfo,
    canonical_public_library_type_name, class_export_from_api, enum_export_from_api, export_public_name,
    function_export_from_api, function_export_from_api_projected, model_export_from_api, newtype_export_from_api,
    partial_export_from_api, partial_export_with_target_defaults, resolved_type_from_manifest_type_ref,
    trait_export_from_api,
};
use crate::library_manifest::TypeParamExport;
use incan_lang::interop::RustItemMetadata;

impl TypeChecker {
    /// Return all exported names in a manifest for diagnostics.
    pub(in crate::typechecker::collect) fn manifest_export_names(manifest: &LibraryManifest) -> Vec<String> {
        let mut names = Vec::new();
        names.extend(manifest.exports.models.iter().map(|item| item.name.clone()));
        names.extend(manifest.exports.aliases.iter().map(|item| item.name.clone()));
        names.extend(manifest.exports.partials.iter().map(|item| item.name.clone()));
        names.extend(manifest.exports.classes.iter().map(|item| item.name.clone()));
        names.extend(manifest.exports.functions.iter().map(|item| item.name.clone()));
        names.extend(manifest.exports.traits.iter().map(|item| item.name.clone()));
        names.extend(manifest.exports.enums.iter().map(|item| item.name.clone()));
        names.extend(
            manifest
                .exports
                .enums
                .iter()
                .flat_map(|item| item.variants.iter().map(|variant| variant.name.clone())),
        );
        names.extend(manifest.exports.type_aliases.iter().map(|item| item.name.clone()));
        names.extend(manifest.exports.newtypes.iter().map(|item| item.name.clone()));
        names.extend(manifest.exports.consts.iter().map(|item| item.name.clone()));
        names.extend(manifest.exports.statics.iter().map(|item| item.name.clone()));
        names.sort();
        names.dedup();
        names
    }

    /// Find one manifest export by name, including alias entries.
    pub(in crate::typechecker::collect) fn find_manifest_export<'a>(
        manifest: &'a LibraryManifest,
        name: &str,
    ) -> Option<ManifestExportRef<'a>> {
        if let Some(item) = manifest.exports.aliases.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Alias(item));
        }
        if let Some(item) = manifest.exports.models.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Model(item));
        }
        if let Some(item) = manifest.exports.classes.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Class(item));
        }
        if let Some(item) = manifest.exports.functions.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Function(item));
        }
        if let Some(item) = manifest.exports.partials.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Partial(item));
        }
        if let Some(item) = manifest.exports.traits.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Trait(item));
        }
        if let Some(item) = manifest.exports.enums.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Enum(item));
        }
        for enum_export in &manifest.exports.enums {
            if let Some(variant) = enum_export.variants.iter().find(|variant| variant.name == name) {
                return Some(ManifestExportRef::EnumVariant {
                    enum_name: &enum_export.name,
                    fields: &variant.fields,
                    canonical: variant.canonical.as_ref(),
                });
            }
            if let Some(alias) = enum_export.variant_aliases.iter().find(|alias| alias.name == name)
                && let Some(variant) = enum_export.variants.iter().find(|variant| variant.name == alias.target)
            {
                return Some(ManifestExportRef::EnumVariant {
                    enum_name: &enum_export.name,
                    fields: &variant.fields,
                    canonical: variant.canonical.as_ref(),
                });
            }
        }
        if let Some(item) = manifest.exports.type_aliases.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::TypeAlias(item));
        }
        if let Some(item) = manifest.exports.newtypes.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Newtype(item));
        }
        if let Some(item) = manifest.exports.consts.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Const(item));
        }
        if let Some(item) = manifest.exports.statics.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Static(item));
        }
        None
    }

    /// Find one manifest export by name without following alias entries.
    pub(in crate::typechecker::collect) fn find_manifest_non_alias_export<'a>(
        manifest: &'a LibraryManifest,
        name: &str,
    ) -> Option<ManifestExportRef<'a>> {
        if let Some(item) = manifest.exports.models.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Model(item));
        }
        if let Some(item) = manifest.exports.classes.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Class(item));
        }
        if let Some(item) = manifest.exports.functions.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Function(item));
        }
        if let Some(item) = manifest.exports.partials.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Partial(item));
        }
        if let Some(item) = manifest.exports.traits.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Trait(item));
        }
        if let Some(item) = manifest.exports.enums.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Enum(item));
        }
        for enum_export in &manifest.exports.enums {
            if let Some(variant) = enum_export.variants.iter().find(|variant| variant.name == name) {
                return Some(ManifestExportRef::EnumVariant {
                    enum_name: &enum_export.name,
                    fields: &variant.fields,
                    canonical: variant.canonical.as_ref(),
                });
            }
            if let Some(alias) = enum_export.variant_aliases.iter().find(|alias| alias.name == name)
                && let Some(variant) = enum_export.variants.iter().find(|variant| variant.name == alias.target)
            {
                return Some(ManifestExportRef::EnumVariant {
                    enum_name: &enum_export.name,
                    fields: &variant.fields,
                    canonical: variant.canonical.as_ref(),
                });
            }
        }
        if let Some(item) = manifest.exports.type_aliases.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::TypeAlias(item));
        }
        if let Some(item) = manifest.exports.newtypes.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Newtype(item));
        }
        if let Some(item) = manifest.exports.consts.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Const(item));
        }
        if let Some(item) = manifest.exports.statics.iter().find(|item| item.name == name) {
            return Some(ManifestExportRef::Static(item));
        }
        None
    }

    /// Resolve a manifest alias into the symbol it actually projects.
    ///
    /// Facades often publish aliases whose short target name is the same as the exported alias name (`Frame` →
    /// `exprs.Frame`). Resolving only by the final segment re-enters the alias export and can recurse forever. Prefer
    /// the explicit target path in checked API metadata, then fall back to non-alias manifest exports, and only follow
    /// another alias with a visited guard.
    pub(in crate::typechecker::collect) fn symbol_kind_from_manifest_alias(
        &self,
        manifest: &LibraryManifest,
        export: &AliasExport,
        visited: &mut HashSet<Vec<String>>,
    ) -> Option<SymbolKind> {
        if let Some(function) = &export.projected_function {
            return Some(SymbolKind::Function(self.function_info_from_manifest(function)));
        }
        if let Some(kind) = self.symbol_kind_from_type_projection(export.projected_type.as_ref()) {
            return Some(kind);
        }
        let identity_target_path = Self::manifest_identity_target_path(manifest, &export.name);
        let target_path = identity_target_path.unwrap_or(export.target_path.as_slice());
        if let Some(kind) = Self::rust_reexport_symbol_kind(manifest, target_path) {
            return Some(kind);
        }
        if let Some(target_path) = identity_target_path
            && !visited.contains(target_path)
            && let Some(kind) = self.symbol_kind_from_manifest_path(manifest, target_path)
        {
            return Some(kind);
        }
        if !visited.insert(export.target_path.clone()) {
            return None;
        }
        if let Some(kind) = self.symbol_kind_from_manifest_path(manifest, &export.target_path) {
            return Some(kind);
        }
        let target_name = export.target_path.last()?;
        if let Some(kind) = self
            .find_manifest_non_alias_symbol_kind(manifest, target_name)
            .or_else(|| self.pub_library_function_symbol(manifest, target_name))
        {
            return Some(kind);
        }
        let ManifestExportRef::Alias(target_alias) = Self::find_manifest_export(manifest, target_name)? else {
            return None;
        };
        self.symbol_kind_from_manifest_alias(manifest, target_alias, visited)
    }

    /// Hydrate a forwarded type or source trait from its admitted declaring artifact and checked public membership.
    ///
    /// Nominal projections prefer the reconstructed artifact layout because its recursive member types have already
    /// been remapped through their declaring module. Falling back to the raw checked API declaration is valid only
    /// before that cache exists. Trait aliases retain their generic contract without requiring a nominal layout or a
    /// native trait item.
    pub(in crate::typechecker::collect) fn symbol_kind_from_type_projection(
        &self,
        projected: Option<&crate::library_manifest::TypeRef>,
    ) -> Option<SymbolKind> {
        if projected.is_some_and(|ty| ty.has_native_union()) {
            return Some(SymbolKind::Type(TypeInfo::TypeAlias));
        }
        if let crate::library_manifest::TypeRef::Trait { identity } = projected? {
            return self.trait_symbol_kind_from_identity(identity, None);
        }
        let crate::library_manifest::TypeRef::Named {
            origin: Some(origin), ..
        } = projected?
        else {
            return None;
        };
        self.symbol_kind_from_nominal_origin(origin, None)
    }

    /// Resolve a checked nominal projection in the declaring Loaf's scope. A facade can reach the declaration
    /// before its layout is cached, but its members still refer to the declaring module's types.
    pub(super) fn symbol_kind_from_nominal_origin(
        &self,
        origin: &NominalTypeOriginExport,
        expected_provider: Option<&crate::loaf_index::LoafIdentity>,
    ) -> Option<SymbolKind> {
        let canonical = origin.canonical.hydrate()?;
        if canonical.kind == SemanticSourceTargetKind::Trait {
            return self.trait_symbol_kind_from_identity(&canonical, Some(&origin.provider));
        }
        let (entry, identity) = self.loaves.public_nominal(&canonical)?;
        let artifact = &entry.artifact;
        if expected_provider.is_some_and(|provider| &artifact.identity != provider) {
            return None;
        }
        let qualified = canonical_public_library_type_name(&entry.key, &export_public_name(identity));
        if let Some(info) = self
            .transitive_pub_types
            .get(&qualified)
            .and_then(|infos| infos.first())
            .and_then(|layout| layout.get(self))
        {
            return Some(SymbolKind::Type(info.clone()));
        }
        let mut kind = if identity.public_path.len() == 2 {
            self.manifest_nominal_type_info(&artifact.manifest, &identity.public_name)
                .map(SymbolKind::Type)
        } else {
            Self::api_declaration_for_target_path(&artifact.manifest, &identity.source_path).and_then(|declaration| {
                self.symbol_kind_from_api_declaration(artifact.manifest.contract_metadata.api.as_ref(), declaration)
            })
        }?;
        if let Some((_, module)) = artifact
            .manifest
            .contract_metadata
            .identity_graph
            .declaration_source_path(&canonical)
            .and_then(|path| path.split_last())
            && let Some(record) = self.prepared_install_record(&entry.key)
        {
            let scope = self.recorded_declaration_scope(&entry.key, &record, module);
            self.remap_symbol_kind_with_import_aliases(&mut kind, &scope);
        }
        Some(kind)
    }

    /// Reconstruct a declaration from the compiled artifact that owns its canonical identity.
    ///
    /// A cross-package facade alias may not carry a callable or nominal projection because the target is a const,
    /// static or enum variant. The identity graph still names the exact declaring artifact and source declaration, so
    /// consumers hydrate that ordinary declaration instead of treating the facade member as ambiguous. Hydration
    /// admits the declaring Loaf through the normal import boundary so its ownership contracts accompany the symbol.
    /// A Rust item has no declaring Loaf: its identity is the item itself.
    pub(in crate::typechecker::collect) fn symbol_kind_from_canonical_identity(
        &mut self,
        canonical: &CanonicalSymbolId,
    ) -> Option<SymbolKind> {
        if let SymbolOrigin::RustCrate(path) = &canonical.origin {
            return self.rust_item_from_canonical_identity(&canonical.kind, path);
        }
        let library = self.loaves.declaring_loaf(canonical)?.key.clone();
        let manifest = self.loaf_manifest_or_refuse(&library, Span::default())?;
        let identity = manifest
            .contract_metadata
            .identity_graph
            .exports
            .iter()
            .find(|identity| {
                identity
                    .canonical
                    .as_ref()
                    .is_some_and(|value| value.represents(canonical))
            })?;
        let declaration = Self::api_declaration_for_target_path(&manifest, &identity.source_path)?;
        let mut kind = self.symbol_kind_from_api_declaration(manifest.contract_metadata.api.as_ref(), declaration)?;
        let root_remapping = self.public_library_canonical_type_remapping(&library);
        self.remap_symbol_kind_through_declaring_module(&library, &manifest, Some(canonical), &mut kind);
        self.remap_symbol_kind_with_import_aliases(&mut kind, &root_remapping);
        Some(kind)
    }

    /// The Rust item a `from rust::` import published under the canonical identity `kind` at `path`, bound as that
    /// import binds it, with the metadata the Loaves this checker reaches ship for it.
    ///
    /// Every `pub from` that re-exports the item, through any number of Loaves, publishes this one identity, so a
    /// consumer of the outermost re-export binds the same Rust item as one of the first.
    fn rust_item_from_canonical_identity(
        &self,
        kind: &SemanticSourceTargetKind,
        path: &[String],
    ) -> Option<SymbolKind> {
        if *kind != SemanticSourceTargetKind::RustItem {
            return None;
        }
        let crate_name = path.first()?.clone();
        let path = path.join("::");
        Some(SymbolKind::RustItem(RustItemInfo {
            crate_name,
            metadata: self.rust_item_metadata_for_path(&path),
            path,
            binding: RustImportBindingKind::FromImport,
        }))
    }

    /// The Rust item a package-root alias publishes when its canonical identity is one, as a module member's alias
    /// resolves (see [`Self::symbol_kind_from_canonical_identity`]): the root re-export of another Loaf's re-export
    /// names no Rust path of its own provider.
    pub(in crate::typechecker::collect) fn rust_item_for_canonical(
        &self,
        canonical: Option<&CanonicalSymbolId>,
    ) -> Option<SymbolKind> {
        let canonical = canonical?;
        let SymbolOrigin::RustCrate(path) = &canonical.origin else {
            return None;
        };
        self.rust_item_from_canonical_identity(&canonical.kind, path)
    }

    /// Reconstruct one trait from the exact canonical identity admitted by its declaring manifest.
    ///
    /// `expected_provider` retains the older named-projection check that the alias metadata and selected artifact name
    /// the same provider. Native trait projections already carry the canonical identity directly and need no route
    /// provenance check.
    fn trait_symbol_kind_from_identity(
        &self,
        canonical: &CanonicalSymbolId,
        expected_provider: Option<&crate::loaf_index::LoafIdentity>,
    ) -> Option<SymbolKind> {
        let entry = self.loaves.declaring_loaf(canonical)?;
        if expected_provider.is_some_and(|provider| &entry.artifact.identity != provider) {
            return None;
        }
        let manifest = &entry.artifact.manifest;
        let identity = manifest
            .contract_metadata
            .identity_graph
            .exports
            .iter()
            .find(|identity| {
                identity.kind == crate::library_manifest::ExportIdentityKind::Trait
                    && identity
                        .canonical
                        .as_ref()
                        .is_some_and(|value| value.represents(canonical))
            })?;
        let kind = if identity.public_path.len() == 2 {
            manifest
                .exports
                .traits
                .iter()
                .find(|item| item.name == identity.public_name)
                .map(|item| SymbolKind::Trait(self.trait_info_from_manifest(item)))
        } else {
            Self::api_declaration_for_target_path(manifest, &identity.source_path).and_then(|declaration| {
                self.symbol_kind_from_api_declaration(manifest.contract_metadata.api.as_ref(), declaration)
            })
        };
        kind.filter(|kind| matches!(kind, SymbolKind::Trait(_)))
    }

    /// Resolve inline checked metadata from an older publication. A record-only publication leaves the alias open
    /// so the caller can follow its canonical identity to the selected Rust declaration.
    pub(in crate::typechecker::collect) fn rust_reexport_symbol_kind(
        manifest: &LibraryManifest,
        target_path: &[String],
    ) -> Option<SymbolKind> {
        Self::rust_reexport_symbol(target_path, |path| {
            manifest
                .rust_abi
                .as_ref()
                .and_then(|abi| abi.get(path))
                .map(|metadata| Arc::new(metadata.clone()))
        })
    }

    /// Reconstruct a direct Rust re-export using the indexed ABI shipped by its selected Loaf.
    pub(super) fn indexed_rust_reexport_symbol(&self, library: &str, target_path: &[String]) -> Option<SymbolKind> {
        Self::rust_reexport_symbol(target_path, |path| self.loaves.indexed_rust_reexport(library, path))
    }

    /// Bind a Rust re-export after its checked authority supplies metadata. A path-only placeholder would stop
    /// alias resolution before the checker reaches the declaration record that supplies the item's type.
    fn rust_reexport_symbol(
        target_path: &[String],
        lookup: impl FnOnce(&str) -> Option<Arc<RustItemMetadata>>,
    ) -> Option<SymbolKind> {
        let (crate_name, path) = Self::rust_reexport_target(target_path)?;
        #[cfg(test)]
        RUST_REEXPORT_BUILDS.with(|builds| builds.set(builds.get() + 1));
        let metadata = lookup(&path)?;
        Some(SymbolKind::RustItem(RustItemInfo {
            crate_name: crate_name.clone(),
            metadata: Some(metadata),
            path,
            binding: RustImportBindingKind::FromImport,
        }))
    }

    /// The crate and the `::` path of the Rust item a `rust::` target path names.
    fn rust_reexport_target(target_path: &[String]) -> Option<(&String, String)> {
        let [namespace, crate_name, rest @ ..] = target_path else {
            return None;
        };
        if namespace != "rust" || rest.is_empty() {
            return None;
        }
        Some((crate_name, target_path[1..].join("::")))
    }

    /// Whether [`Self::symbol_kind_from_manifest_alias`] resolves `alias` to something other than a nominal type
    /// before it reads anything: a projected callable, or, behind a type projection that answers nothing, a `rust::`
    /// item the package ships metadata for. Classifying such an alias then builds neither.
    pub(in crate::typechecker::collect) fn alias_names_no_nominal_type(
        manifest: &LibraryManifest,
        alias: &AliasExport,
    ) -> bool {
        if alias.projected_function.is_some() {
            return true;
        }
        if !Self::type_projection_is_inert(alias.projected_type.as_ref()) {
            return false;
        }
        let target_path =
            Self::manifest_identity_target_path(manifest, &alias.name).unwrap_or(alias.target_path.as_slice());
        Self::rust_reexport_target(target_path).is_some_and(|(_, path)| {
            manifest
                .rust_abi
                .as_ref()
                .is_some_and(|abi| abi.binding_paths.contains(&path) || abi.get(&path).is_some())
        })
    }

    /// Whether [`Self::symbol_kind_from_type_projection`] answers `None` for `projected` without reading anything.
    fn type_projection_is_inert(projected: Option<&crate::library_manifest::TypeRef>) -> bool {
        use crate::library_manifest::TypeRef;
        match projected {
            None => true,
            Some(ty) if ty.has_native_union() => false,
            Some(TypeRef::Trait { .. } | TypeRef::Named { origin: Some(_), .. }) => false,
            Some(_) => true,
        }
    }

    /// Return the canonical target path published by the manifest identity graph for one public name.
    pub(in crate::typechecker::collect) fn manifest_identity_target_path<'a>(
        manifest: &'a LibraryManifest,
        public_name: &str,
    ) -> Option<&'a [String]> {
        manifest
            .contract_metadata
            .identity_graph
            .entry_for_public_name(public_name)
            .and_then(|entry| entry.target_path())
    }

    /// Resolve an exact manifest identity path into a semantic symbol kind before falling back to final-segment lookup.
    pub(in crate::typechecker::collect) fn symbol_kind_from_manifest_path(
        &self,
        manifest: &LibraryManifest,
        target_path: &[String],
    ) -> Option<SymbolKind> {
        if let Some(kind) = self.symbol_kind_from_api_target_path(manifest, target_path) {
            return Some(kind);
        }
        let target_name = target_path.last()?;
        self.find_manifest_non_alias_symbol_kind(manifest, target_name)
            .or_else(|| self.pub_library_function_symbol(manifest, target_name))
    }

    /// Convert one non-alias manifest export into checker symbol metadata.
    pub(in crate::typechecker::collect) fn find_manifest_non_alias_symbol_kind(
        &self,
        manifest: &LibraryManifest,
        name: &str,
    ) -> Option<SymbolKind> {
        match Self::find_manifest_non_alias_export(manifest, name)? {
            ManifestExportRef::Model(export) => {
                Some(SymbolKind::Type(TypeInfo::Model(self.model_info_from_manifest(export))))
            }
            ManifestExportRef::Class(export) => {
                Some(SymbolKind::Type(TypeInfo::Class(self.class_info_from_manifest(export))))
            }
            ManifestExportRef::Function(export) => Some(SymbolKind::Function(self.function_info_from_manifest(export))),
            ManifestExportRef::Partial(export) => {
                Some(SymbolKind::Function(self.partial_info_from_manifest(manifest, export)))
            }
            ManifestExportRef::Trait(export) => Some(SymbolKind::Trait(self.trait_info_from_manifest(export))),
            ManifestExportRef::Enum(export) => {
                Some(SymbolKind::Type(TypeInfo::Enum(self.enum_info_from_manifest(export))))
            }
            ManifestExportRef::EnumVariant {
                enum_name,
                fields,
                canonical,
            } => Some(SymbolKind::Variant(VariantInfo {
                identity: canonical.and_then(|identity| identity.hydrate()),
                enum_name: enum_name.to_string(),
                fields: fields.iter().map(resolved_type_from_manifest_type_ref).collect(),
            })),
            ManifestExportRef::TypeAlias(_) => Some(SymbolKind::Type(TypeInfo::TypeAlias)),
            ManifestExportRef::Newtype(export) => Some(SymbolKind::Type(TypeInfo::Newtype(
                self.newtype_info_from_manifest(export),
            ))),
            ManifestExportRef::Const(export) => Some(SymbolKind::Variable(VariableInfo {
                ty: resolved_type_from_manifest_type_ref(&export.ty),
                is_mutable: false,
                is_used: false,
            })),
            ManifestExportRef::Static(export) => Some(SymbolKind::Static(StaticInfo {
                ty: resolved_type_from_manifest_type_ref(&export.ty),
                is_public: true,
                is_imported: true,
                is_used: false,
            })),
            ManifestExportRef::Alias(_) => None,
        }
    }

    /// Follow a published alias's retained declaration identity before its written target. Standard-library facades
    /// may spell a same-package target as `std.io.IoError`, while the package API stores its declaration at
    /// `io.IoError`. Foreign projections without a declaration in this package retain their admitted target path.
    pub(in crate::typechecker::collect) fn api_alias_target_path<'a>(
        manifest: &'a LibraryManifest,
        module_path: &[String],
        name: &str,
        target_path: &'a [String],
    ) -> &'a [String] {
        let public_path = std::iter::once(manifest.name.clone())
            .chain(module_path.iter().cloned())
            .chain(std::iter::once(name.to_string()))
            .collect::<Vec<_>>();
        let identities = &manifest.contract_metadata.identity_graph;
        identities
            .canonical_for_public_path(&public_path)
            .and_then(|canonical| identities.declaration_source_path(&canonical))
            .unwrap_or(target_path)
    }

    /// Resolve an alias target path against the checked API metadata embedded in the manifest.
    pub(in crate::typechecker::collect) fn api_declaration_for_target_path<'a>(
        manifest: &'a LibraryManifest,
        target_path: &[String],
    ) -> Option<&'a ApiDeclaration> {
        let name = target_path.last()?;
        let module_path = if target_path.first().is_some_and(|segment| segment == "crate") {
            &target_path[1..]
        } else {
            target_path
        };
        let module_path = module_path.get(..module_path.len().saturating_sub(1))?;
        let api = manifest.contract_metadata.api.as_ref()?;
        let module = api.modules.iter().find(|module| module.module_path == module_path)?;
        module.declarations.iter().find(|declaration| match declaration {
            ApiDeclaration::Function(item) => item.name == *name,
            ApiDeclaration::Model(item) => item.name == *name,
            ApiDeclaration::Class(item) => item.name == *name,
            ApiDeclaration::Trait(item) => item.name == *name,
            ApiDeclaration::Enum(item) => item.name == *name,
            ApiDeclaration::Newtype(item) => item.name == *name,
            ApiDeclaration::TypeAlias(item) => item.name == *name,
            ApiDeclaration::Const(item) => item.name == *name,
            ApiDeclaration::Static(item) => item.name == *name,
            ApiDeclaration::Alias(item) => item.name == *name,
            ApiDeclaration::Partial(item) => item.name == *name,
        })
    }

    /// Normalize one API declaration target into its authored module path and declaration name.
    pub(in crate::typechecker::collect) fn normalized_api_declaration_target(
        target_path: &[String],
    ) -> Option<(Vec<String>, String)> {
        let path = if target_path.first().is_some_and(|segment| segment == "crate") {
            &target_path[1..]
        } else {
            target_path
        };
        let (name, module_path) = path.split_last()?;
        Some((module_path.to_vec(), name.clone()))
    }

    /// Resolve an alias target path against the checked API metadata embedded in the manifest.
    pub(in crate::typechecker::collect) fn symbol_kind_from_api_target_path(
        &self,
        manifest: &LibraryManifest,
        target_path: &[String],
    ) -> Option<SymbolKind> {
        self.symbol_kind_from_api_target_path_inner(manifest, target_path, &mut HashSet::new())
    }

    /// Follow checked API alias targets while refusing cycles.
    pub(in crate::typechecker::collect) fn symbol_kind_from_api_target_path_inner(
        &self,
        manifest: &LibraryManifest,
        target_path: &[String],
        visited: &mut HashSet<Vec<String>>,
    ) -> Option<SymbolKind> {
        if !visited.insert(target_path.to_vec()) {
            return None;
        }
        // A re-exported Rust item binds as the Rust item its provider imported.
        if let Some(kind) = Self::rust_reexport_symbol_kind(manifest, target_path) {
            return Some(kind);
        }
        let declaration = Self::api_declaration_for_target_path(manifest, target_path)?;
        match declaration {
            ApiDeclaration::Alias(alias) => {
                if let Some(function) = &alias.projected_function {
                    return Some(SymbolKind::Function(
                        self.function_info_from_manifest(&function_export_from_api_projected(function)),
                    ));
                }
                self.symbol_kind_from_type_projection(alias.projected_type.as_ref())
                    .or_else(|| self.symbol_kind_from_api_target_path_inner(manifest, &alias.target_path, visited))
            }
            _ => self.symbol_kind_from_api_declaration(manifest.contract_metadata.api.as_ref(), declaration),
        }
    }

    /// Convert one checked API declaration into the same semantic symbols used for manifest exports.
    ///
    /// `api` is the checked API the declaration belongs to; a partial's leftover defaulted parameters are completed
    /// from its target there (#1760).
    pub(in crate::typechecker) fn symbol_kind_from_api_declaration(
        &self,
        api: Option<&CheckedApiMetadataPackage>,
        declaration: &ApiDeclaration,
    ) -> Option<SymbolKind> {
        match declaration {
            ApiDeclaration::Function(item) => Some(SymbolKind::Function(
                self.function_info_from_manifest(&function_export_from_api(item)),
            )),
            ApiDeclaration::Model(item) => Some(SymbolKind::Type(TypeInfo::Model(
                self.model_info_from_manifest(&model_export_from_api(item)),
            ))),
            ApiDeclaration::Class(item) => Some(SymbolKind::Type(TypeInfo::Class(
                self.class_info_from_manifest(&class_export_from_api(item)),
            ))),
            ApiDeclaration::Trait(item) => Some(SymbolKind::Trait(
                self.trait_info_from_manifest(&trait_export_from_api(item)),
            )),
            ApiDeclaration::Enum(item) => Some(SymbolKind::Type(TypeInfo::Enum(
                self.enum_info_from_manifest(&enum_export_from_api(item)),
            ))),
            ApiDeclaration::Newtype(item) => Some(SymbolKind::Type(TypeInfo::Newtype(
                self.newtype_info_from_manifest(&newtype_export_from_api(item)),
            ))),
            ApiDeclaration::TypeAlias(_) => Some(SymbolKind::Type(TypeInfo::TypeAlias)),
            ApiDeclaration::Const(item) => Some(SymbolKind::Variable(VariableInfo {
                ty: resolved_type_from_manifest_type_ref(&item.ty),
                is_mutable: false,
                is_used: false,
            })),
            ApiDeclaration::Static(item) => Some(SymbolKind::Static(StaticInfo {
                ty: resolved_type_from_manifest_type_ref(&item.ty),
                is_public: true,
                is_imported: true,
                is_used: false,
            })),
            ApiDeclaration::Alias(item) => item
                .projected_function
                .as_ref()
                .map(|function| {
                    SymbolKind::Function(
                        self.function_info_from_manifest(&function_export_from_api_projected(function)),
                    )
                })
                .or_else(|| self.symbol_kind_from_type_projection(item.projected_type.as_ref())),
            ApiDeclaration::Partial(item) => {
                Some(SymbolKind::Function(self.partial_info_from_export(&api.map_or_else(
                    || partial_export_from_api(item),
                    |api| partial_export_with_target_defaults(api, item),
                ))))
            }
        }
    }

    /// Return whether a manifest export introduces a type-like name into the importing module.
    pub(in crate::typechecker::collect) fn manifest_export_is_type(export: &ManifestExportRef<'_>) -> bool {
        matches!(export, ManifestExportRef::Alias(alias) if alias.projected_type.is_some())
            || matches!(
                export,
                ManifestExportRef::Model(_)
                    | ManifestExportRef::Class(_)
                    | ManifestExportRef::Trait(_)
                    | ManifestExportRef::Enum(_)
                    | ManifestExportRef::TypeAlias(_)
                    | ManifestExportRef::Newtype(_)
            )
    }

    /// Borrow the nominal parameters from the exact selected manifest export.
    pub(super) fn manifest_nominal_type_params<'a>(export: &ManifestExportRef<'a>) -> &'a [TypeParamExport] {
        match export {
            ManifestExportRef::Model(model) => &model.type_params,
            ManifestExportRef::Class(class) => &class.type_params,
            ManifestExportRef::Enum(en) => &en.type_params,
            ManifestExportRef::Newtype(newtype) => &newtype.type_params,
            ManifestExportRef::Trait(trait_export) => &trait_export.type_params,
            ManifestExportRef::TypeAlias(alias) => &alias.type_params,
            _ => &[],
        }
    }

    /// Define one symbol imported from a public library manifest.
    #[allow(clippy::too_many_arguments)] // Keeps provider, projection, alias, and source evidence explicit.
    pub(in crate::typechecker::collect) fn define_pub_import_symbol(
        &mut self,
        library: &str,
        manifest: &LibraryManifest,
        source_name: &str,
        local_name: String,
        export: ManifestExportRef<'_>,
        imported_type_aliases: &HashMap<String, String>,
        span: Span,
    ) {
        let partial_projection =
            self.partial_projection_from_manifest_export(manifest, &local_name, &export, imported_type_aliases, span);
        let declared_type_params = Self::manifest_nominal_type_params(&export);
        let canonical = manifest
            .contract_metadata
            .identity_graph
            .canonical_for_public_name(source_name);
        let Some((mut kind, mut type_alias_target)) =
            self.symbol_kind_for_manifest_export(manifest, export, canonical.as_ref(), imported_type_aliases)
        else {
            return;
        };
        self.remap_symbol_kind_through_declaring_module(library, manifest, canonical.as_ref(), &mut kind);
        self.remap_symbol_kind_with_import_aliases(&mut kind, imported_type_aliases);
        Self::mark_compiled_class_field_provider(&mut kind, library);

        let mut binding_path = self.loaf_binding_root(library);
        binding_path.push(source_name.to_string());
        if let SymbolKind::RustItem(info) = kind {
            self.symbols.define_import_binding_with_inferred_target_at_path(
                Symbol {
                    name: local_name,
                    kind: SymbolKind::RustItem(info),
                    span,
                    scope: 0,
                },
                binding_path,
            );
            return;
        }
        let symbol_id = self.symbols.define_import_binding_at_path(
            Symbol {
                name: local_name.clone(),
                kind: kind.clone(),
                span,
                scope: 0,
            },
            canonical.clone(),
            binding_path,
        );
        if !self.symbols.is_active_lookup_binding(symbol_id) {
            return;
        }
        if let (Some(identity), Some(target)) = (&canonical, &mut type_alias_target) {
            self.bind_manifest_error_namespace(
                library,
                manifest,
                source_name,
                &local_name,
                identity,
                target,
                imported_type_aliases,
            );
        }
        if let Some(identity) = canonical {
            self.type_info
                .declarations
                .resolved_import_identities
                .insert(local_name.clone(), identity);
        }
        if let Some(identity) = self.public_library_nominal_type_identity(library, manifest, source_name) {
            self.public_library_type_identities.insert(local_name.clone(), identity);
        }
        self.record_manifest_type_param_bounds(&local_name, declared_type_params);
        if let Some(target) = type_alias_target {
            self.record_dependency_import_type_alias_before_change(&local_name);
            self.type_aliases.insert(local_name.clone(), target);
        }
        self.record_imported_function_binding(&local_name, &kind);
        if let Some(projection) = partial_projection {
            self.type_info.record_partial_projection(projection);
        }
    }

    /// Rebind one root's error namespace using the role retained in each authenticated declaration row.
    #[allow(clippy::too_many_arguments)] // Provider, source name, local alias and provenance are distinct.
    fn bind_manifest_error_namespace(
        &mut self,
        library: &str,
        manifest: &LibraryManifest,
        source_name: &str,
        local_name: &str,
        identity: &CanonicalSymbolId,
        root: &mut crate::typechecker::TypeAliasTarget,
        imported_type_aliases: &HashMap<String, String>,
    ) {
        let prefix = format!("{source_name}.");
        let mut children = manifest
            .exports
            .type_aliases
            .iter()
            .filter_map(|alias| Some((alias.name.strip_prefix(&prefix)?, alias)))
            .peekable();
        if children.peek().is_none()
            || self.published_error_alias_role(library, identity) != Some(crate::ast::ErrorAliasRole::Family)
        {
            return;
        }
        root.error_role = Some(crate::ast::ErrorAliasRole::Family);
        for (member, alias) in children {
            let Some(identity) = manifest
                .contract_metadata
                .identity_graph
                .canonical_for_public_name(&alias.name)
            else {
                continue;
            };
            let Some(error_role) = self.published_error_alias_role(library, &identity) else {
                continue;
            };
            let mut target = resolved_type_from_manifest_type_ref(&alias.target);
            Self::remap_resolved_type_with_import_aliases(&mut target, imported_type_aliases);
            let name = format!("{local_name}.{member}");
            self.record_dependency_import_type_alias_before_change(&name);
            self.type_aliases.insert(
                name,
                crate::typechecker::TypeAliasTarget {
                    error_role: Some(error_role),
                    type_params: alias
                        .type_params
                        .iter()
                        .map(|parameter| parameter.name.clone())
                        .collect(),
                    target,
                    nominal_identities: Default::default(),
                },
            );
        }
    }

    /// Read the role only from the exact published declaration that owns the alias.
    pub(super) fn published_error_alias_role(
        &self,
        library: &str,
        identity: &CanonicalSymbolId,
    ) -> Option<crate::ast::ErrorAliasRole> {
        let key = crate::library_manifest::declaration_key(identity, None)?;
        let declaration = self.loaves.scoped_declaration(library, &key).ok()??;
        let ApiDeclaration::TypeAlias(alias) = declaration.as_ref() else {
            return None;
        };
        alias
            .type_alias
            .is_error_case
            .map(crate::ast::ErrorAliasRole::from_is_case)
    }

    /// Reconstruct an imported symbol from its checked manifest export before publishing a local binding. Alias
    /// targets retain their projected native union or type binders; an unresolved alias does not create a symbol.
    pub(super) fn symbol_kind_for_manifest_export(
        &mut self,
        manifest: &LibraryManifest,
        export: ManifestExportRef<'_>,
        canonical: Option<&CanonicalSymbolId>,
        imported_type_aliases: &HashMap<String, String>,
    ) -> Option<(SymbolKind, Option<crate::typechecker::TypeAliasTarget>)> {
        let mut type_alias_target = None;
        let kind = match export {
            ManifestExportRef::Model(export) => {
                SymbolKind::Type(TypeInfo::Model(self.model_info_from_manifest(export)))
            }
            ManifestExportRef::Class(export) => {
                SymbolKind::Type(TypeInfo::Class(self.class_info_from_manifest(export)))
            }
            ManifestExportRef::Function(export) => SymbolKind::Function(self.function_info_from_manifest(export)),
            ManifestExportRef::Partial(export) => {
                SymbolKind::Function(self.partial_info_from_manifest(manifest, export))
            }
            ManifestExportRef::Trait(export) => SymbolKind::Trait(self.trait_info_from_manifest(export)),
            ManifestExportRef::Enum(export) => SymbolKind::Type(TypeInfo::Enum(self.enum_info_from_manifest(export))),
            ManifestExportRef::EnumVariant {
                enum_name,
                fields,
                canonical,
            } => SymbolKind::Variant(VariantInfo {
                identity: canonical.and_then(|identity| identity.hydrate()),
                enum_name: enum_name.to_string(),
                fields: fields.iter().map(resolved_type_from_manifest_type_ref).collect(),
            }),
            ManifestExportRef::TypeAlias(export) => {
                let mut target = resolved_type_from_manifest_type_ref(&export.target);
                Self::remap_resolved_type_with_import_aliases(&mut target, imported_type_aliases);
                type_alias_target = Some(crate::typechecker::TypeAliasTarget {
                    error_role: export.is_error_case.map(crate::ast::ErrorAliasRole::from_is_case),
                    type_params: export.type_params.iter().map(|param| param.name.clone()).collect(),
                    target,
                    nominal_identities: Default::default(),
                });
                SymbolKind::Type(TypeInfo::TypeAlias)
            }
            ManifestExportRef::Newtype(export) => {
                SymbolKind::Type(TypeInfo::Newtype(self.newtype_info_from_manifest(export)))
            }
            ManifestExportRef::Const(export) => SymbolKind::Variable(VariableInfo {
                ty: resolved_type_from_manifest_type_ref(&export.ty),
                is_mutable: false,
                is_used: false,
            }),
            ManifestExportRef::Static(export) => SymbolKind::Static(StaticInfo {
                ty: resolved_type_from_manifest_type_ref(&export.ty),
                is_public: true,
                is_imported: true,
                is_used: false,
            }),
            ManifestExportRef::Alias(export) => {
                if let Some(projected) = export.projected_type.as_ref().filter(|ty| ty.has_native_union()) {
                    let mut target = resolved_type_from_manifest_type_ref(projected);
                    Self::remap_resolved_type_with_import_aliases(&mut target, imported_type_aliases);
                    type_alias_target = Some(crate::typechecker::TypeAliasTarget {
                        error_role: None,
                        type_params: Vec::new(),
                        target,
                        nominal_identities: Default::default(),
                    });
                }
                canonical
                    .filter(|identity| identity.kind == SemanticSourceTargetKind::Function)
                    .and_then(|identity| self.symbol_kind_from_canonical_identity(identity))
                    .or_else(|| self.symbol_kind_from_manifest_alias(manifest, export, &mut HashSet::new()))
                    .or_else(|| self.rust_item_for_canonical(canonical))?
            }
        };
        Some((kind, type_alias_target))
    }

    /// Attach the importing dependency key to every field reconstructed from one compiled class manifest.
    pub(in crate::typechecker::collect) fn mark_compiled_class_field_provider(kind: &mut SymbolKind, library: &str) {
        let SymbolKind::Type(TypeInfo::Class(info)) = kind else {
            return;
        };
        for name in &info.field_order {
            info.field_provider_libraries.insert(name.clone(), library.to_string());
        }
    }
}

#[cfg(test)]
thread_local! {
    /// How many Rust items `rust_reexport_symbol_kind` built on this thread.
    static RUST_REEXPORT_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many Rust items a `rust::` re-export resolution built on this thread so far.
#[cfg(test)]
pub(super) fn rust_reexport_builds() -> usize {
    RUST_REEXPORT_BUILDS.with(std::cell::Cell::get)
}

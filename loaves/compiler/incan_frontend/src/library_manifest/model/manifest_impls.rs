//! Library manifest encoding, decoding and validation, and library exports collected from checked exports.

use super::{
    CheckedExportKind, CheckedExportProjection, CheckedNamedExport, LIBRARY_MANIFEST_FORMAT, LibraryContractMetadata,
    LibraryExports, LibraryIdentityGraph, LibraryManifest, LibraryManifestError, ParameterDefaults, Path,
    RawLibraryManifest, SoftKeywordExports, alias_export_from_checked, class_export_from_checked,
    const_export_from_checked, enum_export_from_checked, function_export_from_checked, model_export_from_checked,
    newtype_export_from_checked, partial_export_from_checked, rewrite_type_ref_names, static_export_from_checked,
    trait_export_from_checked, type_alias_export_from_checked, validate_raw_manifest,
};

impl LibraryManifest {
    /// Encode checked exports for another process in the same compiler invocation, before native publication.
    pub fn encode_checked_receipt(&self) -> Result<Vec<u8>, LibraryManifestError> {
        super::super::fact_value::encode_manifest_receipt(&RawLibraryManifest::from_semantic(self))
    }

    /// Restore the checked exports named by an authenticated compiler invocation receipt.
    pub fn decode_checked_receipt(bytes: &[u8]) -> Result<Self, LibraryManifestError> {
        super::super::fact_value::decode::<RawLibraryManifest>(bytes)?.into_semantic()
    }

    /// The published format includes the version gate for explicit ownership declarations.
    pub(crate) fn publication_format(&self) -> u32 {
        if self.manifest_format == LIBRARY_MANIFEST_FORMAT && self.has_explicit_ownership_contracts() {
            super::OWNERSHIP_MANIFEST_FORMAT
        } else {
            self.manifest_format
        }
    }

    /// Create a new manifest seeded with the current compiler version and format version.
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            incan_version: incan_lang::version::INCAN_VERSION.to_string(),
            manifest_format: LIBRARY_MANIFEST_FORMAT,
            exports: LibraryExports::default(),
            made_private_types: Vec::new(),
            vocab: None,
            soft_keywords: SoftKeywordExports::default(),
            contract_metadata: LibraryContractMetadata::default(),
            rust_abi: None,
            package_internal: None,
        }
    }

    /// Build a semantic manifest directly from checked frontend exports.
    ///
    /// This is used by library packaging paths that already hold semantically checked declarations and want a
    /// deterministic manifest surface without going through a raw transport payload.
    pub fn from_checked_exports(
        name: impl Into<String>,
        version: impl Into<String>,
        checked_exports: &[CheckedNamedExport],
    ) -> Self {
        let name = name.into();
        let mut manifest = Self::new(name.clone(), version);
        manifest.exports = LibraryExports::from_checked_exports(&name, checked_exports);
        manifest.contract_metadata.identity_graph = LibraryIdentityGraph::from_checked_exports(&name, checked_exports);
        manifest
            .exports
            .rewrite_newtype_underlying_names_to_public_exports(checked_exports);
        for enum_export in &mut manifest.exports.enums {
            if enum_export.value_type.is_some() && enum_export.ordinal_type_identity.is_none() {
                enum_export.ordinal_type_identity = Some(format!("{name}.{}", enum_export.name));
            }
        }
        manifest
    }

    /// Validate the checked library contract before publishing or replaying facts.
    pub(crate) fn validate_contract(&self) -> Result<(), LibraryManifestError> {
        validate_raw_manifest(&RawLibraryManifest::from_semantic(self))
    }

    /// Read the checked facts selected by a library publication marker.
    pub fn read_from_path(path: &Path) -> Result<Self, LibraryManifestError> {
        crate::loaf_index::read_fact_manifest(path, false)
    }
}

impl LibraryExports {
    /// Build manifest exports from checked frontend exports.
    fn from_checked_exports(package_name: &str, exports: &[CheckedNamedExport]) -> Self {
        let mut model = Self::default();

        for export in exports {
            match &export.kind {
                CheckedExportKind::Function(function_export) => {
                    model.functions.push(super::with_checked_type_origins(
                        function_export_from_checked(package_name, function_export, ParameterDefaults::Public),
                        &export.identity.type_origins,
                    ));
                }
                CheckedExportKind::Partial(partial_export) => {
                    model.partials.push(super::with_checked_type_origins(
                        partial_export_from_checked(partial_export),
                        &export.identity.type_origins,
                    ));
                }
                CheckedExportKind::Alias(alias_export) => {
                    model.aliases.push(super::with_checked_type_origins(
                        alias_export_from_checked(package_name, alias_export),
                        &export.identity.type_origins,
                    ));
                }
                CheckedExportKind::TypeAlias(type_alias_export) => {
                    model.type_aliases.push(super::with_checked_type_origins(
                        type_alias_export_from_checked(type_alias_export),
                        &export.identity.type_origins,
                    ));
                }
                CheckedExportKind::Model(model_export) => {
                    model.models.push(super::with_checked_type_origins(
                        model_export_from_checked(package_name, model_export),
                        &export.identity.type_origins,
                    ));
                }
                CheckedExportKind::Class(class_export) => {
                    model.classes.push(super::with_checked_type_origins(
                        class_export_from_checked(package_name, class_export),
                        &export.identity.type_origins,
                    ));
                }
                CheckedExportKind::Trait(trait_export) => {
                    model.traits.push(super::with_checked_type_origins(
                        trait_export_from_checked(package_name, trait_export),
                        &export.identity.type_origins,
                    ));
                }
                CheckedExportKind::Enum(enum_export) => {
                    model.enums.push(super::with_checked_type_origins(
                        enum_export_from_checked(package_name, enum_export),
                        &export.identity.type_origins,
                    ));
                }
                CheckedExportKind::Newtype(newtype_export) => {
                    model.newtypes.push(super::with_checked_type_origins(
                        newtype_export_from_checked(package_name, newtype_export),
                        &export.identity.type_origins,
                    ));
                }
                CheckedExportKind::Const(const_export) => {
                    model.consts.push(super::with_checked_type_origins(
                        const_export_from_checked(const_export),
                        &export.identity.type_origins,
                    ));
                }
                CheckedExportKind::Static(static_export) => {
                    model.statics.push(super::with_checked_type_origins(
                        static_export_from_checked(static_export),
                        &export.identity.type_origins,
                    ));
                }
            }
        }

        model.sort_deterministically();
        model
    }

    /// Sort every export group by stable public name.
    fn sort_deterministically(&mut self) {
        self.models.sort_by(|left, right| left.name.cmp(&right.name));
        self.aliases.sort_by(|left, right| left.name.cmp(&right.name));
        self.partials.sort_by(|left, right| left.name.cmp(&right.name));
        self.classes.sort_by(|left, right| left.name.cmp(&right.name));
        self.functions.sort_by(|left, right| left.name.cmp(&right.name));
        self.traits.sort_by(|left, right| left.name.cmp(&right.name));
        self.enums.sort_by(|left, right| left.name.cmp(&right.name));
        self.type_aliases.sort_by(|left, right| left.name.cmp(&right.name));
        self.newtypes.sort_by(|left, right| left.name.cmp(&right.name));
        self.consts.sort_by(|left, right| left.name.cmp(&right.name));
        self.statics.sort_by(|left, right| left.name.cmp(&right.name));
    }

    /// Rewrite newtype composition references through the public identity graph selected for this package.
    fn rewrite_newtype_underlying_names_to_public_exports(&mut self, exports: &[CheckedNamedExport]) {
        let mut public_names_by_source: std::collections::HashMap<Vec<String>, Vec<String>> =
            std::collections::HashMap::new();
        for export in exports {
            if !matches!(
                &export.kind,
                CheckedExportKind::Model(_)
                    | CheckedExportKind::Class(_)
                    | CheckedExportKind::Enum(_)
                    | CheckedExportKind::Newtype(_)
            ) {
                continue;
            }
            let source_path = match &export.identity.projection {
                CheckedExportProjection::Direct => &export.identity.source_path,
                CheckedExportProjection::Alias { target_path } | CheckedExportProjection::Reexport { target_path } => {
                    target_path
                }
                CheckedExportProjection::Partial { .. } => continue,
            };
            public_names_by_source
                .entry(source_path.clone())
                .or_default()
                .push(export.name.clone());
        }
        let public_names = public_names_by_source
            .into_iter()
            .filter_map(|(source_path, mut names)| {
                let source_name = source_path.last()?;
                names.sort();
                names.dedup();
                let preferred = names
                    .iter()
                    .find(|name| *name == source_name)
                    .cloned()
                    .unwrap_or_else(|| names[0].clone());
                Some((source_path, preferred))
            })
            .collect::<std::collections::HashMap<_, _>>();
        let mut source_paths_by_leaf: std::collections::HashMap<String, Vec<Vec<String>>> =
            std::collections::HashMap::new();
        for source_path in public_names.keys() {
            if let Some(source_name) = source_path.last() {
                source_paths_by_leaf
                    .entry(source_name.clone())
                    .or_default()
                    .push(source_path.clone());
            }
        }
        for newtype in &mut self.newtypes {
            let owner_module_path = exports
                .iter()
                .find(|export| export.name == newtype.name && matches!(&export.kind, CheckedExportKind::Newtype(_)))
                .map(|export| match &export.identity.projection {
                    CheckedExportProjection::Direct => export.identity.source_path.as_slice(),
                    CheckedExportProjection::Alias { target_path }
                    | CheckedExportProjection::Reexport { target_path } => target_path.as_slice(),
                    CheckedExportProjection::Partial { .. } => export.identity.source_path.as_slice(),
                })
                .and_then(|path| path.split_last().map(|(_, module_path)| module_path.to_vec()))
                .unwrap_or_default();
            rewrite_type_ref_names(
                &mut newtype.underlying,
                &owner_module_path,
                &public_names,
                &source_paths_by_leaf,
            );
        }
    }
}

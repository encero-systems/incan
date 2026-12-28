//! Library-specific namespace facts remain under the existing source and dependency identity.

use super::{Arc, BTreeMap, CanonicalSymbolId, CheckedNamespaceInterface, HashMap, Symbol, SymbolKind};

/// Raw declaration inputs written with the namespace in its one typed record.
#[derive(Clone, Debug)]
pub(super) struct NamespacePublicationSource {
    pub(super) value: Arc<crate::library_publication::NamespacePublicationInputs>,
}

/// Remove private aliases from the consumer surface while moving their already collected syntax metadata and exact
/// positions to the source publication inputs. Each declaration is visited once and no alias payload is copied.
pub(super) fn take_private_aliases(
    api: &mut crate::api_metadata::CheckedApiMetadata,
) -> Vec<(usize, crate::api_metadata::ApiAlias)> {
    let mut position = 0;
    let mut positions = Vec::new();
    let aliases: Vec<_> = api
        .declarations
        .extract_if(.., |declaration| {
            let current = position;
            position += 1;
            let private = matches!(declaration, crate::api_metadata::ApiDeclaration::Alias(alias) if !alias.is_public);
            if private {
                positions.push(current);
            }
            private
        })
        .filter_map(|declaration| match declaration {
            crate::api_metadata::ApiDeclaration::Alias(alias) => Some(alias),
            _ => None,
        })
        .collect();
    positions.into_iter().zip(aliases).collect()
}

impl NamespacePublicationSource {
    /// Retain source facts only after the namespace has proved it is complete enough to retain.
    pub(super) fn capture(
        entry: Option<crate::ast::Span>,
        checker: &crate::typechecker::TypeChecker,
        exports: Vec<crate::library_exports::CheckedNamedExport>,
        private_aliases: Vec<(usize, crate::api_metadata::ApiAlias)>,
    ) -> Self {
        let value =
            crate::library_publication::NamespacePublicationInputs::capture(entry, checker, exports, private_aliases);
        Self { value: Arc::new(value) }
    }
}

impl CheckedNamespaceInterface {
    /// Retain the completed declaration products after namespace admission. A namespace that already has its library
    /// contribution needs no raw copy; all other rows retain facts without projecting that contribution.
    pub(super) fn retain_publication_inputs(
        &mut self,
        entry: Option<crate::ast::Span>,
        checker: &crate::typechecker::TypeChecker,
        exports: Vec<crate::library_exports::CheckedNamedExport>,
        private_aliases: Vec<(usize, crate::api_metadata::ApiAlias)>,
    ) {
        if self.publication.is_some() {
            return;
        }
        let inputs = NamespacePublicationSource::capture(entry, checker, exports, private_aliases);
        let facts = &inputs.value;
        let _retained = tracing::trace_span!(target: "incan::invocation",
            "incan_frontend::retain_namespace_publication_inputs", module = self.module_name,
            exports = facts.exports.len(), private_aliases = facts.private_aliases.len(),
            registry_definitions = facts.registry.definitions.len(),
            registry_descriptions = facts.registry.descriptions.len(),
            registry_entries = facts.registry.explicit_entries.len(), operations = facts.operations.len(),
            generated_members = facts.generated_members.len(), native_queries = facts.native_queries.len(),
            native_meanings = facts.native_meanings.len(), entry = facts.entry.is_some())
        .entered();
        self.publication_inputs = Some(inputs);
    }

    /// Complete source-owned native facts before publishing the library namespace, consuming the unique capsule.
    /// No declaration or body payload is copied; package publication retains only its own mutable projections.
    pub fn complete_publication(
        &mut self,
        meanings: std::collections::BTreeMap<
            incan_semantics_core::CompilerNodeId,
            Arc<incan_semantics_core::executable_representation::PreparedNativeMeaning>,
        >,
    ) -> Result<(), String> {
        let Some(publication) = self.publication.as_mut() else {
            return Ok(());
        };
        let value = Arc::get_mut(&mut publication.value)
            .ok_or("library publication was retained before its native facts completed")?;
        let mut selected: BTreeMap<_, _> = std::mem::take(&mut value.native_meanings).into_iter().collect();
        selected.extend(meanings);
        value.native_meanings = selected.into_iter().collect();
        value.validate()?;
        publication.encoded = value
            .to_bytes()
            .map_err(|why| format!("library namespace {} publication encode: {why}", self.module_name))?;
        Ok(())
    }

    /// Keep the checked nominal names required to validate and render the library's API documentation.
    /// Scope cloning shares immutable base payloads and copies only local handles; expression facts remain absent.
    pub fn publication_type_info(&self) -> Option<Arc<crate::typechecker::TypeCheckInfo>> {
        (self.publication.is_some() || self.publication_inputs.is_some()).then(|| {
            let mut info = crate::typechecker::TypeCheckInfo::default();
            info.declarations.named_type_identities = self.nominal_scope.as_ref().clone();
            Arc::new(info)
        })
    }

    /// Borrow the library contribution under the same validity as this checked interface.
    pub fn publication(&self) -> Option<Arc<crate::library_publication::ModulePublication>> {
        self.publication.as_ref().map(|value| Arc::clone(&value.value))
    }

    /// Restore capability name and scope lookups exactly as compiled public modules do. Resolved requirements stay
    /// in the publication capsule; importing a capability never supplies an implicit authority grant.
    pub(super) fn restore_library_capabilities(
        &self,
        symbols: &mut HashMap<String, SymbolKind>,
        rows: &mut Vec<(Symbol, Option<CanonicalSymbolId>)>,
    ) -> Result<(), String> {
        let Some(publication) = &self.publication else {
            return Ok(());
        };
        for checked in &publication.value.capabilities {
            let identity = &checked.capability;
            let name = &identity.declaration_name;
            let kind = SymbolKind::Capability(crate::symbols::CapabilityInfo {
                description: checked.description.clone(),
                scope: checked.scope.clone(),
                requires: Vec::new(),
                is_public: checked.is_public,
            });
            if symbols.insert(name.clone(), kind.clone()).is_some() {
                return Err(format!("checked namespace has duplicate capability `{name}`"));
            }
            rows.push((
                Symbol {
                    name: name.clone(),
                    kind,
                    span: identity.declaration_span,
                    scope: 0,
                },
                Some(identity.clone()),
            ));
        }
        Ok(())
    }
}

impl CheckedNamespaceInterface {
    /// Derive the missing library contribution from this admitted namespace's retained declaration facts. An older
    /// row without those facts stays absent, so its established rebuild diagnostic remains the consumer's refusal.
    /// The caller publishes the returned interface after its physical native owners complete; no checker body runs.
    pub fn with_derived_publication(
        &self,
        loaves: &Arc<crate::loaf_index::LoafIndex>,
        program: &crate::ast::Program,
        package: &str,
        registry_path: Vec<String>,
        published_path: &[String],
    ) -> Result<Option<Self>, String> {
        let Some(inputs) = &self.publication_inputs else {
            return Ok(None);
        };
        let _projection = tracing::trace_span!(target: "incan::invocation",
            "incan_frontend::derive_namespace_publication", module = self.module_name)
        .entered();
        let api = inputs.value.public_api(&self.api, &self.members, program, package)?;
        let value = inputs
            .value
            .project(api, program, package, registry_path, published_path, || {
                let mut reader = crate::typechecker::TypeChecker::new();
                reader.set_loaves(Arc::clone(loaves));
                reader.set_current_module_path(Some(self.module_path.clone()));
                reader.set_current_package_identity(Some(package.to_owned()));
                reader.install_dependency_interfaces_directly(&[self.installable().map_err(String::from)?]);
                reader.type_info.declarations.named_type_identities = self.nominal_scope.as_ref().clone();
                Ok(reader)
            })?;
        super::rows::admit_publication(&value, &self.module_path).map_err(String::from)?;
        let mut derived = self.clone();
        derived.publication_inputs = None;
        derived.publication = Some(super::NamespacePublication {
            value: Arc::new(value),
            encoded: Vec::new(),
        });
        Ok(Some(derived))
    }
}

//! Library-specific namespace facts remain under the existing source and dependency identity.

use super::{Arc, BTreeMap, CanonicalSymbolId, CheckedNamespaceInterface, HashMap, Symbol, SymbolKind};

impl CheckedNamespaceInterface {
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
        self.publication.as_ref().map(|_| {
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

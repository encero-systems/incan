//! Restore public registry contracts from the checked namespace and its own static signatures.

use super::{CheckedNamespaceInterface, HashMap, SymbolKind};
use crate::typechecker::{DependencyRegistryDefinitions, RegistryDefinitionInfo};

impl CheckedNamespaceInterface {
    /// Restore the registry contracts alongside the exact static signatures selected by namespace admission.
    pub(super) fn restore_registry_definitions(
        &self,
        symbols: &HashMap<String, SymbolKind>,
    ) -> Result<Option<DependencyRegistryDefinitions>, String> {
        if self.registry_subjects.is_empty() {
            return Ok(None);
        }
        let mut definitions = HashMap::new();
        for (binding, subjects) in &self.registry_subjects {
            let Some(SymbolKind::Static(storage)) = symbols.get(binding) else {
                return Err(format!("checked namespace registry `{binding}` has no public static"));
            };
            let definition = RegistryDefinitionInfo::from_static_type(&storage.ty, subjects.clone(), true)
                .ok_or_else(|| format!("checked namespace registry `{binding}` has no owner types"))?;
            if definitions.insert(binding.clone(), definition).is_some() {
                return Err(format!(
                    "checked namespace registry `{binding}` was published more than once"
                ));
            }
        }
        Ok(Some(DependencyRegistryDefinitions {
            owner_module_path: self.module_path.clone(),
            definitions,
        }))
    }
}

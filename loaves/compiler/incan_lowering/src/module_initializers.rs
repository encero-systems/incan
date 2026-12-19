//! Checked module initialization authority indexed from the unit's storage declarations.

use std::collections::{BTreeMap, btree_map::Entry};
use std::sync::Arc;

use incan_semantics_core::body_ir::{StaticDeclaration, StaticInitializer};

use crate::computed_statics::{ModuleInitializationCall, linked_static_item, module_initializer_name, static_owner};
use crate::plan_indices::plan_index;

/// The first admitted entry and locally forced cells of each module, shared across its frames.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct ModuleInitializers(BTreeMap<String, ModuleInitialization>);

/// The module's entry binding and its local computed cells in declaration order.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct ModuleInitialization {
    #[serde(with = "crate::receipt_fields")]
    entry: Arc<ModuleInitializationCall>,
    forced: Vec<i64>,
}

impl ModuleInitializers {
    /// Index the initial checked storage generation before any frame can enter its module.
    pub(crate) fn checked(statics: &[StaticDeclaration]) -> Self {
        let mut initializers = Self::default();
        initializers.append(0, statics);
        initializers
    }

    /// Admit only the newly resolved storage declarations, preserving the first entry and local cell order.
    pub(crate) fn append(&mut self, start: usize, statics: &[StaticDeclaration]) {
        for (offset, declaration) in statics.iter().enumerate() {
            let linked = match &declaration.initial {
                StaticInitializer::Computed(_) => None,
                StaticInitializer::Linked(accessors) => {
                    let Some(path) = accessors.initialize_module.as_deref() else {
                        continue;
                    };
                    let Some(path) = linked_static_item(declaration, path) else {
                        continue;
                    };
                    Some(path)
                }
                _ => continue,
            };
            let local = linked.is_none();
            let module = match self.0.entry(static_owner(declaration)) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let call = match linked {
                        Some(path) => ModuleInitializationCall::Linked(path),
                        None => ModuleInitializationCall::Local(module_initializer_name(entry.key())),
                    };
                    entry.insert(ModuleInitialization {
                        entry: Arc::new(call),
                        forced: Vec::new(),
                    })
                }
            };
            if local {
                module.forced.push(plan_index(start + offset));
            }
        }
    }

    /// Lend the first checked local or producer-owned entry for this exact module.
    pub(crate) fn entry(&self, owner: &str) -> Option<&Arc<ModuleInitializationCall>> {
        self.0.get(owner).map(|module| &module.entry)
    }

    /// Lend a module's own cells in their checked order, including the first cell's completion slot.
    pub(crate) fn computed_cells(&self, owner: &str) -> &[i64] {
        self.0.get(owner).map_or(&[], |module| module.forced.as_slice())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use incan_semantics_core::body_ir::{LinkedStaticAccessors, StaticDeclaration, StaticInitializer};
    use incan_semantics_core::{
        CanonicalSymbolId, HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind, SymbolOrigin,
    };

    use super::{ModuleInitializationCall, ModuleInitializers};
    use crate::computed_statics::static_owner;
    use crate::tests::bodies::empty_body;

    /// A computed cell of one checked package module.
    fn declaration(name: &str) -> StaticDeclaration {
        let mut canonical = CanonicalSymbolId::module_declaration(
            vec!["state".into()],
            name,
            SemanticSourceTargetKind::Static,
            HirSourceSpan::new(0, 20),
        );
        canonical.origin = SymbolOrigin::Package {
            library: "producer".into(),
            module_path: vec!["state".into()],
        };
        StaticDeclaration {
            canonical,
            ty: IncanType::Primitive(IncanPrimitiveType::Int),
            initial: StaticInitializer::Computed(Box::new(empty_body(name))),
        }
    }

    /// The first producer entry stays selected while later declarations extend local initialization.
    #[test]
    fn module_initializers_keep_the_producer_entry_when_local_cells_arrive() -> Result<(), String> {
        let mut linked = declaration("linked");
        let accessors =
            LinkedStaticAccessors::for_declaration(&linked).ok_or("linked fixture did not publish storage")?;
        linked.initial = StaticInitializer::Linked(Box::new(accessors));
        let owner = static_owner(&linked);
        let mut index = ModuleInitializers::checked(&[linked]);
        let entry = index.entry(&owner).cloned().ok_or("missing producer module entry")?;
        assert!(matches!(entry.as_ref(), ModuleInitializationCall::Linked(_)));
        assert!(index.computed_cells(&owner).is_empty());

        index.append(1, &[declaration("first"), declaration("second")]);
        assert_eq!(index.computed_cells(&owner), [1, 2]);
        assert!(Arc::ptr_eq(
            &entry,
            index.entry(&owner).ok_or("missing retained producer module entry")?
        ));
        Ok(())
    }
}

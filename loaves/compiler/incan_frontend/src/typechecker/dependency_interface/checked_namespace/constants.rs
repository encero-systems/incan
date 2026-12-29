//! Checked constant facts kept by namespace rows, with exact refusal and dependency-witness provenance.

use super::{CheckedNamespaceInterface, Declaration, Program, TypeChecker};
use crate::typechecker::structural_consts::StructuralConstValue;
use incan_semantics_core::{CanonicalSymbolId, SemanticRegistryValue};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// Snapshot the public constants through the checker's shared classifier. Already retained values share one payload
/// allocation with the live checker; no source is read and no initializer is reconstructed by an importer.
pub(super) fn capture(
    program: &Program,
    checker: &TypeChecker,
    api: &crate::api_metadata::CheckedApiMetadata,
) -> (
    BTreeMap<String, Arc<SemanticRegistryValue>>,
    BTreeMap<String, String>,
    Vec<u8>,
) {
    let names = api
        .declarations
        .iter()
        .filter_map(|declaration| {
            let crate::api_metadata::ApiDeclaration::Const(konst) = declaration else {
                return None;
            };
            Some(konst.name.as_str())
        })
        .collect::<std::collections::BTreeSet<_>>();
    let mut values = BTreeMap::new();
    let mut refusals = BTreeMap::new();
    for declaration in &program.declarations {
        let Declaration::Const(konst) = &declaration.node else {
            continue;
        };
        if !names.contains(konst.name.as_str()) {
            continue;
        }
        match checker.registry_const_value(konst, true) {
            Ok(value) => {
                values.insert(konst.name.clone(), value);
            }
            Err(reason) => {
                refusals.insert(konst.name.clone(), reason);
            }
        }
    }
    let witness = if values.is_empty() && refusals.is_empty() {
        Vec::new()
    } else {
        crate::typechecker::dependency_registry::const_declarations_witness(program).to_vec()
    };
    (values, refusals, witness)
}

impl CheckedNamespaceInterface {
    /// Read only the producer's recorded value or its original refusal. Types remain in the API declaration rows.
    pub(super) fn restored_const(&self, name: &str) -> Option<StructuralConstValue> {
        self.structural_consts
            .get(name)
            .map(|value| Ok(Arc::clone(value)))
            .or_else(|| self.const_refusals.get(name).map(|why| Err(why.clone())))
    }

    /// Each constant must have exactly one producer answer, and the witness must have its established digest width.
    pub(super) fn validate_constants(&self) -> Result<(), String> {
        let mut expected = 0;
        for declaration in &self.api.declarations {
            if let crate::api_metadata::ApiDeclaration::Const(konst) = declaration {
                expected += 1;
                if self.structural_consts.contains_key(&konst.name) == self.const_refusals.contains_key(&konst.name) {
                    return Err(format!(
                        "checked namespace const `{}` needs exactly one structural result",
                        konst.name
                    ));
                }
            }
        }
        if expected != self.structural_consts.len() + self.const_refusals.len()
            || (expected > 0 && self.const_witness.len() != 32)
            || (expected == 0 && !self.const_witness.is_empty())
        {
            return Err("checked namespace constants disagree with their declarations or witness".into());
        }
        Ok(())
    }

    /// Reinstall the same const-declaration digest a fresh provider publishes, keyed by its canonical const identities.
    pub(super) fn restore_const_witnesses(&self) -> Result<HashMap<CanonicalSymbolId, [u8; 32]>, String> {
        if self.const_witness.is_empty() {
            return Ok(HashMap::new());
        }
        let witness: [u8; 32] = self
            .const_witness
            .as_slice()
            .try_into()
            .map_err(|_| "invalid namespace const witness")?;
        self.api
            .declarations
            .iter()
            .filter_map(|declaration| {
                let crate::api_metadata::ApiDeclaration::Const(konst) = declaration else {
                    return None;
                };
                Some(
                    self.identities
                        .get(&konst.name)
                        .cloned()
                        .map(|identity| (identity, witness))
                        .ok_or_else(|| format!("checked namespace const `{}` has no identity", konst.name)),
                )
            })
            .collect()
    }
}

impl TypeChecker {
    /// Use the registered dependency path when present and otherwise the current module's path or name.
    pub(in crate::typechecker) fn provider_seal_path(&self, module_name: &str) -> Vec<String> {
        self.dependency_module_path_segments
            .get(module_name)
            .cloned()
            .or_else(|| self.current_module_path.clone())
            .unwrap_or_else(|| vec![module_name.to_string()])
    }
}

/// Inspect shared constant payloads through borrowed serialization, preserving the existing snapshot bytes without
/// enabling a new dependency feature or copying the payload into an owned temporary table.
pub(in crate::typechecker::dependency_interface) fn snapshot(
    values: &HashMap<CanonicalSymbolId, StructuralConstValue>,
    include: impl Fn(&CanonicalSymbolId) -> bool,
) -> super::super::DependencyInterfaceTableSnapshot {
    let mut entries = values
        .iter()
        .filter(|(key, _)| include(key))
        .map(|(key, value)| {
            let borrowed = value.as_ref().map(Arc::as_ref).map_err(String::as_str);
            super::super::stable_encode(&(key, borrowed))
        })
        .collect::<Vec<_>>();
    entries.sort();
    super::super::DependencyInterfaceTableSnapshot {
        name: "registry_consts",
        entries,
    }
}

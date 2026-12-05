//! Checked receiver dispatch and constructor order for class inheritance.

use std::collections::{BTreeMap, HashSet};

use super::TypeChecker;
use super::type_info::BodyIrClassInheritance;
use crate::ast::{Declaration, Program};
use crate::symbols::{ClassInfo, MethodInfo, TypeInfo};
use incan_semantics_core::SymbolOrigin;
use incan_semantics_core::body_ir::{ClassInheritance, ClassMethodImplementation};

impl TypeChecker {
    /// Retain the checked parent edge, constructor order and nearest implementation of each inherited receiver slot.
    pub(super) fn record_body_ir_class_inheritance(&mut self, program: &Program) {
        let mut retained = Vec::new();
        for declaration in &program.declarations {
            let Declaration::Class(class) = &declaration.node else {
                continue;
            };
            let Some(parent) = class.extends.as_deref() else {
                continue;
            };
            if let Some(facts) = self.body_ir_class_inheritance(&class.name, parent) {
                retained.push((class.name.clone(), facts));
            }
        }
        self.type_info.declarations.body_ir_class_inheritance.extend(retained);
    }

    /// Select ancestor member identities from the checked class tables. Repeated entries in those tables represent
    /// the same inherited slot. Replacing a stored field or naming a bare generic base has no native layout contract.
    fn body_ir_class_inheritance(&self, name: &str, parent_name: &str) -> Option<BodyIrClassInheritance> {
        let TypeInfo::Class(info) = self.lookup_type_info(name)? else {
            return None;
        };
        let parent = self.symbols.module_type_identity(parent_name)?.clone();
        let field_identities = info
            .field_order
            .iter()
            .map(|name| info.fields.get(name)?.identity.clone())
            .collect::<Option<Vec<_>>>()?;
        let mut members = BTreeMap::new();
        let mut seen = HashSet::from([name]);
        let mut current = Some(parent_name);
        while let Some(ancestor_name) = current {
            if !seen.insert(ancestor_name) {
                return None;
            }
            let TypeInfo::Class(ancestor) = self.lookup_type_info(ancestor_name)? else {
                return None;
            };
            if !inheritable_layout(info, ancestor) {
                return None;
            }
            for slot in ancestor.methods.keys() {
                let methods = class_method_overloads(ancestor, slot)?;
                let selected = class_method_overloads(info, slot)?;
                for method in methods.iter().filter(|method| method.receiver.is_some()) {
                    let implementation = self.inherited_class_overload(method, methods.len(), selected)?;
                    members.insert(
                        self.checked_receiver_method(slot, method)?,
                        self.checked_receiver_method(slot, implementation)?,
                    );
                }
            }
            for (slot, property) in &ancestor.properties {
                members.insert(
                    property.identity.as_ref()?,
                    info.properties.get(slot)?.identity.as_ref()?,
                );
            }
            if matches!(self.symbols.module_type_identity(ancestor_name).map(|id| &id.origin),
                Some(SymbolOrigin::Package { library, .. }) if self.loaves.package_names().any(|(_, name)| name == library))
            {
                break;
            }
            current = ancestor.extends.as_deref();
        }
        let methods = members
            .into_iter()
            .map(|(method, implementation)| ClassMethodImplementation {
                method: method.clone(),
                implementation: implementation.clone(),
            })
            .collect();
        Some(BodyIrClassInheritance {
            inheritance: ClassInheritance { parent, methods },
            field_identities,
        })
    }

    /// Preserve the original overload when a class inherits the group and select a unique checked call shape when
    /// the nearest class declares an overriding group. A lone override keeps the existing single-member rule.
    fn inherited_class_overload<'a>(
        &self,
        method: &MethodInfo,
        previous_count: usize,
        selected: &'a [MethodInfo],
    ) -> Option<&'a MethodInfo> {
        if let Some(exact) = selected.iter().find(|candidate| candidate.identity == method.identity) {
            return Some(exact);
        }
        if previous_count == 1 && selected.len() == 1 {
            return selected.first();
        }
        let mut compatible = selected
            .iter()
            .filter(|candidate| self.method_overload_shapes_conflict(method, candidate));
        let implementation = compatible.next()?;
        compatible.next().is_none().then_some(implementation)
    }

    /// Only concrete receiver bodies with an original declaration can participate in inherited instance dispatch.
    fn checked_receiver_method<'a>(
        &self,
        slot: &str,
        method: &'a MethodInfo,
    ) -> Option<&'a incan_semantics_core::CanonicalSymbolId> {
        (method.receiver.is_some()
            && method.has_body
            && method.alias_of.is_none()
            && !method.params.iter().any(|param| param.is_partial_preset)
            && !self
                .type_info
                .declarations
                .decorated_method_bindings
                .contains_key(&(method.owner.as_deref()?.to_string(), slot.to_string())))
        .then_some(method.identity.as_ref()?)
    }
}

/// A checked method table records each overload's identity, including when a whole group is inherited unchanged.
fn class_method_overloads<'a>(class: &'a ClassInfo, name: &str) -> Option<&'a [MethodInfo]> {
    class
        .method_overloads
        .get(name)
        .map(Vec::as_slice)
        .or_else(|| class.methods.get(name).map(std::slice::from_ref))
}

/// The parent's storage must be the checked prefix of the child's layout with the original field identities.
fn inheritable_layout(child: &ClassInfo, parent: &ClassInfo) -> bool {
    parent.type_params.is_empty()
        && parent.field_order.iter().enumerate().all(|(index, field)| {
            child.field_order.get(index) == Some(field)
                && child.fields.get(field).and_then(|field| field.identity.as_ref())
                    == parent.fields.get(field).and_then(|field| field.identity.as_ref())
        })
}

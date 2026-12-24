//! Checked receiver dispatch and constructor order for class inheritance.

use std::collections::{BTreeMap, HashSet};

use super::TypeChecker;
use super::type_info::BodyIrClassInheritance;
use crate::ast::{Declaration, Expr, Program, Span, Spanned, Statement};
use crate::symbols::{ClassInfo, MethodInfo, ResolvedType, TypeInfo};
use incan_semantics_core::CanonicalSymbolId;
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

    /// Project the explicit receiver arguments this source module checked against its own class types.
    /// The driver applies these obligations to the selected inheritance edges across the unit.
    pub fn source_receiver_requirements(
        &self,
        program: &Program,
    ) -> BTreeMap<CanonicalSymbolId, (CanonicalSymbolId, Span)> {
        let mut requirements = BTreeMap::new();
        for declaration in &program.declarations {
            let Declaration::Class(class) = &declaration.node else {
                continue;
            };
            let Some(owner) = self.symbols.module_type_identity(&class.name) else {
                continue;
            };
            for method in &class.methods {
                let Some(body) = &method.node.body else { continue };
                let Some(identity) = self
                    .type_info
                    .declarations
                    .member_declaration_identities
                    .get(&method.span)
                else {
                    continue;
                };
                if method.node.receiver.is_some()
                    && let Some(call) = self.parent_typed_receiver_call(body, owner)
                {
                    requirements.insert(identity.clone(), (owner.clone(), call));
                }
            }
        }
        requirements
    }

    /// Find a call whose checked argument binding requires the declaring class for an explicit receiver use.
    fn parent_typed_receiver_call(&self, body: &[Spanned<Statement>], owner: &CanonicalSymbolId) -> Option<Span> {
        let mut refused = None;
        incan_syntax::ast_walk::any_spanned_expr_in_body(body, |expr, span| {
            let (args, reference) = match expr {
                Expr::Call(callee, _, args) => (args, callee.span),
                Expr::MethodCall(_, _, _, args) => (args, span),
                _ => return false,
            };
            let Some(identity) = self.type_info.resolved_identity(reference) else {
                return false;
            };
            let bindings = &self.type_info.declarations;
            let declared = bindings
                .function_bindings_by_span
                .get(&identity.declaration_span)
                .or_else(|| bindings.method_bindings_by_span.get(&identity.declaration_span))
                .filter(|binding| binding.identity.as_ref() == Some(identity));
            let Some(parameters) = declared
                .map(|binding| binding.params.as_slice())
                .or_else(|| self.type_info.call_site_callable_params(span))
            else {
                return false;
            };
            let requires_parent =
                Self::arguments_with_parameters(parameters, args)
                    .into_iter()
                    .any(|(argument, parameter)| {
                        Self::receiver_read(argument)
                            && parameter
                                .is_some_and(|parameter| self.nominal_argument_owner(&parameter.ty) == Some(owner))
                    });
            if requires_parent {
                refused = Some(span);
            }
            requires_parent
        });
        refused
    }

    /// Identify an explicit receiver argument through grouping. A parent value by itself does not imply a receiver.
    fn receiver_read(expression: &Spanned<Expr>) -> bool {
        match &expression.node {
            Expr::Paren(inner) => Self::receiver_read(inner),
            Expr::SelfExpr => true,
            _ => false,
        }
    }

    /// Inspect the nominal name a checked parameter demands through aliases and ownership wrappers.
    fn nominal_argument_owner(&self, ty: &ResolvedType) -> Option<&CanonicalSymbolId> {
        let expanded = self.expand_type_aliases(ty.clone());
        let value = self.explicit_ownership_value_type(&expanded);
        match value.as_ref().unwrap_or(&expanded) {
            ResolvedType::Named(name) | ResolvedType::Generic(name, _) => self
                .type_info
                .declarations
                .named_type_identities
                .get(name)
                .or_else(|| self.symbols.module_type_identity(name)),
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => self.nominal_argument_owner(inner),
            _ => None,
        }
    }

    /// Select ancestor member identities from the checked class tables. Repeated entries in those tables represent
    /// the same inherited slot. Aliases and partials use their target's concrete receiver slot.
    fn body_ir_class_inheritance(&self, name: &str, parent_name: &str) -> Option<BodyIrClassInheritance> {
        let TypeInfo::Class(info) = self.lookup_type_info(name)? else {
            return None;
        };
        let module = &self.symbols.module_type_identity(name)?.origin;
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
                for method in methods
                    .iter()
                    .filter(|method| method.receiver.is_some() && method.alias_of.is_none())
                {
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
            // A class of another module names its own parent there, where this module cannot look. Its tables already
            // hold what it inherits, and Body IR adds the slots that it overrides from its own checked edge.
            if self.symbols.module_type_identity(ancestor_name).map(|id| &id.origin) != Some(module) {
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
    (parent.type_params.is_empty() || parent.type_params.len() == child.type_params.len())
        && parent.field_order.iter().enumerate().all(|(index, field)| {
            child.field_order.get(index) == Some(field)
                && child.fields.get(field).and_then(|field| field.identity.as_ref())
                    == parent.fields.get(field).and_then(|field| field.identity.as_ref())
        })
}

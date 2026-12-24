//! Expand generic loan labels in the field order of flattened source-owned native carriers.

use std::collections::BTreeMap;

use incan_lang::lang::types::ownership::{OwnershipMode, from_str as ownership_mode};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{Body, BodyIrModule};

use crate::native_type_identity::{ConstructorIndex, native_owner};

use super::{SignatureLoan, SignatureLoans, child_binder, has_generic_loans, type_lifetimes};
use crate::plan_indices::plan_index;

/// Source templates are the authority for which binder each native field stores, and in which order.
pub(crate) struct SignatureLayouts<'a> {
    pub module: &'a BodyIrModule,
    pub constructors: &'a ConstructorIndex,
}

impl SignatureLayouts<'_> {
    /// Expand signature storage when a borrowed type argument supplies a lifetime to an input or result.
    pub(super) fn generic_slots(
        &self,
        body: &Body,
        names: &[String],
        arguments: &[IncanType],
    ) -> Option<SignatureLoans> {
        if names.len() != arguments.len() || names.is_empty() {
            return None;
        }
        let borrowed_binders = arguments
            .iter()
            .enumerate()
            .map(|(index, argument)| self.labels(argument, &BTreeMap::new(), &format!("t{index}"), &mut Vec::new()))
            .collect::<Vec<_>>();
        if !has_generic_loans(&borrowed_binders) {
            return None;
        }
        let binding = names.iter().map(String::as_str).zip(borrowed_binders).collect();
        let mut active = Vec::new();
        let result = self.labels(&body.return_type, &binding, "", &mut active);
        let mut slots: SignatureLoans = body
            .params
            .iter()
            .map(|parameter| self.labels(&parameter.ty, &binding, "", &mut active))
            .collect();
        slots.push(result);
        Some(slots)
    }

    /// Retain the declaration's binder paths inside a linked nominal, where its Rust type parameters are still
    /// structural type arguments. Source-owned closed layouts use the separate field-order signature above.
    pub(crate) fn linked_loans(&self, body: &Body, names: &[String], arguments: &[IncanType]) -> Vec<SignatureLoan> {
        let borrowed: BTreeMap<_, _> = names
            .iter()
            .zip(arguments)
            .enumerate()
            .filter_map(|(index, (name, ty))| {
                let slots = self.labels(ty, &BTreeMap::new(), "loan", &mut Vec::new());
                (!slots.is_empty()).then_some((name.as_str(), index))
            })
            .collect();
        let mut loans = Vec::new();
        if borrowed.is_empty() {
            return loans;
        }
        for (slot, parameter) in body.params.iter().enumerate() {
            self.linked_occurrences(
                &parameter.ty,
                &borrowed,
                false,
                plan_index(slot),
                &mut Vec::new(),
                &mut loans,
            );
        }
        self.linked_occurrences(
            &body.return_type,
            &borrowed,
            false,
            plan_index(body.params.len()),
            &mut Vec::new(),
            &mut loans,
        );
        loans
    }

    /// Record only exact binder positions reached through an authenticated linked alias type.
    fn linked_occurrences(
        &self,
        ty: &IncanType,
        binders: &BTreeMap<&str, usize>,
        linked: bool,
        slot: i64,
        path: &mut Vec<i64>,
        loans: &mut Vec<SignatureLoan>,
    ) {
        let (children, linked) = match ty {
            IncanType::TypeVar(name) => {
                if linked && let Some(parameter) = binders.get(name.as_str()) {
                    loans.push(SignatureLoan {
                        slot,
                        path: path.clone(),
                        parameter: *parameter,
                    });
                }
                return;
            }
            IncanType::Generic { base, args } => {
                let alias = self.linked_nominal(base);
                if !alias && self.nominal_fields(base).is_some() {
                    return;
                }
                match ownership_mode(base) {
                    Some(OwnershipMode::Owned) if args.len() == 1 => {
                        self.linked_occurrences(&args[0], binders, linked, slot, path, loans);
                        return;
                    }
                    _ => (args.as_slice(), alias || linked),
                }
            }
            IncanType::Tuple(items) => (items.as_slice(), linked),
            IncanType::Ref(inner) | IncanType::RefMut(inner) => (std::slice::from_ref(inner.as_ref()), linked),
            _ => return,
        };
        for (index, child) in children.iter().enumerate() {
            path.push(plan_index(index));
            self.linked_occurrences(child, binders, linked, slot, path, loans);
            path.pop();
        }
    }

    /// Read preordered reference slots. A specialized source nominal replaces its type arguments in the native AST
    /// with its fields' lifetime slots. Intrinsic and native generic paths keep their ordinary argument order.
    fn labels(
        &self,
        ty: &IncanType,
        bindings: &BTreeMap<&str, Vec<String>>,
        binder: &str,
        active: &mut Vec<String>,
    ) -> Vec<String> {
        match ty {
            IncanType::TypeVar(name) => bindings.get(name.as_str()).cloned().unwrap_or_default(),
            IncanType::Ref(inner) | IncanType::RefMut(inner) => {
                let mut labels = vec![binder.to_owned()];
                labels.extend(self.labels(inner, bindings, &child_binder(binder, 0), active));
                labels
            }
            IncanType::Named(name) => self
                .nominal_labels(name, Vec::new(), binder, active)
                .unwrap_or_default(),
            IncanType::Generic { base, args } => {
                if self.linked_nominal(base) {
                    return Vec::new();
                }
                let labeled_arguments = args
                    .iter()
                    .enumerate()
                    .map(|(index, argument)| self.labels(argument, bindings, &child_binder(binder, index), active))
                    .collect();
                self.generic_labels(base, labeled_arguments, binder, active)
            }
            IncanType::Tuple(items) => items
                .iter()
                .enumerate()
                .flat_map(|(index, item)| self.labels(item, bindings, &child_binder(binder, index), active))
                .collect(),
            _ => type_lifetimes(ty, &[], &[], binder),
        }
    }

    /// Keep ownership wrapper access explicit and delegate nominal flattening to its declaration.
    fn generic_labels(
        &self,
        base: &str,
        arguments: SignatureLoans,
        binder: &str,
        active: &mut Vec<String>,
    ) -> Vec<String> {
        let mut labels = Vec::new();
        match ownership_mode(base) {
            Some(OwnershipMode::Borrowed | OwnershipMode::BorrowedMut | OwnershipMode::Reference) => {
                labels.push(binder.to_owned());
            }
            Some(OwnershipMode::Owned) => {}
            None if self.nominal_fields(base).is_some() => {
                return self.nominal_labels(base, arguments, binder, active).unwrap_or_default();
            }
            None => {}
        }
        labels.extend(arguments.into_iter().flatten());
        labels
    }

    /// Substitute loan labels into the exact storage fields of a source-owned class or model.
    fn nominal_labels(
        &self,
        name: &str,
        arguments: SignatureLoans,
        binder: &str,
        active: &mut Vec<String>,
    ) -> Option<Vec<String>> {
        let (names, fields) = self.nominal_fields(name)?;
        if names.len() != arguments.len() || active.iter().any(|owner| owner == name) {
            return None;
        }
        let bindings = names.iter().map(String::as_str).zip(arguments).collect();
        active.push(name.to_owned());
        let labels = fields
            .iter()
            .enumerate()
            .flat_map(|(index, field)| self.labels(field, &bindings, &child_binder(binder, index), active))
            .collect();
        active.pop();
        Some(labels)
    }

    /// A native owner keeps its own storage and is never expanded as a source nominal.
    fn nominal_fields(&self, name: &str) -> Option<(&[String], &[IncanType])> {
        let position = self.constructors.owners.get(name)?;
        let declaration = self.module.nominal_declarations.get(*position)?;
        (!native_owner(declaration)).then_some((&declaration.type_parameters, &declaration.field_types))
    }

    /// Linked provider metadata supplies the native alias type instead of an injected local layout.
    fn linked_nominal(&self, name: &str) -> bool {
        self.constructors
            .owners
            .get(name)
            .and_then(|position| self.module.nominal_declarations.get(*position))
            .is_some_and(|declaration| !declaration.native_item.is_empty() && !native_owner(declaration))
    }
}

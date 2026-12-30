//! DD-0006 native lifetime contracts owned by the canonical ownership boundary.

use std::cell::RefCell;

use incan_lang::interop::RustItemKind;

use super::TypeChecker;
use super::type_answers::TypeQuestion;
use crate::ast::Span;
use crate::diagnostics::errors;
use crate::resolved_type_subst::map_resolved_type_leaves;
use crate::symbols::ResolvedType;

impl TypeChecker {
    /// Refuse a source return or field type that names a Rust type with lifetime parameters, before Body IR runs, and
    /// return whether it did.
    ///
    /// A source signature cannot state how such a value relates to the borrows it was made from, so the compiler has
    /// no lifetime contract to give rustc (DD-0006, `INCAN-T0120`). Parameters are not judged here: each call binds a
    /// parameter's lifetimes independently, borrowed or by value (#2368).
    pub(in crate::typechecker) fn refuse_lifetime_bearing_rust_type(&mut self, ty: &ResolvedType, span: Span) -> bool {
        let Some(path) = self.lifetime_bearing_rust_path(ty) else {
            return false;
        };
        self.errors.push(errors::rust_borrow_without_lifetime_contract(
            &self.diagnostic_rust_syntax(&path),
            span,
        ));
        true
    }

    /// Record that a `match`, `if let` or `while let` subject of type `ty` holds no loan: `ty` names no reference, no
    /// Rust type with lifetime parameters and no type still open, at any depth.
    ///
    /// Such a value cannot borrow from the temporaries made while evaluating it, so those temporaries end before the
    /// arms run. In `match connected.stream.borrow_mut().write_all(sent):` the `RefMut` guard then no longer borrows
    /// `connected` when an arm returns, and so moves, `connected`.
    pub(in crate::typechecker) fn note_loan_free_scrutinee(&mut self, ty: &ResolvedType, span: Span) {
        if !self.type_holds_native_loan(ty) {
            self.type_info.record_loan_free_scrutinee(span);
        }
    }

    /// Whether a checked value can retain a native loan through an explicit reference, an open type or a native
    /// owner whose declaration has lifetime parameters. Structural carrier arguments are visited recursively.
    pub(in crate::typechecker) fn type_holds_native_loan(&self, ty: &ResolvedType) -> bool {
        self.answer_type(TypeQuestion::HoldsNativeLoan, ty, || self.holds_open_or_native_loan(ty))
    }

    /// Visit the type's leaves for a reference, an open type or a native owner with lifetime parameters.
    fn holds_open_or_native_loan(&self, ty: &ResolvedType) -> bool {
        let holds_loan = RefCell::new(false);
        map_resolved_type_leaves(ty, &|node| {
            let open_or_borrowed = matches!(
                node,
                ResolvedType::Ref(_)
                    | ResolvedType::RefMut(_)
                    | ResolvedType::Function(..)
                    | ResolvedType::TypeVar(_)
                    | ResolvedType::SelfType
                    | ResolvedType::CallSiteInfer
                    | ResolvedType::Unknown
            );
            if !*holds_loan.borrow() && (open_or_borrowed || self.rust_type_path_with_lifetimes(node).is_some()) {
                *holds_loan.borrow_mut() = true;
            }
            None
        });
        holds_loan.into_inner()
    }

    /// Check the storage shape of an Incan value whose sources the graph evaluates. A function's arguments and
    /// return type describe invocations, while the stored value's loans are its checked captures. An authored type
    /// parameter receives dependencies through checked substitutions, not from its placeholder alone.
    pub(super) fn type_holds_source_storage_loan(&self, ty: &ResolvedType) -> bool {
        self.answer_type(TypeQuestion::HoldsStorageLoan, ty, || self.stores_native_loan(ty, true))
    }

    /// A returned value retains known storage loans, excluding unresolved payloads and a callable's invocation
    /// signature. Nominal fields use the same checked borrow-layout relation as ordinary function results.
    pub(super) fn type_holds_result_storage_loan(&self, ty: &ResolvedType) -> bool {
        self.type_holds_borrow(ty) || self.stores_native_loan(ty, false)
    }

    /// Visit owned storage for references and native owners with lifetime parameters. A source evaluation treats
    /// unresolved storage conservatively; a result admission check waits for its ordinary inference diagnostic.
    fn stores_native_loan(&self, ty: &ResolvedType, unresolved: bool) -> bool {
        match ty {
            ResolvedType::Ref(_) | ResolvedType::RefMut(_) => true,
            ResolvedType::SelfType | ResolvedType::CallSiteInfer | ResolvedType::Unknown => unresolved,
            ResolvedType::Generic(_, members) | ResolvedType::Tuple(members) => {
                self.rust_type_path_with_lifetimes(ty).is_some()
                    || members.iter().any(|member| self.stores_native_loan(member, unresolved))
            }
            ResolvedType::FrozenList(value) | ResolvedType::FrozenSet(value) | ResolvedType::TypeToken(value) => {
                self.stores_native_loan(value, unresolved)
            }
            ResolvedType::FrozenDict(key, value) => {
                self.stores_native_loan(key, unresolved) || self.stores_native_loan(value, unresolved)
            }
            _ => self.rust_type_path_with_lifetimes(ty).is_some(),
        }
    }

    /// Whether a native result structurally retains a Rust loan. Unlike the conservative scrutinee check, open source
    /// types are not loans by themselves: only references and native owners with lifetime parameters establish one.
    pub(in crate::typechecker) fn type_holds_native_signature_loan(&self, ty: &ResolvedType) -> bool {
        self.answer_type(TypeQuestion::HoldsSignatureLoan, ty, || self.holds_native_loan(ty))
    }

    /// Visit the type's leaves for a reference or a native owner with lifetime parameters.
    fn holds_native_loan(&self, ty: &ResolvedType) -> bool {
        let holds_loan = RefCell::new(false);
        map_resolved_type_leaves(ty, &|node| {
            let borrowed = matches!(node, ResolvedType::Ref(_) | ResolvedType::RefMut(_));
            if !*holds_loan.borrow() && (borrowed || self.rust_type_path_with_lifetimes(node).is_some()) {
                *holds_loan.borrow_mut() = true;
            }
            None
        });
        holds_loan.into_inner()
    }

    /// Return the path of the first Rust type `ty` names, at any depth, whose metadata declares lifetime parameters.
    fn lifetime_bearing_rust_path(&self, ty: &ResolvedType) -> Option<String> {
        let found = RefCell::new(None);
        map_resolved_type_leaves(ty, &|leaf| {
            if found.borrow().is_none()
                && let Some(path) = self.rust_type_path_with_lifetimes(leaf)
            {
                *found.borrow_mut() = Some(path);
            }
            None
        });
        found.into_inner()
    }

    /// Return the Rust path one type node names when that Rust type declares lifetime parameters.
    pub(in crate::typechecker) fn rust_type_path_with_lifetimes(&self, node: &ResolvedType) -> Option<String> {
        if !matches!(
            node,
            ResolvedType::RustPath(_) | ResolvedType::Generic(..) | ResolvedType::Named(_)
        ) {
            return None;
        }
        let path = self.rust_canonical_path_for_receiver_type(node)?;
        let metadata = self.rust_item_metadata_for_path(&path)?;
        let RustItemKind::Type(info) = &metadata.kind else {
            return None;
        };
        info.has_lifetime_params.then_some(path)
    }
}

//! How a local partial holds each preset (RFC 154: a local partial's presets are captures).
//!
//! A partial holds what `f(v)` at its call would use, and copies nothing the developer did not write:
//!
//! - a Copy value is copied when the partial is built, and a fresh value (a literal, a call, `v.clone()`) is owned by
//!   the partial;
//! - a place for a parameter the target borrows (`Borrowed[T]`, a native `&T`, or a plain `T` input) is borrowed
//!   through the partial's last call and lent to each call; a `BorrowedMut[T]` parameter, or a `mut self` receiver,
//!   borrows it exclusively;
//! - a value for an `Owned[T]` parameter is given to the target's one call, so the partial can be called once.
//!
//! A plain `T` input follows what its target does with it, as a direct call does: the target lends it on, or copies
//! it at the call when it keeps it. Whether a plain input is kept is settled after checking, so only the explicit
//! `Owned[T]` row makes a partial callable once.

use super::{CallableParam, Expr, PartialExpr, ResolvedType, Spanned, TypeChecker};
use crate::typechecker::type_info::PresetHold;
use incan_semantics_core::IncanInputAccess;

impl TypeChecker {
    /// Record how the partial holds each preset that it does not simply hold by value, and return whether any preset
    /// is an exclusive loan, which makes the partial a callable that changes what it holds.
    ///
    /// A preset of a parameter the target borrows exclusively must name a place the program may change, as the
    /// direct call's argument must.
    pub(super) fn record_partial_presets(&mut self, partial: &PartialExpr, projected: &[CallableParam]) -> bool {
        let mut exclusive = false;
        let mut held = false;
        for arg in &partial.args {
            let Some(param) = projected.iter().find(|param| param.name() == Some(arg.name.as_str())) else {
                continue;
            };
            let Some(hold) = self.preset_hold(&arg.value, param) else {
                continue;
            };
            if hold == PresetHold::LentExclusive {
                exclusive = true;
                self.refuse_write_through_read_only_binding(&arg.value, arg.value.span);
            }
            held = true;
            self.type_info
                .expressions
                .local_partial_presets
                .insert(arg.value.span, hold);
        }
        if held {
            // The partial's loans and transfers are checked by the body's ownership flow, as a bound method's are.
            self.note_native_borrow_body();
        }
        exclusive
    }

    /// Record the loan a method-of-value partial holds of its receiver place, as a bound method value does: a shared
    /// loan for `self`, an exclusive one for `mut self`, which needs a receiver the program may change.
    pub(super) fn record_partial_receiver(&mut self, receiver: &Spanned<Expr>, mutable: bool) {
        let hold = if mutable {
            self.refuse_write_through_read_only_binding(receiver, receiver.span);
            PresetHold::LentExclusive
        } else {
            PresetHold::Lent
        };
        self.type_info
            .expressions
            .local_partial_presets
            .insert(receiver.span, hold);
        self.note_native_borrow_body();
    }

    /// Select the row of the preset table for one preset, or nothing for a value the partial holds by value: a Copy
    /// value, a fresh value for a parameter the target only borrows, and a place for a `mut` parameter or an element.
    fn preset_hold(&self, value: &Spanned<Expr>, param: &CallableParam) -> Option<PresetHold> {
        let ty = self.type_info.expr_type(value.span)?;
        // A borrowed value is itself a loan: the partial holds it as one, however cheap the reference is to copy.
        let reference = matches!(ty, ResolvedType::Ref(_) | ResolvedType::RefMut(_));
        if !reference && (self.input_copy_value(ty) || matches!(ty, ResolvedType::Unknown)) {
            return None;
        }
        let access = match &param.ty {
            ResolvedType::Ref(_) => Some(IncanInputAccess::Shared),
            ResolvedType::RefMut(_) => Some(IncanInputAccess::Exclusive),
            ty => self.function_input_mode(ty).map(|(access, _)| access),
        };
        let place = self.preset_names_a_place(value);
        match access {
            Some(IncanInputAccess::Owned) => Some(PresetHold::Kept),
            Some(IncanInputAccess::Exclusive) if place => Some(PresetHold::LentExclusive),
            Some(IncanInputAccess::Shared | IncanInputAccess::InferredShared) if place => Some(PresetHold::Lent),
            None | Some(IncanInputAccess::Inferred) if place && !param.is_mut => Some(PresetHold::LentPlain),
            _ => None,
        }
    }

    /// Whether a preset names a place the partial can borrow: a local, `self` or a field of one, through parentheses.
    /// An element read, a call and any other expression make a fresh value.
    fn preset_names_a_place(&self, value: &Spanned<Expr>) -> bool {
        matches!(
            value.node,
            Expr::Ident(_) | Expr::SelfExpr | Expr::Field(..) | Expr::Paren(_)
        ) && self.partial_receiver_is_a_value_place(value)
    }
}

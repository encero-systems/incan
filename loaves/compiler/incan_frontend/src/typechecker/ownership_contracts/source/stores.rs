//! Source access for values entering checked aggregate storage.

use incan_lang::lang::builtins::BuiltinMethodId;
use incan_lang::lang::surface::constructors::ConstructorId;
use incan_lang::lang::surface::{dict_methods::DictMethodId, list_methods::ListMethodId, set_methods::SetMethodId};
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_lang::lang::types::ownership::OwnershipMode;
use incan_semantics_core::SymbolOrigin;

use super::retained_results::RetainedResult;
use super::{
    Access, Builder, Event, Expr, LoanId, Path, ResolvedType, Root, SemanticSourceTargetKind, Span, Spanned,
    Unavailable,
};
use crate::ast::{CallArg, DictEntry, ListEntry};

/// A checked builtin's argument stores one slot, copies a sequence of elements, or only observes its input.
pub(super) enum BuiltinInput<'a> {
    Store(&'a ResolvedType),
    Extend(&'a ResolvedType),
    Observe,
}

/// Use the selected builtin identity and checked receiver type to recover the destination of a written slot.
/// The lookup and membership methods, and the key of `pop`, observe their inputs even when the argument type matches a
/// stored slot.
pub(super) fn builtin_input(
    method: BuiltinMethodId,
    receiver: Option<&ResolvedType>,
    index: usize,
) -> Option<BuiltinInput<'_>> {
    let receiver = receiver.map(value_type);
    let arguments = match receiver {
        Some(ResolvedType::Generic(_, arguments)) => arguments.as_slice(),
        _ => &[],
    };
    match (method, arguments, index) {
        (BuiltinMethodId::List(ListMethodId::Append) | BuiltinMethodId::Set(SetMethodId::Add), [element], 0) => {
            Some(BuiltinInput::Store(element))
        }
        (BuiltinMethodId::Dict(DictMethodId::Insert | DictMethodId::SetDefault), [_, _], slot) => {
            arguments.get(slot).map(BuiltinInput::Store)
        }
        // `pop(key, default)` returns `default` itself when no entry holds the key, so the default moves in.
        (BuiltinMethodId::Dict(DictMethodId::Pop), [_, value], 1) => Some(BuiltinInput::Store(value)),
        (BuiltinMethodId::List(ListMethodId::Extend), [element], 0) => Some(BuiltinInput::Extend(element)),
        (
            BuiltinMethodId::List(ListMethodId::Append | ListMethodId::Extend)
            | BuiltinMethodId::Set(SetMethodId::Add)
            | BuiltinMethodId::Dict(DictMethodId::Insert | DictMethodId::SetDefault),
            _,
            _,
        ) => None,
        _ => Some(BuiltinInput::Observe),
    }
}

/// Follow borrowed access to the payload when the selected store materializes an owned value.
fn value_type(mut ty: &ResolvedType) -> &ResolvedType {
    while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = ty {
        ty = inner;
    }
    ty
}

impl Builder<'_> {
    /// A selected builtin store can settle transfer of a whole local that a checked view already reaches.
    /// A store through an alias or from a projection uses its existing access rules.
    pub(super) fn builtin_store_owner(&self, value: &Spanned<Expr>) -> bool {
        let value = ungroup_store(value);
        if self.graph.local_loans.is_empty() || !matches!(&value.node, Expr::Ident(_)) {
            return false;
        }
        let Some(binding) = self.checker.type_info.resolved_identity(value.span) else {
            return false;
        };
        binding.kind == SemanticSourceTargetKind::Local
            && !self.graph.local_loans.contains_key(binding)
            && self
                .graph
                .local_loans
                .values()
                .any(|loan| matches!(&self.graph.loans[loan.0].source.root, Root::Binding(owned) if owned == binding))
    }

    /// Retain the precise checked read of the builtin's source. Settlement can turn this event into an owned
    /// transfer without changing expression evaluation or the store's destination.
    pub(super) fn record_builtin_store(&mut self, value: &Spanned<Expr>, frontier: &[usize]) {
        let source = ungroup_store(value);
        if let [node] = frontier
            && self.graph.nodes[*node].span == source.span
            && let Event::Access {
                place,
                access: Access::Read,
                through: None,
            } = &self.graph.nodes[*node].event
            && place.projection.is_empty()
        {
            self.graph.builtin_store_reads.insert(*node);
        }
    }

    /// A list extension copies elements from the source list. A dependency-bearing element requires a checked
    /// receiving list that can retain each contributed loan.
    pub(super) fn extend_stored_values(
        &mut self,
        source: &Spanned<Expr>,
        element: &ResolvedType,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        if self.checker.type_holds_borrow(element) || self.checker.type_holds_native_loan(element) {
            return Err(missing_dependencies(source.span));
        }
        self.store_source_place(source, true)?;
        self.expression(source, incoming, false)
    }

    /// A legacy executable move can implement a cloneable source store without affecting what the source observes.
    /// Keep its exact event for executable consumers and project a shared read for RFC 129 place analysis.
    pub(super) fn record_store_read(&mut self, value: &Spanned<Expr>, frontier: &[usize]) {
        if !self.prospective {
            return;
        }
        let mut source = value;
        while let Expr::Paren(inner) = &source.node {
            source = inner;
        }
        if let [node] = frontier
            && self.graph.nodes[*node].span == source.span
            && matches!(
                &self.graph.nodes[*node].event,
                Event::Access { place, access: Access::Move, .. }
                    if !self.graph.captured_input(&place.root)
            )
            && self
                .checker
                .type_info
                .expr_type(value.span)
                .is_some_and(|ty| self.source_can_copy(ty))
        {
            self.graph.prospective_store_reads.insert(*node);
        }
    }

    /// Source copyability includes an available Clone contract even when the executable move is cheaper.
    pub(super) fn source_can_copy(&self, ty: &ResolvedType) -> bool {
        self.copy_value(ty) || self.checker.is_clone_type(value_type(ty))
    }

    /// Whether a stored value is an explicit exclusive borrow itself: a `BorrowedMut[T]` or `Reference[T]` parameter
    /// or local read whole, not a field or element read through it. Such a parameter is writable and never transfers,
    /// where a plain `mut` parameter transfers; a local carries its written mode. Only the borrow itself is never
    /// copied (RFC 164); a writable alias that `mut name = place` declares is read and copied.
    pub(super) fn stores_exclusive_borrow(&self, mut value: &Spanned<Expr>, path: &Path) -> bool {
        while let Expr::Paren(inner) = &value.node {
            value = inner;
        }
        let facts = &self.checker.type_info;
        if let Some(identity) = facts.resolved_identity(value.span)
            && let Some(mode) = facts.protocols.explicit_local_modes.get(identity)
            && mode.annotation != identity.declaration_span
        {
            return matches!(mode.mode, OwnershipMode::BorrowedMut | OwnershipMode::Reference);
        }
        let Root::Binding(identity) = &path.place.root else {
            return false;
        };
        identity.kind == SemanticSourceTargetKind::Parameter
            && path.place.projection.is_empty()
            && path.through.is_none()
            && self
                .graph
                .permissions
                .get(&path.place.root)
                .is_some_and(|permission| permission.writable && !permission.transferable)
    }

    /// Evaluate one argument against its checked storage type. Fresh aggregate values recurse through their
    /// checked component types. Copy or Clone permits a shared read, whereas a non-copyable place transfers.
    pub(super) fn stored_value(
        &mut self,
        value: &Spanned<Expr>,
        destination: &ResolvedType,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let ty = self.checker.type_info.expr_type(value.span).ok_or(Unavailable {
            span: value.span,
            reason: "store has no checked source value type".into(),
        })?;
        if matches!(ty, ResolvedType::Unknown | ResolvedType::CallSiteInfer)
            || matches!(destination, ResolvedType::Unknown | ResolvedType::CallSiteInfer)
        {
            return Err(Unavailable {
                span: value.span,
                reason: "store has unresolved source or destination type".into(),
            });
        }
        // A selected borrowed result can be materialized into an owned slot. Its source loan ends after the copy,
        // while a carrier that still holds a dependency needs the aggregate destination to retain it.
        if matches!(ty, ResolvedType::Ref(_) | ResolvedType::RefMut(_))
            && self.checker.type_info.value_destination_type(value.span).is_some()
            && self.source_can_copy(value_type(ty))
            && let Some(view) = self.view_source(value)?
        {
            let (incoming, path) = self.evaluate_view_source(value, view, incoming)?;
            return Ok(self.event(
                incoming,
                Event::Access {
                    place: path.place,
                    access: Access::Read,
                    through: path.through,
                },
                value.span,
            ));
        }
        if let Expr::Call(callee, _, _) = &value.node
            && self
                .checker
                .type_info
                .resolved_identity(callee.span)
                .is_some_and(|identity| identity.origin == SymbolOrigin::Builtin)
            && let Some((variant, arguments)) =
                super::super::builtins::carrier_construction(&self.checker.type_info, value)
        {
            return self.stored_carrier(variant, arguments, value.span, ty, incoming);
        }
        match &value.node {
            Expr::Paren(inner) => self.stored_value(inner, destination, incoming),
            Expr::Tuple(items) => self.stored_tuple(items, ty, value.span, incoming),
            Expr::List(entries) => self.stored_list(entries, ty, value.span, incoming, None),
            Expr::Dict(entries) => self.stored_dictionary(entries, ty, value.span, incoming, None),
            Expr::Set(items) => {
                let [element] = collection_arguments(ty, CollectionTypeId::Set, value.span)? else {
                    return Err(missing_components(value.span));
                };
                items
                    .iter()
                    .try_fold(incoming, |incoming, item| self.stored_value(item, element, incoming))
            }
            _ => self.access_stored_value(value, ty, incoming),
        }
    }

    /// Retain the loans of closure literals supplied to a checked collection slot on a fresh local.
    pub(super) fn stored_callable_collection(
        &mut self,
        value: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<RetainedResult, Unavailable> {
        let ty = self
            .checker
            .type_info
            .expr_type(value.span)
            .ok_or_else(|| missing_components(value.span))?;
        let mut loans = Vec::new();
        let incoming = match &value.node {
            Expr::List(entries) => self.stored_list(entries, ty, value.span, incoming, Some(&mut loans))?,
            Expr::Dict(entries) => self.stored_dictionary(entries, ty, value.span, incoming, Some(&mut loans))?,
            _ => return Err(missing_components(value.span)),
        };
        Ok(RetainedResult { incoming, loans })
    }

    /// Evaluate one slot in order. A checked collection owner gets the literal's capture dependencies alongside its
    /// value.
    fn stored_collection_element(
        &mut self,
        value: &Spanned<Expr>,
        element: &ResolvedType,
        incoming: Vec<usize>,
        loans: Option<&mut Vec<LoanId>>,
    ) -> Result<Vec<usize>, Unavailable> {
        let literal = super::super::builtins::view_call(value);
        if let Some(loans) = loans
            && element.stored_callable_signature().is_some()
            && matches!(literal.node, Expr::Closure(..))
        {
            let captured = self.inline_closure_input(literal, incoming)?;
            loans.extend(captured.loans);
            return Ok(captured.incoming);
        }
        self.stored_value(value, element, incoming)
    }

    /// A compiler-selected Option or Result constructor stores the value in its selected payload slot.
    fn stored_carrier(
        &mut self,
        variant: ConstructorId,
        arguments: &[CallArg],
        span: Span,
        ty: &ResolvedType,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let [CallArg::Positional(payload)] = arguments else {
            return Err(missing_components(span));
        };
        let (carrier, slot) = match variant {
            ConstructorId::Some => (CollectionTypeId::Option, 0),
            ConstructorId::Ok => (CollectionTypeId::Result, 0),
            ConstructorId::Err => (CollectionTypeId::Result, 1),
            _ => return Err(missing_components(span)),
        };
        let member = collection_arguments(ty, carrier, span)?
            .get(slot)
            .ok_or_else(|| missing_components(span))?;
        self.stored_value(payload, member, incoming)
    }

    /// Evaluate a fresh result or record the checked place's store access. A dependent owner needs a destination
    /// that can retain its loans rather than an access that would end them at the store.
    fn access_stored_value(
        &mut self,
        value: &Spanned<Expr>,
        ty: &ResolvedType,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        self.require_operator_call_access(value)?;
        if let Some(relation) = self.owned_relation(value)?.or(self.call_relation(value)?) {
            return self
                .evaluate_view_call(value, relation, incoming)
                .map(|(incoming, _)| incoming);
        }
        if let Some(relation) = self.native_result_relation(value)? {
            return self
                .evaluate_native_result(value, &relation, incoming)
                .map(|(incoming, _)| incoming);
        }
        // A selected `__getitem__` stores its call's result, never the indexed place.
        if self.checker.type_info.selected_index_input_call(value.span).is_some() {
            return self.expression(value, incoming, false);
        }
        // An exclusive borrow itself never receives an implicit copy (RFC 164): storing it is a transfer, which its
        // permission refuses. A value read through it is a read of a caller-visible place and is copied.
        if let Some(path) = self.optional_place(value)?
            && self.stores_exclusive_borrow(value, &path)
        {
            return self.access_place_expression(value, path, incoming, Access::Move);
        }
        let can_copy = self.source_can_copy(ty) && !self.captured_owner(value)?;
        let place = self.store_source_place(value, can_copy)?;
        if !can_copy && let Some(place) = place {
            return self.access_place_expression(value, place, incoming, Access::Move);
        }
        self.expression(value, incoming, false)
    }

    /// Require exact destination provenance for a retained value. Reading a copyable field into an independent
    /// destination uses its owner's loans during evaluation without storing the owner in the destination.
    fn store_source_place(&mut self, value: &Spanned<Expr>, can_copy: bool) -> Result<Option<Path>, Unavailable> {
        if can_copy
            && (self.graph.dependent_locals.is_empty()
                || !super::super::place_bindings::checked_place(&self.checker.type_info, value))
        {
            return Ok(None);
        }
        let place = self.optional_place(value)?;
        Ok(place)
    }

    /// A cloneable independent payload can be read through the checked arm binding and stored by value.
    /// Keep the read dependency on the match subject active for that access, without passing it to the destination.
    fn store_retains_dependencies(&self, path: &Path, can_copy: bool) -> bool {
        if self.graph.stored_dependencies(&path.place).is_empty() {
            return false;
        }
        let is_pattern_read = matches!(
            &path.place.root,
            super::Root::Binding(root) if self.pattern_read_dependencies.contains(root)
        );
        !can_copy || (path.place.projection.is_empty() && !is_pattern_read)
    }

    /// Evaluate each independently stored tuple component in written order.
    fn stored_tuple(
        &mut self,
        items: &[Spanned<Expr>],
        ty: &ResolvedType,
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let members = ty
            .tuple_elements()
            .filter(|members| members.len() == items.len())
            .ok_or_else(|| missing_components(span))?;
        items
            .iter()
            .zip(members)
            .try_fold(incoming, |incoming, (item, member)| {
                self.stored_value(item, member, incoming)
            })
    }

    /// Evaluate each list value. A spread reads the contributing collection rather than transferring its place.
    fn stored_list(
        &mut self,
        entries: &[ListEntry],
        ty: &ResolvedType,
        span: Span,
        mut incoming: Vec<usize>,
        mut loans: Option<&mut Vec<LoanId>>,
    ) -> Result<Vec<usize>, Unavailable> {
        let [element] = collection_arguments(ty, CollectionTypeId::List, span)? else {
            return Err(missing_components(span));
        };
        for entry in entries {
            incoming = match entry {
                ListEntry::Element(value) => {
                    self.stored_collection_element(value, element, incoming, loans.as_deref_mut())?
                }
                ListEntry::Spread(value) => self.expression(value, incoming, false)?,
            };
        }
        Ok(incoming)
    }

    /// Evaluate each key before its paired value. A dictionary spread observes the source dictionary.
    fn stored_dictionary(
        &mut self,
        entries: &[DictEntry],
        ty: &ResolvedType,
        span: Span,
        mut incoming: Vec<usize>,
        mut loans: Option<&mut Vec<LoanId>>,
    ) -> Result<Vec<usize>, Unavailable> {
        let [key, value] = collection_arguments(ty, CollectionTypeId::Dict, span)? else {
            return Err(missing_components(span));
        };
        for entry in entries {
            incoming = match entry {
                DictEntry::Pair(key_expr, value_expr) => {
                    let incoming = self.stored_value(key_expr, key, incoming)?;
                    self.stored_collection_element(value_expr, value, incoming, loans.as_deref_mut())?
                }
                DictEntry::Spread(other) => self.expression(other, incoming, false)?,
            };
        }
        Ok(incoming)
    }
}

/// Read a store source at its inner expression, where the checked place and access event are recorded.
fn ungroup_store(mut value: &Spanned<Expr>) -> &Spanned<Expr> {
    while let Expr::Paren(inner) = &value.node {
        value = inner;
    }
    value
}

/// Retain the checked component type of a literal's exact collection family.
fn collection_arguments(
    ty: &ResolvedType,
    collection: CollectionTypeId,
    span: Span,
) -> Result<&[ResolvedType], Unavailable> {
    match ty {
        ResolvedType::Generic(name, arguments) if collections::from_str(name) == Some(collection) => Ok(arguments),
        _ => Err(missing_components(span)),
    }
}

/// A missing component type cannot decide whether a source place transfers into a store.
fn missing_components(span: Span) -> Unavailable {
    Unavailable {
        span,
        reason: "store lacks checked aggregate component types".into(),
    }
}

/// A carrying store can complete only when the graph can retain its source dependencies at the destination.
fn missing_dependencies(span: Span) -> Unavailable {
    Unavailable {
        span,
        reason: "store needs checked destination dependency facts".into(),
    }
}

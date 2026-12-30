//! Structural value dependencies and stores, independent of a carrier or aggregate's spelling.

use super::super::flow::{HeldStore, LoanKind};
use super::{
    AssignmentStmt, Builder, CanonicalSymbolId, Event, Expr, LoanId, Path, Place, ResolvedType, Root, Span, Spanned,
    Unavailable,
};
use crate::ast::{CallArg, DictEntry, ListEntry};
use crate::ownership_metadata::SourceSlot;
use std::collections::{BTreeMap, BTreeSet};

/// A value's checked sources before it is stored. Borrowed paths need one result loan at the store boundary.
#[derive(Clone, Default)]
struct HeldValue {
    loans: BTreeSet<LoanId>,
    from: BTreeSet<CanonicalSymbolId>,
    borrowed: BTreeMap<Place, (Option<LoanId>, bool, bool)>,
}

impl HeldValue {
    /// Combine components without duplicating a source loan or borrowed place.
    fn extend(&mut self, other: Self) {
        self.loans.extend(other.loans);
        self.from.extend(other.from);
        self.borrowed.extend(other.borrowed);
    }
}

impl Builder<'_> {
    /// Evaluate the initializer once, then retain the value's dependencies at its actual local destination.
    pub(super) fn assignment(
        &mut self,
        assignment: &AssignmentStmt,
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let incoming = self.assignment_value(assignment, span, incoming)?;
        if incoming.is_empty() || assignment.name == "_" {
            return Ok(incoming);
        }
        let Some(root) = self
            .checker
            .type_info
            .resolved_write_identity(assignment.name_span, &assignment.name)
            .cloned()
        else {
            return Ok(incoming);
        };
        if self.graph.local_loans.contains_key(&root)
            || incoming
                .iter()
                .any(|node| self.graph.held.get(node).is_some_and(|store| store.local == root))
        {
            return Ok(incoming);
        }
        let held = if let Some(loans) = self.graph.dependent_locals.get(&root) {
            HeldValue {
                loans: loans.iter().copied().collect(),
                ..HeldValue::default()
            }
        } else {
            self.held_value(&assignment.value)?
        };
        if held.loans.is_empty()
            && held.from.is_empty()
            && held.borrowed.is_empty()
            && !self
                .checker
                .type_info
                .expr_type(assignment.value.span)
                .is_some_and(|ty| self.value_holds_loan(ty))
        {
            return Ok(incoming);
        }
        self.root(&root, assignment.name_span)?;
        self.record_held_store(root, held, true, assignment.value.span, assignment.name_span, incoming)
    }

    /// Retain the checked value at an aggregate's actual owning root. Projected writes accumulate dependencies.
    pub(super) fn store_held_value(
        &mut self,
        value: &Spanned<Expr>,
        destination: &Place,
        replaces: bool,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let held = self.held_value(value)?;
        if held.loans.is_empty() && held.from.is_empty() && held.borrowed.is_empty() {
            return Ok(incoming);
        }
        let Root::Binding(root) = &destination.root else {
            return Err(Unavailable {
                span: value.span,
                reason: "a stored loan requires a retained destination".into(),
            });
        };
        if self.static_effects.is_some() {
            let loans = held
                .loans
                .iter()
                .copied()
                .chain(
                    held.from
                        .iter()
                        .flat_map(|owner| self.graph.dependent_locals.get(owner).into_iter().flatten().copied()),
                )
                .filter(|id| {
                    self.graph.loans.get(id.0).is_some_and(|loan| {
                        matches!(&loan.source.root, Root::Binding(source)
                        if source.kind == incan_semantics_core::SemanticSourceTargetKind::Static)
                    })
                })
                .collect::<BTreeSet<_>>();
            if !loans.is_empty() {
                return self.escape_retained_result(
                    super::retained_results::RetainedResult {
                        incoming,
                        loans: loans.into_iter().collect(),
                    },
                    value.span,
                );
            }
        }
        self.record_held_store(root.clone(), held, replaces, value.span, value.span, incoming)
    }

    /// Retain the evaluated value of a new name. Scalar destinations do not inherit an aggregate's loans.
    pub(super) fn store_held_name(
        &mut self,
        name: &str,
        span: Span,
        value: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        if !self
            .checker
            .type_info
            .resolved_write_type(span, name)
            .is_some_and(|ty| self.value_holds_loan(ty))
        {
            return Ok(incoming);
        }
        let root = self
            .checker
            .type_info
            .resolved_write_identity(span, name)
            .cloned()
            .ok_or(Unavailable {
                span,
                reason: "stored value binding lacks its checked identity".into(),
            })?;
        let held = self.held_value(value)?;
        self.record_held_store(root, held, true, value.span, span, incoming)
    }

    /// Keep a projected pattern value's holder dependency without reevaluating its subject.
    pub(super) fn store_held_path(
        &mut self,
        name: &str,
        span: Span,
        source: &Place,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let ty = self
            .checker
            .type_info
            .resolved_write_type(span, name)
            .or_else(|| self.checker.type_info.expr_type(span));
        if !ty.is_some_and(|ty| self.value_holds_loan(ty)) {
            return Ok(incoming);
        }
        let Some(root) = self.checker.type_info.resolved_write_identity(span, name).cloned() else {
            return Err(Unavailable {
                span,
                reason: "pattern value lacks its checked identity".into(),
            });
        };
        let mut held = HeldValue::default();
        if let Root::Binding(source) = &source.root {
            held.from.insert(source.clone());
        }
        self.record_held_store(root, held, true, span, span, incoming)
    }

    /// Borrow an evaluated iterable's held dependencies once, when its loop starts, and return them with the holders
    /// its elements read from. Every poll then stores these facts; a poll borrows nothing new.
    pub(super) fn iterable_holdings(
        &mut self,
        iter: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<(BTreeSet<LoanId>, BTreeSet<CanonicalSymbolId>, Vec<usize>), Unavailable> {
        let held = self.held_value(iter)?;
        let (held, incoming) = self.borrow_held_value(held, iter.span, incoming)?;
        Ok((held.loans, held.from, incoming))
    }

    /// Each loop poll replaces its pattern values with the dependencies of the iterable's elements: the loans the
    /// loop holds for its iteration and the holdings of the values it iterates.
    pub(super) fn store_held_pattern(
        &mut self,
        pattern: &Spanned<crate::ast::Pattern>,
        loans: &BTreeSet<LoanId>,
        from: &BTreeSet<CanonicalSymbolId>,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        match &pattern.node {
            crate::ast::Pattern::Binding(name) | crate::ast::Pattern::MutBinding(name) => {
                if !self
                    .checker
                    .type_info
                    .resolved_write_type(pattern.span, name)
                    .is_some_and(|ty| self.value_holds_loan(ty))
                {
                    return Ok(incoming);
                }
                let root = self
                    .checker
                    .type_info
                    .resolved_write_identity(pattern.span, name)
                    .cloned()
                    .ok_or(Unavailable {
                        span: pattern.span,
                        reason: "loop item lacks its checked identity".into(),
                    })?;
                let held = HeldValue {
                    loans: loans.clone(),
                    from: from.clone(),
                    borrowed: BTreeMap::new(),
                };
                self.record_held_store(root, held, true, pattern.span, pattern.span, incoming)
            }
            crate::ast::Pattern::Tuple(items) => {
                for item in items {
                    incoming = self.store_held_pattern(item, loans, from, incoming)?;
                }
                Ok(incoming)
            }
            crate::ast::Pattern::Group(inner) => self.store_held_pattern(inner, loans, from, incoming),
            _ => Ok(incoming),
        }
    }

    /// Retain the single evaluated initializer at every target of a chained assignment.
    pub(super) fn chained_assignment(
        &mut self,
        chain: &crate::ast::ChainedAssignmentStmt,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        if chain.targets.len() != chain.target_spans.len() {
            return Err(Unavailable {
                span: chain.value.span,
                reason: "assignment names lack target spans".into(),
            });
        }
        let mut incoming = self.expression(&chain.value, incoming, true)?;
        for (name, &span) in chain.targets.iter().zip(&chain.target_spans) {
            let root = self
                .checker
                .type_info
                .resolved_write_identity(span, name)
                .cloned()
                .ok_or(Unavailable {
                    span,
                    reason: "assignment name lacks its checked identity".into(),
                })?;
            incoming = self.write_value_name(root, chain.binding, span, &chain.value, incoming)?;
        }
        Ok(incoming)
    }

    /// A mutable holder can receive stored values passed to the same call. Keep their source dependencies after the
    /// invocation's temporary argument borrows end, without retaining inputs whose values carry no loan. Each input's
    /// structural dependencies are computed once; each destination receives the other inputs' facts, never its own
    /// access loan. Copies of those small fact sets belong to the separate destination stores.
    pub(super) fn retain_mutable_inputs(
        &mut self,
        receiver: Option<&Spanned<Expr>>,
        arguments: &[CallArg],
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let Some(invocation) = self.graph.invocations.get(&span) else {
            return Ok(incoming);
        };
        let mut destinations = BTreeSet::new();
        for argument in &invocation.arguments {
            let Some(loan) = argument.loan.and_then(|id| self.graph.loans.get(id.0)) else {
                continue;
            };
            if loan.writable
                && self
                    .checker
                    .type_info
                    .expr_type(argument.span)
                    .is_some_and(|ty| self.storage_holds_loan(ty))
            {
                destinations.insert(loan.source.clone());
            }
        }
        if let Some(loan) = invocation.receiver.and_then(|id| self.graph.loans.get(id.0))
            && loan.writable
            && receiver
                .and_then(|receiver| self.checker.type_info.expr_type(receiver.span))
                .is_some_and(|ty| self.storage_holds_loan(ty))
        {
            destinations.insert(loan.source.clone());
        }
        if destinations.is_empty() {
            return Ok(incoming);
        }
        let mut places = self.evaluated_input_places(span, receiver);
        let mut inputs = Vec::new();
        for value in receiver
            .into_iter()
            .chain(arguments.iter().map(|argument| match argument {
                CallArg::Positional(value)
                | CallArg::Named(_, value)
                | CallArg::PositionalUnpack(value)
                | CallArg::KeywordUnpack(value) => value,
            }))
        {
            let place = places.remove(&value.span);
            inputs.push((place, self.held_value(value)?));
        }
        for destination in destinations {
            let Root::Binding(root) = &destination.root else {
                continue;
            };
            let mut held = HeldValue::default();
            // Passing the destination itself does not store its access loan back into its own value.
            for (place, source) in &inputs {
                if place.as_ref() == Some(&destination) {
                    continue;
                }
                held.loans.extend(source.loans.iter().copied());
                held.from.extend(source.from.iter().cloned());
                held.borrowed
                    .extend(source.borrowed.iter().map(|(place, loan)| (place.clone(), *loan)));
            }
            if !held.loans.is_empty() || !held.from.is_empty() || !held.borrowed.is_empty() {
                incoming = self.record_held_store(root.clone(), held, false, span, span, incoming)?;
            }
        }
        Ok(incoming)
    }

    /// Use the invocation's evaluated input places, including direct returned loans. Syntax-only place lookup omits
    /// fluent calls and would mistake their receiver access for a foreign value stored back into that same receiver.
    /// Owned values carrying loans keep their own storage place, so their dependencies are still retained.
    fn evaluated_input_places(&self, span: Span, receiver: Option<&Spanned<Expr>>) -> BTreeMap<Span, Place> {
        let Some(invocation) = self.graph.invocations.get(&span) else {
            return BTreeMap::new();
        };
        let mut places = BTreeMap::new();
        for argument in &invocation.arguments {
            let place = argument
                .loan
                .and_then(|id| self.graph.loans.get(id.0))
                .map(|loan| &loan.source)
                .or(argument.source.as_ref());
            if let Some(place) = place {
                places.insert(argument.span, place.clone());
            }
        }
        if let Some(receiver) = receiver {
            let place = invocation
                .receiver
                .and_then(|id| self.graph.loans.get(id.0))
                .map(|loan| &loan.source)
                .or(invocation.receiver_source.as_ref());
            if let Some(place) = place {
                places.insert(receiver.span, place.clone());
            }
        }
        places
    }

    /// Read initializer dependencies before the destination is replaced, then attach them to that exact write.
    /// Existing returned-view aliases keep their own access path and do not replace the alias binding's storage.
    pub(super) fn write_value_name(
        &mut self,
        root: CanonicalSymbolId,
        binding: crate::ast::BindingKind,
        span: Span,
        value: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        if self.graph.local_loans.contains_key(&root) {
            return self.write_name(root, binding, span, incoming);
        }
        let held = self.held_value(value)?;
        let needed = !held.loans.is_empty()
            || !held.from.is_empty()
            || !held.borrowed.is_empty()
            || self
                .checker
                .type_info
                .expr_type(value.span)
                .is_some_and(|ty| self.value_holds_loan(ty));
        if !needed {
            return self.write_name(root, binding, span, incoming);
        }
        let (held, incoming) = self.borrow_held_value(held, value.span, incoming)?;
        let incoming = self.write_name(root.clone(), binding, span, incoming)?;
        self.record_held_store(root, held, true, value.span, span, incoming)
    }

    /// Create a carried value's supplemental source loans at its evaluation boundary, before any destination write.
    fn borrow_held_value(
        &mut self,
        mut held: HeldValue,
        value_span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<(HeldValue, Vec<usize>), Unavailable> {
        for (place, (through, exclusive, writable)) in std::mem::take(&mut held.borrowed) {
            if matches!(place.root, Root::Temporary { .. }) {
                return Err(Unavailable {
                    span: value_span,
                    reason: "a stored value cannot retain statement temporary storage".into(),
                });
            }
            let loan = self.call_loan(Path { place, through }, exclusive, writable, value_span);
            incoming = self.event(incoming, Event::Borrow(loan), value_span);
            held.loans.insert(loan);
        }
        Ok((held, incoming))
    }

    /// Bind one evaluated value without another expression evaluation or a loan per later use. A whole replacement
    /// owns the store event itself, so its dependencies come from the value before the destination is replaced.
    fn record_held_store(
        &mut self,
        root: CanonicalSymbolId,
        held: HeldValue,
        replaces: bool,
        value_span: Span,
        store_span: Span,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let (held, incoming) = self.borrow_held_value(held, value_span, incoming)?;
        // The source is read from the pre-replacement value, including a holder assigned back to itself.
        let replaces_here = replaces
            && incoming.len() == 1
            && incoming.first().is_some_and(|node| {
                matches!(&self.graph.nodes[*node].event,
                Event::Access { place, access: super::Access::Replace, .. }
                    if place.projection.is_empty()
                        && matches!(&place.root, Root::Binding(binding) if binding == &root))
            });
        let incoming = if replaces_here {
            incoming
        } else {
            self.event(incoming, Event::Nothing, store_span)
        };
        self.graph.held.insert(
            incoming[0],
            HeldStore {
                local: root,
                loans: held.loans,
                from: held.from,
                replaces,
            },
        );
        Ok(incoming)
    }

    /// Whether the storage a writable input lends can keep another input's loan. An explicit borrow is a loan in its
    /// own right, but a callee writes into its referent, so the referent's type decides: a `BorrowedMut[Cache]`
    /// whose `Cache` holds no loan receives none.
    fn storage_holds_loan(&self, ty: &ResolvedType) -> bool {
        match ty {
            ResolvedType::Ref(referent) | ResolvedType::RefMut(referent) => self.value_holds_loan(referent),
            _ => self.value_holds_loan(ty),
        }
    }

    /// Follow the checked type, including a callable nested in a carrier. Owned scalar values never acquire a loan.
    pub(super) fn value_holds_loan(&self, ty: &ResolvedType) -> bool {
        (self.static_effects.is_some()
            && (ty.iterator_item_type().is_some()
                || matches!(ty, ResolvedType::Generic(name, _)
                    if incan_lang::lang::types::collections::from_str(name)
                        == Some(incan_lang::lang::types::collections::CollectionTypeId::Generator))))
            || self.checker.type_holds_borrow(ty)
            || self.checker.type_holds_native_loan(ty)
            || self.checker.type_holds_source_storage_loan(ty)
            || match ty {
                ResolvedType::Function(..) => true,
                ResolvedType::Generic(_, members) | ResolvedType::Tuple(members) => {
                    members.iter().any(|ty| self.value_holds_loan(ty))
                }
                _ => false,
            }
    }

    /// Read the sources of a checked value structurally after ordinary evaluation has selected its invocations.
    /// Calls with an explicit result relation keep only that source; aggregate constructors combine their values.
    fn held_value(&mut self, value: &Spanned<Expr>) -> Result<HeldValue, Unavailable> {
        if !self
            .checker
            .type_info
            .expr_type(value.span)
            .is_some_and(|ty| self.value_holds_loan(ty))
        {
            return Ok(HeldValue::default());
        }
        self.held_sources(value)
    }

    /// The sources of a value already known to hold a loan, or of an awaited call whose checked type is its future.
    fn held_sources(&mut self, value: &Spanned<Expr>) -> Result<HeldValue, Unavailable> {
        if let Expr::Paren(inner) = &value.node {
            return self.held_value(inner);
        }
        if matches!(
            value.node,
            Expr::Ident(_) | Expr::SelfExpr | Expr::Field(..) | Expr::Index(..)
        ) && let Some(path) = self.optional_place(value)?
        {
            let mut held = HeldValue::default();
            if let Root::Binding(root) = path.place.root {
                held.from.insert(root);
            }
            held.loans.extend(path.through);
            return Ok(held);
        }
        if let Some(relation) = self.owned_relation(value)?.or(self.call_relation(value)?) {
            let place = self.evaluated_view_call_place(value, &relation)?;
            let mut held = HeldValue::default();
            let base = self.evaluated_source_loan(value.span, &relation.slot);
            held.borrowed.insert(
                place,
                (
                    base.and_then(|loan| loan.parent),
                    relation.exclusive,
                    relation.exclusive,
                ),
            );
            return Ok(held);
        }
        if let Some(relation) = self.native_result_relation(value)? {
            let mut held = HeldValue::default();
            for slot in &relation.sources {
                if let Some(base) = self.evaluated_source_loan(value.span, slot) {
                    held.borrowed.insert(
                        base.source.clone(),
                        (base.parent, base.kind == LoanKind::Exclusive, base.writable),
                    );
                }
            }
            return Ok(held);
        }
        if let Some(slot) = self.generic_result_slot(value) {
            let mut held = HeldValue::default();
            if let Some(invocation) = self.graph.invocations.get(&value.span) {
                let (source, loans) = match slot {
                    SourceSlot::Receiver => (
                        invocation.receiver_source.as_ref().or_else(|| {
                            invocation
                                .receiver
                                .and_then(|id| self.graph.loans.get(id.0))
                                .map(|loan| &loan.source)
                        }),
                        invocation.receiver_dependencies.as_slice(),
                    ),
                    SourceSlot::Parameter(slot) => invocation
                        .arguments
                        .iter()
                        .find(|argument| argument.slot == slot)
                        .map_or((None, &[][..]), |argument| {
                            (argument.source.as_ref(), argument.dependencies.as_slice())
                        }),
                };
                if let Some(Place {
                    root: Root::Binding(root),
                    ..
                }) = source
                {
                    held.from.insert(root.clone());
                }
                held.loans.extend(loans);
            }
            return Ok(held);
        }
        self.held_components(value)
    }

    /// Combine the stored components of one aggregate after its own call relation has been considered.
    fn held_components(&mut self, value: &Spanned<Expr>) -> Result<HeldValue, Unavailable> {
        let mut held = HeldValue::default();
        match &value.node {
            Expr::Tuple(values) | Expr::Set(values) => {
                for value in values {
                    held.extend(self.held_value(value)?);
                }
            }
            Expr::List(values) => {
                for entry in values {
                    let (ListEntry::Element(value) | ListEntry::Spread(value)) = entry;
                    held.extend(self.held_value(value)?);
                }
            }
            Expr::Dict(values) => {
                for entry in values {
                    match entry {
                        DictEntry::Pair(key, value) => {
                            held.extend(self.held_value(key)?);
                            held.extend(self.held_value(value)?);
                        }
                        DictEntry::Spread(value) => held.extend(self.held_value(value)?),
                    }
                }
            }
            Expr::ListComp(comp) => held.extend(self.held_value(&comp.expr)?),
            // A lazy generator stores its iterables and yields values built from them, as a comprehension does.
            Expr::Generator(generator) => {
                for clause in &generator.clauses {
                    if let crate::ast::ComprehensionClause::For { iter, .. } = clause {
                        held.extend(self.held_value(iter)?);
                    }
                }
                held.extend(self.held_value(&generator.expr)?);
            }
            Expr::DictComp(comp) => {
                held.extend(self.held_value(&comp.key)?);
                held.extend(self.held_value(&comp.value)?);
            }
            Expr::Call(_, _, arguments) | Expr::MethodCall(_, _, _, arguments) => {
                let fields = self
                    .selected_constructor_fields(value.span)
                    .and_then(|_| self.constructor_argument_types(value.span));
                let constructor = self
                    .checker
                    .type_info
                    .resolved_identity(value.span)
                    .is_some_and(|identity| identity.kind == super::SemanticSourceTargetKind::Variant)
                    || fields.is_some();
                let receiver_is_value = self
                    .checker
                    .type_info
                    .resolved_builtin_method_call(value.span)
                    .is_some()
                    || self
                        .checker
                        .type_info
                        .protocols
                        .explicit_input_calls
                        .get(&value.span)
                        .is_some_and(|call| call.receiver.is_some());
                if !constructor
                    && receiver_is_value
                    && let Expr::MethodCall(receiver, ..) = &value.node
                {
                    held.extend(self.held_value(receiver)?);
                }
                for (index, argument) in arguments.iter().enumerate() {
                    let argument = match argument {
                        CallArg::Positional(value)
                        | CallArg::Named(_, value)
                        | CallArg::PositionalUnpack(value)
                        | CallArg::KeywordUnpack(value) => value,
                    };
                    let field = fields.as_ref().and_then(|fields| fields.get(index));
                    held.extend(self.held_constructor_argument(argument, field)?);
                }
            }
            Expr::Constructor(_, arguments) => {
                for argument in arguments {
                    let (CallArg::Positional(argument)
                    | CallArg::Named(_, argument)
                    | CallArg::PositionalUnpack(argument)
                    | CallArg::KeywordUnpack(argument)) = argument;
                    held.extend(self.held_value(argument)?);
                }
            }
            Expr::Try(inner) | Expr::Slice(inner, _) | Expr::Unary(_, inner) | Expr::Yield(Some(inner)) => {
                held.extend(self.held_value(inner)?)
            }
            Expr::Field(base, _) | Expr::Index(base, _) => held.extend(self.held_value(base)?),
            Expr::Binary(left, _, right) => {
                held.extend(self.held_value(left)?);
                held.extend(self.held_value(right)?);
            }
            Expr::Closure(..) => {
                if let Some(captures) = self.graph.closures.get(&value.span) {
                    held.loans.extend(captures.loans.iter().map(|(_, loan)| *loan));
                }
            }
            Expr::Surface(surface) if let Some(awaited) = super::super::builtins::awaited(surface) => {
                held.extend(self.held_sources(awaited)?)
            }
            Expr::Match(_, arms) => {
                for arm in arms {
                    let crate::ast::MatchBody::Expr(result) = &arm.node.body else {
                        return Err(unknown_held_value(value.span));
                    };
                    held.extend(self.held_value(result)?);
                }
            }
            // A declared function, static or constant outlives every local; its value holds no local loan.
            Expr::Ident(_) if self.held_declaration(value) => {}
            Expr::Literal(_) | Expr::FString(_) | Expr::Range { .. } => {}
            // A partial that borrows nothing holds only values of its own; its loans are its local's dependencies.
            Expr::Partial(partial) if !self.partial_lends(partial) => {}
            // A kind whose stored sources are not followed would otherwise be stored as holding nothing.
            _ => return Err(unknown_held_value(value.span)),
        }
        Ok(held)
    }

    /// Whether a name without a place resolves to a declaration rather than to a value of this body.
    fn held_declaration(&self, value: &Spanned<Expr>) -> bool {
        self.checker
            .type_info
            .resolved_identity(value.span)
            .is_some_and(|identity| {
                !matches!(
                    identity.kind,
                    super::SemanticSourceTargetKind::Local
                        | super::SemanticSourceTargetKind::Parameter
                        | super::SemanticSourceTargetKind::Receiver
                )
            })
    }

    /// A borrowed constructor field lends its source even when the argument itself has an owned type. Other fields
    /// carry only the dependencies already in their values; an aggregate does not borrow every owned argument.
    fn held_constructor_argument(
        &mut self,
        value: &Spanned<Expr>,
        field: Option<&ResolvedType>,
    ) -> Result<HeldValue, Unavailable> {
        let Some((exclusive, _)) = field.and_then(|field| self.borrowed_field_type(field)) else {
            return self.held_value(value);
        };
        let Some(path) = self.optional_place(value)? else {
            return self.held_value(value);
        };
        let mut held = HeldValue::default();
        held.borrowed.insert(path.place, (path.through, exclusive, exclusive));
        Ok(held)
    }

    /// Read an already evaluated source slot. Its parent survives the invocation; the invocation's own loan ends.
    fn evaluated_source_loan(&self, span: Span, slot: &SourceSlot) -> Option<&super::super::flow::Loan> {
        let invocation = self.graph.invocations.get(&span)?;
        let loan = match slot {
            SourceSlot::Receiver => invocation.receiver,
            SourceSlot::Parameter(slot) => {
                invocation
                    .arguments
                    .iter()
                    .find(|argument| argument.slot == *slot)?
                    .loan
            }
        }?;
        self.graph.loans.get(loan.0)
    }
}

/// Refuse a loan-holding stored value whose sources the held-store tracking does not follow.
fn unknown_held_value(span: Span) -> Unavailable {
    Unavailable {
        span,
        reason: "a stored value holding a borrow needs checked dependency facts for its expression".into(),
    }
}

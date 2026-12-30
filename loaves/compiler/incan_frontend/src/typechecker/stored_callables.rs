//! Admission to callable storage with a shared invocation contract.

use std::borrow::Cow;

use incan_lang::{interop::capabilities::CallableReceiver, lang::callables};

use crate::ast::{DictEntry, Expr, ListEntry, Pattern, Receiver, Span, Spanned};
use crate::diagnostics::CompileError;
use crate::symbols::ResolvedType;
use incan_lang::lang::{builtins::BuiltinMethodId, surface::dict_methods::DictMethodId};
use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};

use super::TypeChecker;
use super::nominal_type_param_bounds::builtin_bound;
use super::stored_callable_contracts::{ReturnInvocation, SlotCall, SlotReturn, SlotSupply};

/// The declaring site supplying a callable signature during ordinary expression checking.
enum StoredBoundary<'a> {
    Ordinary,
    InvocationLoan,
    Field(&'a CanonicalSymbolId, &'a str),
    Returned,
    Collection,
}

/// The exact collection literal whose elements are supplied before its checked identity is available.
pub(super) struct StoredCollection {
    span: Span,
    entries: Vec<Span>,
    pub(super) supplies: Vec<CollectionSupply>,
}

/// One element source checked for a collection's stored-callable boundary.
pub(super) struct CollectionSupply {
    label: String,
    signature: String,
    carrier: String,
    span: Span,
}

/// Checked reach from a plain loop binding to the collection's existing element storage.
pub(super) struct IterationSlot {
    identity: CanonicalSymbolId,
    mutable: bool,
    published_exclusive: bool,
}

impl TypeChecker {
    /// Apply stored-callable admission only to a collection element whose checked annotation selects the view.
    pub(super) fn check_stored_collection_callable(
        &mut self,
        expression: &Spanned<Expr>,
        actual: &ResolvedType,
        expected: &ResolvedType,
        slot: &str,
    ) -> bool {
        if expected.stored_callable_signature().is_none() {
            return false;
        }
        if self
            .stored_collection
            .as_ref()
            .is_some_and(|collection| collection.entries.contains(&expression.span))
        {
            return self.check_stored_callable_input(expression, actual, expected, slot, StoredBoundary::Collection);
        }
        self.check_stored_callable(expression, actual, expected, slot)
    }

    /// Check a list or dict literal, deferring its state-changing suppliers until the destination identity is known.
    pub(super) fn check_stored_collection_value<R>(
        &mut self,
        expression: &Spanned<Expr>,
        expected: Option<&ResolvedType>,
        check: impl FnOnce(&mut Self) -> R,
    ) -> (R, Option<StoredCollection>) {
        if !expected
            .and_then(|ty| Self::index_assignment_slot_types(self.index_assignment_value_type(ty)))
            .is_some_and(|(_, element)| element.stored_callable_signature().is_some())
        {
            return (check(self), None);
        }
        let entries = match &expression.node {
            Expr::List(entries) => entries
                .iter()
                .filter_map(|entry| match entry {
                    ListEntry::Element(value) => Some(value.span),
                    _ => None,
                })
                .collect(),
            Expr::Dict(entries) => entries
                .iter()
                .filter_map(|entry| match entry {
                    DictEntry::Pair(_, value) => Some(value.span),
                    _ => None,
                })
                .collect(),
            _ => return (check(self), None),
        };
        let previous = self.stored_collection.replace(StoredCollection {
            span: expression.span,
            entries,
            supplies: Vec::new(),
        });
        let checked = check(self);
        let collected = std::mem::replace(&mut self.stored_collection, previous);
        (checked, collected)
    }

    /// Attach the literal's checked suppliers to the destination that owns the element slot.
    pub(super) fn attach_stored_collection(
        &mut self,
        collected: Option<StoredCollection>,
        identity: Option<&CanonicalSymbolId>,
        owner: &str,
    ) {
        let Some(collection) = collected else { return };
        let Some(identity) = identity else {
            for supply in collection.supplies {
                self.errors.push(CompileError::type_error(
                    format!(
                        "This collection requires a read-only callable, but '{}' changes state when called",
                        supply.carrier
                    ),
                    supply.span,
                ));
            }
            return;
        };
        self.candidate_map_write(
            |checker| &mut checker.type_info.calls.stored_callable_places,
            &collection.span,
        );
        self.type_info
            .calls
            .stored_callable_places
            .insert(collection.span, identity.clone());
        for supply in collection.supplies {
            self.admit_stored_supply(SlotSupply {
                slot: identity.clone(),
                label: supply.label,
                owner: format!("model {owner}"),
                slot_name: format!("{owner}.{} element", identity.declaration_name),
                signature: supply.signature,
                carrier: supply.carrier,
                span: supply.span,
            });
        }
    }

    /// A checked closure supplier is decided against its own compilation or against the published witness.
    fn admit_stored_supply(&mut self, supply: SlotSupply) {
        if self.compilation_owns_slot(&supply.slot) {
            self.type_info.calls.stored_callable_evidence.supplies.push(supply);
        } else if let Some(error) = supply.refusal(&std::collections::BTreeMap::new()) {
            let refusal = self.published_slot_witness(&supply.slot, error, "fixes the read-only guarantee");
            self.errors.push(refusal);
        }
    }

    /// Check an indexed write against the exact collection's element guarantee.
    pub(super) fn check_stored_collection_write(
        &mut self,
        collection: &Spanned<Expr>,
        value: &Spanned<Expr>,
        actual: &ResolvedType,
        expected: &ResolvedType,
        label: &str,
    ) -> bool {
        if expected.stored_callable_signature().is_none() {
            return false;
        }
        let identity = self.stored_place_identity(collection).cloned();
        let owner = self
            .type_info
            .expr_type(collection.span)
            .map(|ty| self.diagnostic_type(ty).to_string());
        let boundary = match (&identity, &owner) {
            (Some(identity), Some(owner)) => StoredBoundary::Field(identity, owner),
            _ => StoredBoundary::Ordinary,
        };
        self.check_stored_callable_input(value, actual, expected, label, boundary)
    }

    /// Follow an exact checked place through parentheses and indices to the declaration owning its storage.
    fn stored_place_identity(&self, place: &Spanned<Expr>) -> Option<&CanonicalSymbolId> {
        match &place.node {
            Expr::Paren(inner) | Expr::Index(inner, _) => self.stored_place_identity(inner),
            _ => self.type_info.resolved_identity(place.span),
        }
    }

    /// Retain the identity and source access of a loop item borrowing an existing collection slot.
    pub(super) fn retain_stored_iteration_slot(
        &mut self,
        pattern: &Spanned<Pattern>,
        iterable: &Spanned<Expr>,
        element: &ResolvedType,
    ) {
        if element.stored_callable_signature().is_none()
            || !matches!(pattern.node, Pattern::Binding(_) | Pattern::MutBinding(_))
        {
            return;
        }
        let source = if let Expr::MethodCall(source, _, _, _) = &iterable.node
            && self.type_info.resolved_builtin_method_call(iterable.span)
                == Some(BuiltinMethodId::Dict(DictMethodId::Values))
        {
            source
        } else {
            iterable
        };
        let Some(identity) = self.stored_place_identity(source).cloned() else {
            return;
        };
        let mutable = self.stored_callable_mutable_place(source);
        self.type_info
            .calls
            .stored_callable_places
            .insert(pattern.span, identity.clone());
        self.stored_iteration_slots.insert(
            pattern.span,
            IterationSlot {
                identity,
                mutable,
                published_exclusive: element.stored_callable_requires_mut(),
            },
        );
    }

    /// Preserve indexed-call and iteration binding sites for settlement and for lowering the original element place.
    pub(super) fn record_stored_element_call(&mut self, callee: &Spanned<Expr>, call: Span) -> bool {
        match &callee.node {
            Expr::Paren(inner) => self.record_stored_element_call(inner, call),
            Expr::Index(collection, _) => {
                let Some(identity) = self.stored_place_identity(collection).cloned() else {
                    return false;
                };
                let Some(ty) = self.type_info.expr_type(callee.span) else {
                    return false;
                };
                if ty.stored_callable_signature().is_none() {
                    return false;
                }
                let published_exclusive = ty.stored_callable_requires_mut();
                let mutable = self.stored_callable_mutable_place(collection);
                self.type_info
                    .calls
                    .stored_callable_places
                    .insert(callee.span, identity.clone());
                self.observe_stored_call(&identity, mutable, published_exclusive, collection, call);
                true
            }
            Expr::Ident(name) => {
                let Some(binding) = self.lookup_symbol(name).map(|symbol| symbol.span) else {
                    return false;
                };
                let Some(slot) = self.stored_iteration_slots.get(&binding) else {
                    return false;
                };
                let (identity, mutable, published_exclusive) =
                    (slot.identity.clone(), slot.mutable, slot.published_exclusive);
                self.type_info
                    .calls
                    .stored_callable_places
                    .insert(callee.span, identity.clone());
                self.observe_stored_call(&identity, mutable, published_exclusive, callee, call);
                true
            }
            _ => false,
        }
    }

    /// Check the signature and receiver independently: a matching signature does not grant shared invocation.
    /// Returns true when this boundary has handled the argument, including a receiver refusal.
    pub(super) fn check_stored_callable(
        &mut self,
        expression: &Spanned<Expr>,
        actual: &ResolvedType,
        expected: &ResolvedType,
        slot: impl std::fmt::Display,
    ) -> bool {
        self.check_stored_callable_input(expression, actual, expected, slot, StoredBoundary::Ordinary)
    }

    /// Check a parameter that the selected declaration only calls. The temporary loan keeps the concrete closure's
    /// capture access for the duration of the invocation.
    pub(super) fn check_stored_callable_loan(
        &mut self,
        expression: &Spanned<Expr>,
        actual: &ResolvedType,
        expected: &ResolvedType,
        slot: &str,
    ) -> bool {
        self.check_stored_callable_input(expression, actual, expected, slot, StoredBoundary::InvocationLoan)
    }

    /// Keep a local closure concrete when its annotation gives the frame the same slot layout. Erased storage
    /// still handles values whose destinations require argument projection.
    pub(super) fn concrete_local_callable_signature<'a>(
        &self,
        expression: &Spanned<Expr>,
        actual: &ResolvedType,
        expected: &'a ResolvedType,
    ) -> Option<&'a ResolvedType> {
        self.native_closure_origin(expression)?;
        let signature = expected.stored_callable_signature()?;
        let (ResolvedType::Function(supplied, result), ResolvedType::Function(required, output)) = (actual, signature)
        else {
            return None;
        };
        let projection = crate::symbols::callable_slot_projection(supplied, required)?;
        if crate::symbols::projection_changes_layout(supplied, required, &projection)
            || !self.callable_signature_covers(supplied, result, required, output)
        {
            return None;
        }
        Some(signature)
    }

    /// Compare caller-facing signatures before selecting the value boundary. Compiler-owned consumers can ask for
    /// a plain signature while receiving a view that retains its concrete environment.
    ///
    /// Expression-specific closure effects are checked separately at the flow site.
    pub(super) fn callable_value_type_compatible(
        &self,
        actual: &ResolvedType,
        expected: &ResolvedType,
    ) -> Option<bool> {
        let required = expected.stored_callable_signature().or_else(|| {
            actual
                .stored_callable_signature()
                .and_then(|_| matches!(expected, ResolvedType::Function(..)).then_some(expected))
        })?;
        let ResolvedType::Function(required, required_result) = required else {
            return Some(false);
        };
        let supplied = actual
            .stored_callable_signature()
            .map(Cow::Borrowed)
            .or_else(|| matches!(actual, ResolvedType::Function(..)).then_some(Cow::Borrowed(actual)))
            .or_else(|| {
                self.adopted_callable_signature(actual)
                    .map(|(signature, _)| Cow::Owned(signature))
            });
        Some(
            matches!(supplied.as_deref(), Some(ResolvedType::Function(params, result))
            if self.callable_signature_covers(params, result, required, required_result)),
        )
    }

    /// Check a declared callable field and keep its mutable supplier until the unit's calls settle.
    pub(super) fn check_stored_callable_field(
        &mut self,
        expression: &Spanned<Expr>,
        actual: &ResolvedType,
        expected: &ResolvedType,
        field: &CanonicalSymbolId,
        owner: &str,
    ) -> bool {
        if expected.stored_callable_signature().is_none()
            && !self.type_info.declarations.callable_view_fields.contains(field)
        {
            return false;
        }
        self.check_stored_callable_input(
            expression,
            actual,
            expected,
            format_args!("field '{}'", field.declaration_name),
            StoredBoundary::Field(field, owner),
        )
    }

    /// Check a returned callable and retain what it can produce before finalizing the function's guarantee.
    pub(super) fn check_stored_callable_return(
        &mut self,
        expression: &Spanned<Expr>,
        actual: &ResolvedType,
        expected: &ResolvedType,
    ) -> bool {
        self.check_stored_callable_input(expression, actual, expected, "return", StoredBoundary::Returned)
    }

    /// Apply the same signature test at every storage boundary. Flow checks the source of a returned closure's
    /// tracked alias. Fields and elements admit state changes according to the declaring unit's checked calls.
    fn check_stored_callable_input(
        &mut self,
        expression: &Spanned<Expr>,
        actual: &ResolvedType,
        expected: &ResolvedType,
        slot: impl std::fmt::Display,
        boundary: StoredBoundary<'_>,
    ) -> bool {
        let expected_signature = expected.stored_callable_signature().unwrap_or(expected);
        let ResolvedType::Function(inputs, output) = expected_signature else {
            return false;
        };
        if let Some((_, method)) = self.reflected_call_method(actual)
            && let Some(error) = method
                .identity
                .as_ref()
                .and_then(|identity| self.erased_reader_source_error(identity, &method.return_type, expression.span))
        {
            self.errors.push(error);
            return true;
        }
        let Some((signature, receiver)) = self.stored_callable_carrier(expression, actual) else {
            return false;
        };
        let ResolvedType::Function(parameters, result) = signature.as_ref() else {
            return false;
        };
        if !self.callable_signature_covers(parameters, result, inputs, output) {
            return false;
        }
        if let Some(projection) = crate::symbols::callable_slot_projection(parameters, inputs)
            && crate::symbols::projection_changes_layout(parameters, inputs, &projection)
        {
            self.type_info
                .expressions
                .value_destination_types
                .insert(expression.span, expected.clone());
            if matches!(signature, Cow::Owned(_)) {
                let base = if receiver == CallableReceiver::Mutable {
                    incan_semantics_core::MUTABLE_CALLABLE_STORAGE
                } else {
                    incan_semantics_core::OWNED_CALLABLE_STORAGE
                };
                self.type_info.expressions.nominal_callable_projections.insert(
                    expression.span,
                    ResolvedType::Generic(base.to_owned(), vec![signature.into_owned()]),
                );
            }
        }
        if matches!(boundary, StoredBoundary::Returned)
            && let Some(capture) = self.untracked_returned_capture(expression)
        {
            self.errors.push(
                CompileError::type_error(
                    format!("Cannot return a callable that borrows '{}'", capture.name),
                    expression.span,
                )
                .with_hint(format!(
                    "Take an Owned input, or bind an independent `{}.clone()` when cloning is supported, \
                     before constructing the Callable and capture that new binding",
                    capture.name,
                )),
            );
            self.note_checked_callable_storage(expression.span);
            return true;
        }
        if matches!(boundary, StoredBoundary::InvocationLoan)
            && receiver != CallableReceiver::Consuming
            && (receiver == CallableReceiver::Shared || self.native_closure_origin(expression).is_some())
        {
            self.note_checked_callable_storage(expression.span);
            return true;
        }
        self.refuse_unshareable_stored_callable(expression, actual, receiver);
        if matches!(boundary, StoredBoundary::Returned) && receiver != CallableReceiver::Consuming {
            self.record_stored_callable_return(expression, actual, receiver, inputs);
        } else if receiver == CallableReceiver::Mutable
            && !expected.stored_callable_requires_mut()
            && matches!(boundary, StoredBoundary::Collection)
        {
            let signature = self.diagnostic_type(expected_signature).to_string();
            let carrier = self.diagnostic_type(actual).to_string();
            if let Some(collection) = &mut self.stored_collection {
                collection.supplies.push(CollectionSupply {
                    label: slot.to_string(),
                    signature,
                    carrier,
                    span: expression.span,
                });
            }
        } else if receiver == CallableReceiver::Mutable
            && !expected.stored_callable_requires_mut()
            && let StoredBoundary::Field(field, owner) = boundary
        {
            let supply = SlotSupply {
                slot: field.clone(),
                label: slot.to_string(),
                owner: format!("model {owner}"),
                slot_name: format!("{owner}.{}", field.declaration_name),
                signature: self.diagnostic_type(expected_signature).to_string(),
                carrier: self.diagnostic_type(actual).to_string(),
                span: expression.span,
            };
            self.admit_stored_supply(supply);
        } else if receiver == CallableReceiver::Consuming
            || (receiver == CallableReceiver::Mutable && !expected.stored_callable_requires_mut())
        {
            let access = match receiver {
                CallableReceiver::Mutable => "mutable",
                CallableReceiver::Consuming => "consuming",
                CallableReceiver::Shared => "shared",
            };
            self.errors.push(
                CompileError::type_error(
                    format!("Callable {slot} requires a read-only receiver, but this carrier has a {access} receiver"),
                    expression.span,
                )
                .with_hint(format!(
                    "Use a generic owner such as 'model Holder[F with Callable[{}]]' to retain the carrier's receiver",
                    self.diagnostic_type(expected_signature),
                )),
            );
        }
        self.note_checked_callable_storage(expression.span);
        true
    }

    /// Refuse a retained borrow whose return is outside the graph's direct closure capture path.
    /// For an inline closure capturing a checked exclusive alias, the graph can name the loan's actual source.
    fn untracked_returned_capture<'a>(
        &'a self,
        expression: &Spanned<Expr>,
    ) -> Option<&'a super::capturing_callables::Capture> {
        let mut literal = expression;
        while let Expr::Paren(inner) = &literal.node {
            literal = inner;
        }
        let origin = self.native_closure_origin(expression)?;
        self.closure_captures(origin)?.iter().find(|capture| {
            let checked_local_loan = origin == literal.span
                && matches!(capture.ty, ResolvedType::RefMut(_))
                && capture
                    .identity
                    .as_ref()
                    .is_some_and(|identity| self.type_info.protocols.explicit_local_modes.contains_key(identity));
            !checked_local_loan && (self.type_holds_borrow(&capture.ty) || self.type_holds_native_loan(&capture.ty))
        })
    }

    /// Keep owned callable return values and checked edges forwarding another callable result.
    fn record_stored_callable_return(
        &mut self,
        expression: &Spanned<Expr>,
        actual: &ResolvedType,
        receiver: CallableReceiver,
        inputs: &[crate::symbols::CallableParam],
    ) {
        let Some(owner) = self.current_body_identity().cloned() else {
            return;
        };
        let mutable = receiver == CallableReceiver::Mutable;
        let carries_slots = inputs.iter().any(|slot| slot.has_default || !slot.kind.is_fixed());
        let producer = if mutable || carries_slots || actual.stored_callable_signature().is_some() {
            None
        } else {
            let producer = self.stored_result_producer(expression).cloned();
            if producer.is_none() && matches!(actual, ResolvedType::Function(..)) {
                return;
            }
            producer
        };
        // A result another compilation produces settles there: no return of this compilation can settle it, so the
        // forwarding edge is not kept, and the namespace stores no declaration of another package.
        if producer
            .as_ref()
            .is_some_and(|producer| !self.compilation_owns_slot(producer))
        {
            return;
        }
        let carrier = self.diagnostic_type(actual).to_string();
        self.type_info.calls.stored_callable_evidence.returns.push(SlotReturn {
            owner,
            span: expression.span,
            producer,
            carrier,
            mutable,
        });
    }

    /// Follow an already checked invocation to the declaration supplying its result.
    fn stored_result_producer(&self, expression: &Spanned<Expr>) -> Option<&CanonicalSymbolId> {
        let span = match &expression.node {
            Expr::Paren(inner) => return self.stored_result_producer(inner),
            Expr::Call(callee, ..) => callee.span,
            Expr::MethodCall(..) => expression.span,
            _ => return None,
        };
        self.type_info.resolved_identity(span).filter(|identity| {
            matches!(
                identity.kind,
                incan_semantics_core::SemanticSourceTargetKind::Function
                    | incan_semantics_core::SemanticSourceTargetKind::Method
            )
        })
    }

    /// Track result expressions by their selected declaration so lowering observes the same return guarantee.
    pub(super) fn note_stored_result_expression(&mut self, expression: &Spanned<Expr>, ty: &ResolvedType) {
        if !matches!(ty, ResolvedType::Function(..)) {
            return;
        }
        if let Some(producer) = self.stored_result_producer(expression).cloned() {
            self.type_info
                .calls
                .stored_callable_producers
                .insert(expression.span, producer);
        }
    }

    /// Retain the checked producer of a callable local so an invocation can validate its result contract.
    pub(in crate::typechecker) fn note_stored_result_binding(&mut self, name: &str, expression: &Spanned<Expr>) {
        if !matches!(
            self.type_info.expr_type(expression.span),
            Some(ty) if matches!(ty, ResolvedType::Function(..)) || ty.stored_callable_requires_mut()
        ) {
            return;
        }
        let Some(producer) = self.stored_result_producer(expression).cloned() else {
            return;
        };
        let Some(binding) = self.lookup_symbol(name).map(|symbol| symbol.span) else {
            return;
        };
        self.type_info
            .calls
            .stored_callable_result_bindings
            .entry(binding)
            .or_default()
            .push(producer);
    }

    /// Keep a read-only invocation for validation once the result's declaring compilation has settled.
    pub(super) fn record_stored_result_call(&mut self, binding: &str, span: Span) {
        let Some(symbol) = self.lookup_symbol(binding) else {
            return;
        };
        if matches!(&symbol.kind, crate::symbols::SymbolKind::Variable(info) if info.is_mutable) {
            return;
        }
        // Only a producer this compilation declares settles here; another package's is not kept.
        let invocations = self
            .type_info
            .calls
            .stored_callable_result_bindings
            .get(&symbol.span)
            .into_iter()
            .flatten()
            .filter(|producer| self.compilation_owns_slot(producer))
            .map(|producer| ReturnInvocation {
                producer: producer.clone(),
                span,
                read_only_binding: binding.to_owned(),
            })
            .collect::<Vec<_>>();
        self.type_info
            .calls
            .stored_callable_evidence
            .return_invocations
            .extend(invocations);
    }

    /// Record a checked field invocation using the binding that owns the receiver, before native borrow selection.
    pub(super) fn record_stored_field_call(
        &mut self,
        receiver: &Spanned<Expr>,
        field_span: Span,
        call: Span,
        checked_storage: Option<(bool, bool)>,
    ) {
        let Some(slot) = self.type_info.resolved_identity(field_span) else {
            return;
        };
        let (stored, exclusive) = checked_storage.unwrap_or_else(|| {
            self.type_info.expr_type(field_span).map_or((false, false), |ty| {
                (
                    ty.stored_callable_signature().is_some(),
                    ty.stored_callable_requires_mut(),
                )
            })
        });
        if !stored && !self.type_info.declarations.callable_view_fields.contains(slot) {
            return;
        }
        let slot = slot.clone();
        self.observe_stored_call(
            &slot,
            self.stored_callable_mutable_place(receiver),
            exclusive,
            receiver,
            call,
        );
    }

    /// Include a call in the declaring compilation's inference, or enforce a producer's settled guarantee.
    fn observe_stored_call(
        &mut self,
        slot: &CanonicalSymbolId,
        mutable: bool,
        published_exclusive: bool,
        receiver: &Spanned<Expr>,
        call: Span,
    ) {
        if !self.compilation_owns_slot(slot) {
            if published_exclusive && !mutable {
                let refusal = self.mutable_stored_invocation_error(receiver, call);
                let refusal = self.published_slot_witness(slot, refusal, "fixes the mutable guarantee");
                self.errors.push(refusal);
            }
            return;
        }
        let Some(caller) = self.current_body_identity() else {
            return;
        };
        self.type_info.calls.stored_callable_evidence.calls.push(SlotCall {
            slot: slot.clone(),
            caller: caller.clone(),
            span: call,
            mutable_reach: mutable,
            root: Self::written_place_root(receiver)
                .map(str::to_owned)
                .or_else(|| Self::self_rooted_place(receiver).map(|_| "self".to_owned())),
        });
    }

    /// Refuse an invocation of an admitted mutable view that cannot reach the stored value mutably.
    pub(super) fn check_mutable_stored_invocation(&mut self, receiver: &Spanned<Expr>, call: Span) {
        let loop_item = Self::written_place_root(receiver)
            .and_then(|binding| self.lookup_symbol(binding))
            .is_some_and(|binding| self.stored_iteration_slots.contains_key(&binding.span));
        if loop_item || self.stored_callable_mutable_place(receiver) {
            return;
        }
        let mut error = self.mutable_stored_invocation_error(receiver, call);
        let producer = Self::written_place_root(receiver)
            .and_then(|binding| self.lookup_symbol(binding))
            .and_then(|binding| self.type_info.calls.stored_callable_result_bindings.get(&binding.span))
            .and_then(|producers| producers.last())
            .or_else(|| self.stored_result_producer(receiver));
        if let Some(producer) = producer {
            error = self.published_slot_witness(producer, error, "identifies the mutable return contract");
        }
        self.errors.push(error);
    }

    /// Use the actual root binding to explain how to invoke a state-changing view.
    fn mutable_stored_invocation_error(&self, receiver: &Spanned<Expr>, call: Span) -> CompileError {
        let root = Self::written_place_root(receiver).or_else(|| Self::self_rooted_place(receiver).map(|_| "self"));
        let error = CompileError::type_error("This stored callable may change its state when called".into(), call);
        match root {
            Some(name) => error.with_hint(format!("Use a mutable binding such as 'mut {name}'")),
            None => error.with_hint("Store the callable in a mutable binding before calling it"),
        }
    }

    /// A separately compiled library already owns a published slot, including a project's own shared library. The
    /// same holds for a callable result's producer: only one this compilation declares settles here.
    fn compilation_owns_slot(&self, slot: &CanonicalSymbolId) -> bool {
        match &slot.origin {
            SymbolOrigin::Module(_) => true,
            SymbolOrigin::Package { library, .. } => self.symbols.package_identity() == Some(library.as_str()),
            _ => false,
        }
    }

    /// Point diagnostics at the exact call the selected producer published with this slot.
    fn published_slot_witness(&self, slot: &CanonicalSymbolId, error: CompileError, relation: &str) -> CompileError {
        let witness = self.loaves.stored_callable_witness(slot);
        let Some(witness) = witness else { return error };
        let Some(caller) = witness.caller.hydrate() else {
            return error;
        };
        let span = Span::new(witness.span.start, witness.span.end).with_expansion(witness.span.expansion);
        let note = format!("The call in '{}' {relation}", caller.declaration_name);
        error.with_related_declaration_at(caller, span, note)
    }

    /// Follow checked places to the receiver whose source binding grants exclusive access.
    fn stored_callable_mutable_place(&self, receiver: &Spanned<Expr>) -> bool {
        match &receiver.node {
            Expr::SelfExpr => self.current_immutable_self_method.is_none(),
            Expr::Ident(name) => self.lookup_symbol(name).is_some_and(|symbol| {
                matches!(
                    &symbol.kind,
                    crate::symbols::SymbolKind::Variable(info)
                        if info.is_mutable || matches!(info.ty, ResolvedType::RefMut(_))
                )
            }),
            Expr::Paren(inner) | Expr::Field(inner, _) | Expr::Index(inner, _) => {
                self.stored_callable_mutable_place(inner)
            }
            _ => false,
        }
    }

    /// Recover the invocation mode from a checked closure environment or a canonical callable adoption.
    pub(super) fn stored_callable_carrier<'a>(
        &self,
        expression: &Spanned<Expr>,
        actual: &'a ResolvedType,
    ) -> Option<(Cow<'a, ResolvedType>, CallableReceiver)> {
        if let Some(signature) = actual.stored_callable_signature() {
            let receiver = if actual.stored_callable_requires_mut() {
                CallableReceiver::Mutable
            } else {
                CallableReceiver::Shared
            };
            return Some((Cow::Borrowed(signature), receiver));
        }
        if matches!(actual, ResolvedType::Function(..)) {
            let receiver = self
                .native_closure_origin(expression)
                .map_or(CallableReceiver::Shared, |origin| self.closure_receiver(origin));
            return Some((Cow::Borrowed(actual), receiver));
        }
        self.adopted_callable_signature(actual)
            .map(|(signature, receiver)| (Cow::Owned(signature), receiver))
    }

    /// Read how the closure at `origin` uses its environment from its checked captures.
    pub(super) fn closure_receiver(&self, origin: crate::ast::Span) -> CallableReceiver {
        // The invocation graph also moves that call's parameters and locals. Only a transfer of an outer capture
        // consumes the environment shared by later invocations.
        let captures = self.closure_captures(origin).unwrap_or_default();
        if self.type_info.closure_transfers(origin).any(|identity| {
            captures
                .iter()
                .any(|capture| capture.identity.as_ref() == Some(identity))
        }) {
            CallableReceiver::Consuming
        } else if captures.iter().any(|capture| capture.writes) {
            CallableReceiver::Mutable
        } else {
            CallableReceiver::Shared
        }
    }

    /// Read the nominal adoption and receiver from the canonical declaration, including imported adopters.
    fn adopted_callable_signature(&self, actual: &ResolvedType) -> Option<(ResolvedType, CallableReceiver)> {
        let (name, arguments) = match actual {
            ResolvedType::Named(name) => (name, &[][..]),
            ResolvedType::Generic(name, arguments) => (name, arguments.as_slice()),
            _ => return None,
        };
        let mut bound = builtin_bound(callables::NAME);
        bound.module_path = Some(callables::MODULE_PATH.iter().map(|name| (*name).to_owned()).collect());
        let [signature] = self
            .unique_nominal_trait_arguments(name, arguments, &bound)?
            .try_into()
            .ok()?;
        let (receivers, _) = self.declared_method_receivers_and_adoptions(name, callables::METHOD_NAME)?;
        let receiver = if receivers.contains(&Some(Receiver::Mutable)) {
            CallableReceiver::Mutable
        } else if !receivers.is_empty() && receivers.iter().all(|receiver| *receiver == Some(Receiver::Immutable)) {
            CallableReceiver::Shared
        } else {
            return None;
        };
        Some((signature, receiver))
    }
}

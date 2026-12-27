//! Lazy builtin results retain ordinary ownership-graph loans to the storage they read.
//!
//! The typechecker has already selected every method through a canonical builtin identity. This module only turns
//! those typed selections and generator-expression syntax into the same dependency facts returned views and native
//! borrowed results use; it never recognizes a dependency from a method's source spelling.

use super::{
    Access, Builder, Event, Expr, Loan, LoanId, LoanKind, Path, ResolvedType, Root, Span, Spanned, Unavailable,
};
use crate::ast::CallArg;
use incan_lang::lang::builtins::BuiltinMethodId;
use incan_lang::lang::surface::constructors::ConstructorId;
use incan_lang::lang::surface::iterator_methods::{self, IteratorMethodId};
use incan_lang::lang::surface::result_methods::ResultMethodId;
use incan_lang::lang::types::collections::{self, CollectionTypeId};

/// One evaluated lazy value and the graph loans stored in that value.
pub(super) struct RetainedResult {
    pub incoming: Vec<usize>,
    pub loans: Vec<LoanId>,
}

impl Builder<'_> {
    /// Evaluate a value that leaves the body by `return` or `yield`. Each local lazy reader the value carries is
    /// recorded as leaving, so the flow analysis refuses the exit while that reader still holds a loan of a local
    /// (`flow::lazy_escapes`).
    pub(super) fn leaving_value(
        &mut self,
        value: &Spanned<Expr>,
        incoming: Vec<usize>,
        yielded: bool,
    ) -> Result<Vec<usize>, Unavailable> {
        let incoming = self.expression(value, incoming, true)?;
        Ok(self.record_leaving(value, incoming, yielded))
    }

    /// Return a value whose retained loans leave with it: record its lazy readers leaving first, while they still
    /// hold their loans, then hand the remaining loans to the caller. A loan a leaving reader holds is judged once,
    /// by the leaving rule (`flow::lazy_escapes`): it refuses the exit when the source is used after the reader was
    /// built, and otherwise the source moves into the reader, so the end of the source's scope is no conflict.
    pub(super) fn escape_leaving_result(
        &mut self,
        value: &Spanned<Expr>,
        mut result: RetainedResult,
    ) -> Result<Vec<usize>, Unavailable> {
        if !self.reader_return_sources(value, &result.loans, None) {
            return Ok(result.incoming);
        }
        let holders = self.leaving_holders(value);
        result.incoming = self.record_leaving(value, result.incoming, false);
        let judged: Vec<LoanId> = holders
            .iter()
            .filter_map(|holder| self.graph.dependent_locals.get(holder))
            .flatten()
            .copied()
            .collect();
        result.loans.retain(|loan| !judged.contains(loan));
        self.escape_retained_result(result, value.span)
    }

    /// Record each local lazy reader an evaluated value carries as leaving the body at one new node after it.
    fn record_leaving(&mut self, value: &Spanned<Expr>, incoming: Vec<usize>, yielded: bool) -> Vec<usize> {
        let holders = self.leaving_holders(value);
        if holders.is_empty() {
            return incoming;
        }
        let incoming = self.event(incoming, Event::Nothing, value.span);
        for holder in holders {
            self.graph.lazy_escapes.push(super::super::flow::LazyEscape {
                node: incoming[0],
                holder,
                yielded,
            });
        }
        incoming
    }

    /// The locals a leaving value carries that hold a generator or iterator, which may read storage lazily: the value
    /// itself when it names such a local, and the elements of a tuple or list literal written in its place.
    pub(super) fn leaving_holders(&self, value: &Spanned<Expr>) -> Vec<incan_semantics_core::CanonicalSymbolId> {
        match &value.node {
            Expr::Paren(inner) => self.leaving_holders(inner),
            Expr::Tuple(items) => items.iter().flat_map(|item| self.leaving_holders(item)).collect(),
            Expr::List(entries) => entries
                .iter()
                .flat_map(|entry| match entry {
                    crate::ast::ListEntry::Element(item) | crate::ast::ListEntry::Spread(item) => {
                        self.leaving_holders(item)
                    }
                })
                .collect(),
            Expr::Ident(_) => {
                let Some(place) = super::super::checked_graph_place(value, &self.checker.type_info) else {
                    return Vec::new();
                };
                let Root::Binding(identity) = place.root else {
                    return Vec::new();
                };
                // The read's own checked type: an unannotated local has no declared write type.
                let holds = place.projection.is_empty()
                    && self
                        .checker
                        .type_info
                        .expr_type(value.span)
                        .is_some_and(|ty| holds_lazy_reader(ty) || ty.iterator_item_type().is_some());
                if holds { vec![identity] } else { Vec::new() }
            }
            _ => Vec::new(),
        }
    }

    /// Identify an exact lazy expression before evaluating an aggregate's elements.
    pub(super) fn retains_lazy_value(&self, expression: &Spanned<Expr>) -> bool {
        match &expression.node {
            Expr::Paren(inner) => self.retains_lazy_value(inner),
            Expr::Call(..) | Expr::MethodCall(..)
                if super::super::selected_reader_result_retains_source(expression.span, &self.checker.type_info) =>
            {
                true
            }
            Expr::Tuple(items) => items.iter().any(|item| self.retains_lazy_value(item)),
            Expr::List(items) => items.iter().any(|item| match item {
                crate::ast::ListEntry::Element(item) | crate::ast::ListEntry::Spread(item) => {
                    self.retains_lazy_value(item)
                }
            }),
            Expr::Call(_, _, arguments) => {
                self.checker
                    .type_info
                    .expr_type(expression.span)
                    .is_some_and(holds_lazy_reader)
                    && arguments.iter().any(|argument| match argument {
                        CallArg::Positional(value) | CallArg::Named(_, value) => self.retains_lazy_value(value),
                        _ => false,
                    })
            }
            Expr::Ident(_) => {
                super::super::checked_graph_place(expression, &self.checker.type_info).is_some_and(|place| {
                    (matches!(&place.root, Root::Binding(root)
                        if root.kind == incan_semantics_core::SemanticSourceTargetKind::Parameter)
                        && self
                            .checker
                            .type_info
                            .expr_type(expression.span)
                            .is_some_and(|ty| ty.iterator_item_type().is_some()))
                        || self.graph.stored_dependencies(&place).iter().any(|&loan| {
                            super::super::builtins::lazy_result_loan(&self.graph, &self.checker.type_info, loan)
                        })
                })
            }
            Expr::Generator(_) => true,
            Expr::MethodCall(..) => {
                self.retained_iterator_method(expression.span).is_some()
                    || self.retained_dictionary_iterator(expression.span)
            }
            _ => false,
        }
    }

    /// Evaluate a compiler-identified lazy result. `escaping` allows a whole transferable list source to move into
    /// the returned cursor; every other stored source retains a checked shared dependency.
    pub(super) fn retained_result(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
        escaping: bool,
    ) -> Result<Option<RetainedResult>, Unavailable> {
        let result = match &expression.node {
            Expr::Paren(inner) => self.retained_result(inner, incoming, escaping),
            Expr::Ident(_)
                if self.static_effects.is_none()
                    && self
                        .checker
                        .type_info
                        .expr_type(expression.span)
                        .is_some_and(|ty| ty.iterator_item_type().is_some())
                    && super::super::checked_graph_place(expression, &self.checker.type_info).is_some_and(
                        |place| {
                            matches!(place.root, Root::Binding(root)
                        if root.kind == incan_semantics_core::SemanticSourceTargetKind::Parameter)
                        },
                    )
                    && !self.checker.registered_iterator_source_body(&self.owner) =>
            {
                self.borrow_stored_result(expression, expression.span, incoming)
                    .map(Some)
            }
            Expr::Tuple(items)
                if self
                    .checker
                    .type_info
                    .expr_type(expression.span)
                    .is_some_and(holds_lazy_reader) =>
            {
                let result = self.retained_components(items.iter(), incoming, escaping)?;
                self.carry_result(result.loans, expression.span, result.incoming)
                    .map(Some)
            }
            Expr::List(items)
                if self
                    .checker
                    .type_info
                    .expr_type(expression.span)
                    .is_some_and(holds_lazy_reader) =>
            {
                let values = items.iter().map(|item| match item {
                    crate::ast::ListEntry::Element(value) | crate::ast::ListEntry::Spread(value) => value,
                });
                self.retained_components(values, incoming, escaping).map(Some)
            }
            Expr::Call(_, _, arguments)
                if self.checker.type_info.resolved_builtin_call(expression.span)
                    == Some(incan_lang::lang::builtins::BuiltinFnId::Zip)
                    || (self.static_effects.is_some()
                        && matches!(
                            self.checker.type_info.resolved_builtin_call(expression.span),
                            Some(
                                incan_lang::lang::builtins::BuiltinFnId::Enumerate
                                    | incan_lang::lang::builtins::BuiltinFnId::Zip
                                    | incan_lang::lang::builtins::BuiltinFnId::Sorted
                            )
                        )) =>
            {
                self.retained_arguments(arguments, expression.span, incoming, escaping)
                    .map(Some)
            }
            Expr::Call(callee, _, arguments) => {
                if let Some(result) = self.retained_carrier(expression, incoming.clone(), escaping)? {
                    Ok(Some(result))
                } else if let Some(result) = self.stored_callable_constructor(expression, incoming.clone())? {
                    Ok(Some(result))
                } else if self
                    .static_deferred
                    .is_some_and(|effects| effects.contains_key(&expression.span))
                {
                    let incoming = self.call(callee, arguments, expression.span, incoming)?;
                    Ok(Some(RetainedResult {
                        incoming,
                        loans: Vec::new(),
                    }))
                } else {
                    Ok(None)
                }
            }
            Expr::Try(inner) if self.prospective => self.map_err_success(inner, incoming),
            Expr::Generator(generator) => self
                .generator_result(generator, expression.span, incoming, escaping)
                .map(Some),
            Expr::MethodCall(receiver, _, _, arguments)
                if super::call_results::retained_carrier_payload(&self.checker.type_info, expression.span) =>
            {
                let result = self.builtin_carrier_value(receiver, arguments, expression.span, incoming)?;
                self.carry_result(result.loans, expression.span, result.incoming)
                    .map(Some)
            }
            Expr::MethodCall(receiver, _, _, arguments) if self.retained_dictionary_iterator(expression.span) => {
                if !arguments.is_empty() {
                    return Err(Unavailable {
                        span: expression.span,
                        reason: "a dictionary cursor has unexpected inputs".into(),
                    });
                }
                if !self.prospective {
                    self.require_source_profile(Unavailable {
                        span: expression.span,
                        reason: "dictionary cursor needs executable retained access facts".into(),
                    })?;
                }
                self.borrow_stored_result(receiver, expression.span, incoming).map(Some)
            }
            Expr::MethodCall(receiver, _, _, arguments) => {
                let Some(method) = self.retained_iterator_method(expression.span) else {
                    return Ok(None);
                };
                self.iterator_result(receiver, arguments, method, expression.span, incoming, escaping)
                    .map(Some)
            }
            _ => Ok(None),
        }?;
        Ok(result.map(|mut result| {
            self.retain_static_environment(expression.span, &mut result);
            result
        }))
    }

    /// Evaluate fixed lazy-source operands once in written order and reborrow their retained loans at this result.
    /// This does not turn a list parameter into an owned source or create a snapshot.
    fn retained_arguments(
        &mut self,
        arguments: &[CallArg],
        span: Span,
        incoming: Vec<usize>,
        escaping: bool,
    ) -> Result<RetainedResult, Unavailable> {
        let mut result = RetainedResult {
            incoming,
            loans: Vec::new(),
        };
        for argument in arguments {
            let (CallArg::Positional(value) | CallArg::Named(_, value)) = argument else {
                return Err(Unavailable {
                    span,
                    reason: "a retained iterator call needs fixed arguments".into(),
                });
            };
            let argument = self.retained_source(value, result.incoming, span, escaping, false)?;
            result.incoming = argument.incoming;
            result.loans.extend(argument.loans);
        }
        if result.loans.is_empty() {
            Ok(result)
        } else {
            self.carry_result(result.loans, span, result.incoming)
        }
    }

    /// Select dictionary cursors by the checked builtin dispatch and native result type.
    fn retained_dictionary_iterator(&self, span: Span) -> bool {
        super::super::builtins::retained_dictionary_iterator(&self.checker.type_info, span)
    }

    /// A selected `map_err` preserves the receiver's success payload while its callback computes the independent
    /// failure value. Propagation keeps the success loan and the callback's reads end at the invocation.
    fn map_err_success(
        &mut self,
        call: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<Option<RetainedResult>, Unavailable> {
        let call = super::super::builtins::view_call(call);
        let facts = &self.checker.type_info;
        if facts.resolved_builtin_method_call(call.span) != Some(BuiltinMethodId::Result(ResultMethodId::MapErr)) {
            return Ok(None);
        }
        let Expr::MethodCall(receiver, _, _, arguments) = &call.node else {
            return Ok(None);
        };
        let [CallArg::Positional(callback)] = arguments.as_slice() else {
            return Ok(None);
        };
        let Some(ResolvedType::Generic(name, members)) = facts.expr_type(call.span) else {
            return Ok(None);
        };
        let [success, failure] = members.as_slice() else {
            return Ok(None);
        };
        if collections::from_str(name) != Some(CollectionTypeId::Result)
            || !self.checker.type_holds_native_signature_loan(success)
            || self.checker.type_holds_source_storage_loan(failure)
        {
            return Ok(None);
        }
        let source = self.builtin_value_input(receiver, incoming)?;
        let callback = self.builtin_value_input(callback, source.incoming)?;
        let incoming = self.finish_value_inputs(call.span, source.loans.iter().copied(), callback.incoming);
        let incoming = self.finish_value_inputs(call.span, callback.loans, incoming);
        self.carry_result(source.loans, call.span, incoming).map(Some)
    }

    /// Return dependencies stored by an existing place after recording its value use. Both a lazy result and an
    /// aggregate of callbacks can retain loans that must survive the enclosing value's use.
    pub(super) fn stored_result(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<Option<RetainedResult>, Unavailable> {
        let Some(path) = self.optional_place(expression)? else {
            return Ok(None);
        };
        let Root::Binding(root) = &path.place.root else {
            return Ok(None);
        };
        let Some(loans) = self.graph.dependent_locals.get(root).cloned() else {
            return Ok(None);
        };
        let callable = self
            .checker
            .type_info
            .expr_type(expression.span)
            .is_some_and(|ty| matches!(ty, ResolvedType::Function(..)));
        if !callable
            && !loans.iter().any(|loan| {
                super::super::builtins::lazy_result_loan(&self.graph, &self.checker.type_info, *loan)
                    || self.graph.closures.contains_key(&self.graph.loans[loan.0].span)
            })
        {
            return Ok(None);
        }
        let incoming = self.expression(expression, incoming, false)?;
        Ok(Some(RetainedResult { incoming, loans }))
    }

    /// Evaluate a builtin carrier through the shared checked component relation. Payload storage stays owned while
    /// its existing source dependencies survive; an independent payload keeps its ordinary storage contract.
    pub(super) fn retained_carrier(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
        escaping: bool,
    ) -> Result<Option<RetainedResult>, Unavailable> {
        let Some((variant, arguments)) =
            super::super::builtins::carrier_construction(&self.checker.type_info, expression)
        else {
            return Ok(None);
        };
        let [CallArg::Positional(payload)] = arguments else {
            return Err(Unavailable {
                span: expression.span,
                reason: "lazy carrier needs one positional payload".into(),
            });
        };
        self.refuse_static_reader_argument(payload)?;
        if variant == ConstructorId::Some
            && matches!(self.checker.type_info.expr_type(expression.span),
                Some(ResolvedType::Generic(name, members))
                    if collections::from_str(name) == Some(CollectionTypeId::Option)
                        && matches!(members.as_slice(), [ResolvedType::Ref(_)]))
        {
            if !self.prospective {
                self.require_source_profile(Unavailable {
                    span: expression.span,
                    reason: "a stored reference payload needs checked executable access facts".into(),
                })?;
            }
            return self.borrow_stored_result(payload, expression.span, incoming).map(Some);
        }
        let Some(result) = self.retained_component(payload, incoming, escaping)? else {
            return Ok(None);
        };
        if result.loans.is_empty() {
            return Ok(Some(result));
        }
        self.carry_result(result.loans, expression.span, result.incoming)
            .map(Some)
    }

    /// Select a component's existing loans from its checked result relation or stored place. A computed reader uses
    /// the ordinary value-input evaluator; unrelated independent values stay on their original storage route.
    pub(super) fn retained_component(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
        escaping: bool,
    ) -> Result<Option<RetainedResult>, Unavailable> {
        if let Some(result) = self.retained_result(expression, incoming.clone(), escaping)? {
            return Ok(Some(result));
        }
        if let Some(result) = self.stored_result(expression, incoming.clone())? {
            return Ok(Some(result));
        }
        if self
            .checker
            .type_info
            .expr_type(expression.span)
            .is_some_and(holds_lazy_reader)
        {
            return self.evaluate_input_value(expression, incoming, true).map(Some);
        }
        Ok(None)
    }

    /// A result containing a shared view preserves its selected storage and any dependencies already held there.
    fn borrow_stored_result(
        &mut self,
        source: &Spanned<Expr>,
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<RetainedResult, Unavailable> {
        let path = self.optional_place(source)?.ok_or(Unavailable {
            span: source.span,
            reason: "a shared result needs existing source storage".into(),
        })?;
        let incoming = self.evaluate_place(source, incoming)?;
        let inherited = self.graph.stored_dependencies(&path.place).to_vec();
        let mut result = self.borrow_result(path, span, incoming)?;
        result.loans.extend(inherited);
        Ok(result)
    }

    /// Evaluate a source that may itself be a lazy result, a stored dependent value or a list place.
    fn retained_source(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
        result_span: Span,
        escaping: bool,
        owns_parameter: bool,
    ) -> Result<RetainedResult, Unavailable> {
        self.require_static_source_shape(expression)?;
        if self.static_effects.is_some()
            && super::super::builtins::dictionary_source(&self.checker.type_info, expression.span)
            && let Expr::MethodCall(receiver, _, _, _) = &expression.node
        {
            return self.retained_source(receiver, incoming, result_span, escaping, owns_parameter);
        }
        if self.static_effects.is_some()
            && let Expr::Slice(base, slice) = &expression.node
            && let Some(path) = self.optional_place(base)?
            && matches!(&path.place.root, Root::Binding(root)
                if root.kind == incan_semantics_core::SemanticSourceTargetKind::Static)
        {
            if !path.place.projection.is_empty() {
                return Err(Unavailable {
                    span: expression.span,
                    reason: "the generator source is not a slice of a whole static collection".into(),
                });
            }
            let mut incoming = self.evaluate_place(base, incoming)?;
            for bound in [&slice.start, &slice.end, &slice.step].into_iter().flatten() {
                incoming = self.expression(bound, incoming, false)?;
            }
            return self.borrow_result(path, result_span, incoming);
        }
        if let Some(result) = self.retained_result(expression, incoming.clone(), escaping)? {
            return Ok(result);
        }
        if let Some(result) = self.stored_result(expression, incoming.clone())? {
            return Ok(result);
        }
        if let Some(result) = self.retained_projection(expression, incoming.clone())? {
            return Ok(result);
        }
        if self.owned_relation(expression)?.is_some() || self.generic_result_slot(expression).is_some() {
            return self.evaluate_input_value(expression, incoming, true);
        }
        let mut source_type = self.checker.type_info.expr_type(expression.span);
        while let Some(ResolvedType::Ref(inner) | ResolvedType::RefMut(inner)) = source_type {
            source_type = Some(inner);
        }
        let list = matches!(source_type, Some(ResolvedType::Generic(name, arguments))
            if collections::from_str(name) == Some(CollectionTypeId::List) && arguments.len() == 1);
        let static_source = self.static_effects.is_some()
            && super::super::checked_graph_place(expression, &self.checker.type_info).is_some_and(|place| {
                matches!(place.root, Root::Binding(root)
                    if root.kind == incan_semantics_core::SemanticSourceTargetKind::Static)
            });
        if (list || static_source)
            && let Some(path) = self.optional_place(expression)?
        {
            if self.static_effects.is_some()
                && matches!(&path.place.root, Root::Binding(root)
                if root.kind == incan_semantics_core::SemanticSourceTargetKind::Static)
                && !path.place.projection.is_empty()
            {
                return Err(Unavailable {
                    span: expression.span,
                    reason: "the generator source is not a whole static collection or a supported slice".into(),
                });
            }
            let incoming = self.evaluate_place(expression, incoming)?;
            let transferable = self.reader_can_take(&path.place, path.through, owns_parameter);
            if escaping && transferable {
                let incoming = self.event(
                    incoming,
                    Event::Access {
                        place: path.place,
                        access: Access::Move,
                        through: None,
                    },
                    expression.span,
                );
                return Ok(RetainedResult {
                    incoming,
                    loans: Vec::new(),
                });
            }
            return self.borrow_result(path, result_span, incoming);
        }
        if self.static_effects.is_some()
            && self.checker.type_info.expr_type(expression.span).is_some_and(|ty| {
                ty.iterator_item_type().is_some()
                    || matches!(ty, ResolvedType::Generic(name, _)
                    if collections::from_str(name) == Some(CollectionTypeId::Generator))
            })
        {
            return Err(Unavailable {
                span: expression.span,
                reason: "the deferred reader's static effects are not available in this function".into(),
            });
        }
        let incoming = self.expression(expression, incoming, true)?;
        Ok(RetainedResult {
            incoming,
            loans: Vec::new(),
        })
    }

    /// Create one shared result loan at the checked lazy expression that retains it.
    fn borrow_result(&mut self, path: Path, span: Span, incoming: Vec<usize>) -> Result<RetainedResult, Unavailable> {
        let loan = LoanId(self.graph.loans.len());
        self.graph.loans.push(Loan {
            source: path.place,
            kind: LoanKind::Shared,
            writable: false,
            parent: path.through,
            span,
        });
        Ok(RetainedResult {
            incoming: self.event(incoming, Event::Borrow(loan), span),
            loans: vec![loan],
        })
    }

    /// Reborrow dependencies into a new adapter or generator value, preserving every source through the result.
    pub(super) fn carry_result(
        &mut self,
        dependencies: Vec<LoanId>,
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<RetainedResult, Unavailable> {
        let mut loans = Vec::with_capacity(dependencies.len());
        for parent in dependencies {
            let source = self
                .graph
                .loans
                .get(parent.0)
                .map(|loan| loan.source.clone())
                .ok_or(Unavailable {
                    span,
                    reason: "lazy result has no retained source loan".into(),
                })?;
            let loan = LoanId(self.graph.loans.len());
            self.graph.loans.push(Loan {
                source,
                kind: LoanKind::Shared,
                writable: false,
                parent: Some(parent),
                span,
            });
            incoming = self.event(incoming, Event::Borrow(loan), span);
            loans.push(loan);
        }
        Ok(RetainedResult { incoming, loans })
    }

    /// Reborrow one lazy dependency into another carrier while preserving its public diagnostic identity.
    pub(super) fn carry_dependency(
        &mut self,
        parent: LoanId,
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, Path, LoanId), Unavailable> {
        let source = self
            .graph
            .loans
            .get(parent.0)
            .map(|loan| loan.source.clone())
            .ok_or(Unavailable {
                span,
                reason: "lazy carrier has no retained source loan".into(),
            })?;
        let loan = LoanId(self.graph.loans.len());
        self.graph.loans.push(Loan {
            source: source.clone(),
            kind: LoanKind::Shared,
            writable: false,
            parent: Some(parent),
            span,
        });
        let incoming = self.event(incoming, Event::Borrow(loan), span);
        Ok((
            incoming,
            Path {
                place: source,
                through: Some(loan),
            },
            loan,
        ))
    }

    /// Evaluate the first eager source of a generator expression and retain it through the generator value.
    fn generator_result(
        &mut self,
        generator: &crate::ast::GeneratorExpr,
        span: Span,
        incoming: Vec<usize>,
        escaping: bool,
    ) -> Result<RetainedResult, Unavailable> {
        let Some(crate::ast::ComprehensionClause::For { iter, .. }) = generator.clauses.first() else {
            return Err(Unavailable {
                span,
                reason: "generator expression has no first source".into(),
            });
        };
        let mut result = if self.generator_parameter_snapshot(iter) {
            RetainedResult {
                incoming: self.expression(iter, incoming, false)?,
                loans: Vec::new(),
            }
        } else {
            self.retained_source(iter, incoming, span, escaping, true)?
        };
        for clause in generator.clauses.iter().skip(1) {
            if self.static_effects.is_some()
                && let crate::ast::ComprehensionClause::For { iter, .. } = clause
            {
                self.require_static_source_shape(iter)?;
                let mut roots = std::collections::BTreeSet::new();
                super::super::static_readers::source_place(iter, &self.checker.type_info, &mut roots);
                for root in roots {
                    let place = super::Place {
                        root: Root::Binding(root),
                        projection: Vec::new(),
                    };
                    self.graph
                        .permissions
                        .entry(place.root.clone())
                        .or_insert(super::Permission {
                            exclusive: true,
                            writable: true,
                            transferable: false,
                            caller_visible: false,
                        });
                    let retained = self.borrow_result(Path { place, through: None }, span, result.incoming)?;
                    result.incoming = retained.incoming;
                    result.loans.extend(retained.loans);
                }
            } else if let crate::ast::ComprehensionClause::For { iter, .. } = clause
                && let Some(retained) = self.later_clause_list(iter, span, result.incoming.clone(), escaping)?
            {
                result.incoming = retained.incoming;
                result.loans.extend(retained.loans);
            }
        }
        if self.static_effects.is_some() {
            let captured = self.generator_capture_loans(generator, span)?;
            result.loans.extend(captured);
            result.loans.sort_unstable();
            result.loans.dedup();
        }
        if result.loans.is_empty() || result.loans.iter().all(|loan| self.graph.loans[loan.0].span == span) {
            return Ok(result);
        }
        self.carry_result(result.loans, span, result.incoming)
    }

    /// A later `for` clause over a whole list of the enclosing frame reads it in place, as the first source does
    /// (generators.md): the generator retains a shared dependency on the list, held from the clause's source span so
    /// a refusal can name the clause. An escaping generator takes a transferable local list's storage instead. Any
    /// other later source, such as one a previous clause binds, is not a dependency of the generator's own.
    fn later_clause_list(
        &mut self,
        iter: &Spanned<Expr>,
        span: Span,
        incoming: Vec<usize>,
        escaping: bool,
    ) -> Result<Option<RetainedResult>, Unavailable> {
        use incan_semantics_core::SemanticSourceTargetKind;

        let facts = &self.checker.type_info;
        let list = matches!(facts.expr_type(iter.span),
            Some(ResolvedType::Generic(name, arguments))
                if collections::from_str(name) == Some(CollectionTypeId::List) && arguments.len() == 1);
        let Some(super::Place {
            root: Root::Binding(identity),
            projection,
        }) = super::super::checked_graph_place(iter, facts)
        else {
            return Ok(None);
        };
        let enclosing = !(span.start <= identity.declaration_span.start && identity.declaration_span.end <= span.end);
        if !list
            || !enclosing
            || !projection.is_empty()
            || !matches!(
                identity.kind,
                SemanticSourceTargetKind::Local | SemanticSourceTargetKind::Parameter
            )
        {
            return Ok(None);
        }
        if self.generator_parameter_snapshot(iter) {
            return Ok(None);
        }
        let Some(path) = self.optional_place(iter)? else {
            return Ok(None);
        };
        let transferable = path.place.projection.is_empty()
            && path.through.is_none()
            && self
                .graph
                .permissions
                .get(&path.place.root)
                .is_some_and(|permission| permission.transferable);
        if escaping && transferable {
            let incoming = self.event(
                incoming,
                Event::Access {
                    place: path.place,
                    access: Access::Move,
                    through: None,
                },
                span,
            );
            return Ok(Some(RetainedResult {
                incoming,
                loans: Vec::new(),
            }));
        }
        let loan = LoanId(self.graph.loans.len());
        self.graph.loans.push(Loan {
            source: path.place,
            kind: LoanKind::Shared,
            writable: false,
            parent: path.through,
            span: iter.span,
        });
        Ok(Some(RetainedResult {
            incoming: self.event(incoming, Event::Borrow(loan), span),
            loans: vec![loan],
        }))
    }

    /// Captured lazy values keep their existing sources and deferred effects through the outer reader. Inspect
    /// canonical occurrences without executing the deferred element or constructing a second capture graph.
    fn generator_capture_loans(
        &self,
        generator: &crate::ast::GeneratorExpr,
        span: Span,
    ) -> Result<Vec<LoanId>, Unavailable> {
        let mut loans = std::collections::BTreeSet::new();
        let mut unknown = false;
        let mut capture_effect = None;
        for value in super::super::static_readers::generator_work(generator) {
            crate::ast_walk::any_spanned_expr_in_expr(value, |expr, position| {
                if matches!(expr, Expr::Ident(_))
                    && let Some(identity) = self.checker.type_info.resolved_identity(position)
                    && identity.kind == incan_semantics_core::SemanticSourceTargetKind::Local
                {
                    if !(span.start <= identity.declaration_span.start && identity.declaration_span.end <= span.end)
                        && let Some(ty) = self.checker.type_info.expr_type(position)
                        && let Err(error) = self.require_static_capture_effects(ty, position)
                    {
                        capture_effect = Some(error);
                    }

                    if let Some(captured) = self.graph.dependent_locals.get(identity) {
                        loans.extend(captured);
                    } else if self.checker.type_info.expr_type(position).is_some_and(|ty| {
                        ty.iterator_item_type().is_some()
                            || matches!(ty, ResolvedType::Generic(name, _)
                            if collections::from_str(name) == Some(CollectionTypeId::Generator))
                    }) {
                        unknown = true;
                    }
                }
                false
            });
        }
        if let Some(error) = capture_effect {
            return Err(error);
        }
        if unknown {
            return Err(Unavailable {
                span,
                reason: "a captured deferred reader's static effects are not available".into(),
            });
        }
        Ok(loans.into_iter().collect())
    }

    /// Evaluate an iterator method, carrying dependencies through adapters and ending them at terminal calls.
    fn iterator_result(
        &mut self,
        receiver: &Spanned<Expr>,
        arguments: &[CallArg],
        method: IteratorMethodId,
        span: Span,
        incoming: Vec<usize>,
        escaping: bool,
    ) -> Result<RetainedResult, Unavailable> {
        if method == IteratorMethodId::Iter {
            return self.retained_source(receiver, incoming, span, escaping, false);
        }
        let mut result = self.retained_source(receiver, incoming, span, escaping, false)?;
        let mut dependencies = result.loans;
        for (index, argument) in arguments.iter().enumerate() {
            let value = match argument {
                CallArg::Positional(value) | CallArg::Named(_, value) => value,
                _ => {
                    return Err(Unavailable {
                        span,
                        reason: "lazy iterator call needs fixed arguments".into(),
                    });
                }
            };
            let carries_iterable = index == 0 && matches!(method, IteratorMethodId::Zip | IteratorMethodId::Chain);
            if carries_iterable {
                let carried = self.retained_source(value, result.incoming, span, false, false)?;
                result.incoming = carried.incoming;
                dependencies.extend(carried.loans);
            } else if matches!(
                self.checker.type_info.expr_type(value.span),
                Some(ResolvedType::Function(..))
            ) {
                let callback = self.builtin_value_input(value, result.incoming)?;
                result.incoming = callback.incoming;
                dependencies.extend(callback.loans);
            } else {
                result.incoming = self.expression(value, result.incoming, false)?;
            }
        }
        if iterator_methods::is_terminal(method) {
            result.incoming = self.poll_static_environments(&dependencies, span, result.incoming);
            result.incoming = self.static_call_effects(span, result.incoming);
            for loan in dependencies {
                let source = self
                    .graph
                    .loans
                    .get(loan.0)
                    .map(|loan| loan.source.clone())
                    .ok_or(Unavailable {
                        span,
                        reason: "iterator terminal has no retained source loan".into(),
                    })?;
                result.incoming = self.event(
                    result.incoming,
                    Event::Access {
                        place: source,
                        access: Access::Read,
                        through: Some(loan),
                    },
                    span,
                );
            }
            return Ok(RetainedResult {
                incoming: result.incoming,
                loans: Vec::new(),
            });
        }
        if dependencies.is_empty() {
            return Ok(RetainedResult {
                incoming: result.incoming,
                loans: Vec::new(),
            });
        }
        self.carry_result(dependencies, span, result.incoming)
    }

    /// Select the exact builtin iterator member recorded for this call.
    fn retained_iterator_method(&self, span: Span) -> Option<IteratorMethodId> {
        super::super::builtins::retained_iterator_method(&self.checker.type_info, span)
    }

    /// Make an escaping stored dependency conflict with destruction of its source, then retain its returned use.
    pub(super) fn escape_retained_result(
        &mut self,
        result: RetainedResult,
        span: Span,
    ) -> Result<Vec<usize>, Unavailable> {
        let mut incoming = result.incoming;
        for loan in result.loans {
            let source = self
                .graph
                .loans
                .get(loan.0)
                .map(|loan| loan.source.clone())
                .ok_or(Unavailable {
                    span,
                    reason: "escaping lazy result has no retained source loan".into(),
                })?;
            if matches!(source.root, Root::DeferredEnvironment { .. }) {
                continue;
            }
            incoming = self.event(
                incoming,
                Event::Access {
                    place: source.clone(),
                    access: Access::Move,
                    through: None,
                },
                span,
            );
            incoming = self.event(
                incoming,
                Event::Access {
                    place: source,
                    access: Access::Read,
                    through: Some(loan),
                },
                span,
            );
        }
        Ok(incoming)
    }
}

/// Whether a type is, or holds at any depth, a generator or an iterator.
pub(in crate::typechecker::ownership_contracts) fn holds_lazy_reader(ty: &ResolvedType) -> bool {
    match ty {
        ResolvedType::Generic(name, arguments) => {
            collections::from_str(name) == Some(CollectionTypeId::Generator)
                || incan_lang::lang::traits::from_qualified_str(name)
                    == Some(incan_lang::lang::traits::TraitId::Iterator)
                || arguments.iter().any(holds_lazy_reader)
        }
        ResolvedType::Tuple(elements) => elements.iter().any(holds_lazy_reader),
        ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => holds_lazy_reader(inner),
        _ => false,
    }
}

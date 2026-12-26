//! Close static effects over checked call identities, then use the existing lazy-reader loan proof.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use super::static_reader_locks::StaticTouches;
use super::{CallableSource, TypeCheckInfo, TypeChecker, builtins, flow, report, source};
use crate::ast::{Declaration, Expr, Program, Span, Spanned, Statement};
use crate::ast_walk::any_spanned_expr_in_body;
use crate::diagnostics::CompileError;
use crate::typechecker::static_initializer_effects::{Effect, EffectCollector, LocalEffects};
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolOrigin};

/// Revision-local possible writes at exact evaluated call or deferred generator positions.
pub(super) type CallEffects = BTreeMap<Span, BTreeSet<CanonicalSymbolId>>;

/// The sources retained by a selected lazy expression, rather than a fresh explicit snapshot.
fn sources(expr: &Expr, span: Span, facts: &TypeCheckInfo, out: &mut BTreeSet<CanonicalSymbolId>) {
    match expr {
        Expr::Generator(generator) => {
            for clause in &generator.clauses {
                if let crate::ast::ComprehensionClause::For { iter, .. } = clause {
                    source_place(iter, facts, out);
                }
            }
        }
        Expr::MethodCall(receiver, _, _, _)
            if builtins::retained_iterator_method(facts, span).is_some()
                || builtins::dictionary_source(facts, span) =>
        {
            source_place(receiver, facts, out)
        }
        Expr::Paren(inner) => sources(&inner.node, inner.span, facts, out),
        Expr::Call(_, _, arguments)
            if matches!(
                facts.resolved_builtin_call(span),
                Some(
                    incan_lang::lang::builtins::BuiltinFnId::Enumerate
                        | incan_lang::lang::builtins::BuiltinFnId::Zip
                        | incan_lang::lang::builtins::BuiltinFnId::Sorted
                )
            ) =>
        {
            for argument in arguments {
                if let crate::ast::CallArg::Positional(value) | crate::ast::CallArg::Named(_, value) = argument {
                    source_place(value, facts, out);
                }
            }
        }
        _ => {}
    }
}

/// Follow only checker-selected adapters to a canonical static. An ordinary call, including an explicit clone,
/// produces an independent source and terminates this walk.
pub(super) fn source_place(expr: &Spanned<Expr>, facts: &TypeCheckInfo, out: &mut BTreeSet<CanonicalSymbolId>) {
    if let Expr::Slice(base, _) | Expr::Index(base, _) = &expr.node {
        source_place(base, facts, out);
        return;
    }
    if let Some(place) = super::checked_graph_place(expr, facts)
        && let flow::Root::Binding(root) = place.root
        && root.kind == SemanticSourceTargetKind::Static
    {
        out.insert(root);
    } else {
        sources(&expr.node, expr.span, facts, out);
    }
}

/// Eager sorted/enumerated values remain independent values. Follow their sources only beneath a selected lazy
/// reader; this pass must not replace the established eager-loop snapshot decision.
fn reader_sources(expr: &Expr, span: Span, facts: &TypeCheckInfo, out: &mut BTreeSet<CanonicalSymbolId>) {
    match expr {
        Expr::Generator(_) => sources(expr, span, facts, out),
        Expr::MethodCall(..)
            if builtins::retained_iterator_method(facts, span).is_some()
                || builtins::retained_dictionary_iterator(facts, span) =>
        {
            sources(expr, span, facts, out)
        }
        Expr::Call(..) if facts.resolved_builtin_call(span) == Some(incan_lang::lang::builtins::BuiltinFnId::Zip) => {
            sources(expr, span, facts, out)
        }
        Expr::Paren(inner) => reader_sources(&inner.node, inner.span, facts, out),
        _ => {}
    }
}

/// Activate only callables containing a lazy result that directly retains static storage.
pub(super) fn has_static_reader(body: &[Spanned<Statement>], facts: &TypeCheckInfo) -> bool {
    any_spanned_expr_in_body(body, |expr, span| {
        let mut roots = BTreeSet::new();
        reader_sources(expr, span, facts, &mut roots);
        !roots.is_empty()
    })
}

/// Preserve the canonical deferred owner when a Callable's own body creates a static reader.
pub(super) fn value_has_static_reader(value: &Spanned<Expr>, facts: &TypeCheckInfo) -> bool {
    crate::ast_walk::any_spanned_expr_in_expr(value, |expr, span| {
        let mut roots = BTreeSet::new();
        reader_sources(expr, span, facts, &mut roots);
        !roots.is_empty()
    })
}

/// One candidate's syntax and immutable source identities, all borrowed from the current checked revision.
struct ReaderBody<'a> {
    callable: CallableSource<'a>,
    span: Span,
    owner: &'a CanonicalSymbolId,
    readers: BTreeMap<Span, BTreeSet<CanonicalSymbolId>>,
}

/// A checked source-only lifetime and its existing ownership-flow analysis. This transient projection belongs to
/// one revision and is released with its checked facts; shared handles never duplicate a collection or source AST.
#[derive(Debug)]
pub(in crate::typechecker) struct StaticReaderFlow {
    pub(super) graph: flow::Graph,
    pub(super) analysis: flow::SettledAnalysis,
}

/// A callee may poll an input environment whose implementation belongs to its caller. Aggregate fields and
/// opaque nominal values cannot establish empty deferred effects from the parameter's type alone.
fn deferred_input(ty: &crate::symbols::ResolvedType) -> bool {
    use crate::symbols::ResolvedType;
    ty.iterator_item_type().is_some()
        || match ty {
            ResolvedType::Function(..) => true,
            ResolvedType::Generic(name, members) => {
                incan_lang::lang::types::collections::from_str(name)
                    == Some(incan_lang::lang::types::collections::CollectionTypeId::Generator)
                    || members.iter().any(deferred_input)
            }
            ResolvedType::Tuple(members) => members.iter().any(deferred_input),
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => deferred_input(inner),
            _ => !incan_semantics_core::body_ir::native_value(
                &crate::typechecker::type_info::semantic_type_from_resolved(ty),
            ),
        }
}

/// Index implicit operators, property getters and display hooks from their settled semantic call headers. This
/// borrowed revision-local adjacency shares the explicit call graph; no syntax spelling invents a target.
fn implicit_calls(facts: &TypeCheckInfo) -> BTreeMap<Span, Option<&CanonicalSymbolId>> {
    let mut calls = BTreeMap::new();
    for span in facts
        .calls
        .resolved_operator_calls
        .keys()
        .chain(facts.expressions.computed_property_accesses.keys())
    {
        let target = facts
            .protocols
            .explicit_input_calls
            .get(span)
            .map(|call| &call.callee)
            .or_else(|| {
                facts.resolved_identity(*span).filter(|identity| {
                    matches!(
                        identity.kind,
                        SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Method
                    )
                })
            });
        calls.insert(*span, target);
    }
    for (span, target) in &facts.calls.source_display_methods {
        calls.insert(*span, Some(target));
    }
    calls
}

/// One reached callable's static effects and exact reverse call edges.
#[derive(Default)]
struct Effects {
    writes: BTreeSet<CanonicalSymbolId>,
    /// Lockable statics the body reads or writes, its callees included after closing.
    touches: BTreeSet<CanonicalSymbolId>,
    readers: BTreeSet<usize>,
    unknown: bool,
}

/// Close the reached source graph once; unknown calls conservatively affect all retained static roots. The map is
/// transient and is released immediately after the candidate graphs have been checked.
struct EffectGraph<'a> {
    checker: &'a TypeChecker,
    origin: SymbolOrigin,
    mutation: &'a flow::MutationEffects,
    implicit: &'a BTreeMap<Span, Option<&'a CanonicalSymbolId>>,
    program: &'a Program,
    roots: BTreeSet<CanonicalSymbolId>,
    slots: HashMap<Span, usize>,
    effects: Vec<Effects>,
    sites: BTreeMap<Span, Option<usize>>,
    direct: CallEffects,
    uncertain: BTreeSet<Span>,
    /// Lockable statics by declaration span, and the direct lockable references by evaluated span.
    lockable: (HashMap<Span, usize>, Vec<CanonicalSymbolId>),
    touched: CallEffects,
}

impl<'a> EffectGraph<'a> {
    /// Inventory each reached body once, including recursive callees. A preinserted slot closes recursion without
    /// treating an unfinished body as proof of purity.
    fn callable(&mut self, identity: &CanonicalSymbolId) -> Option<usize> {
        if identity.origin != self.origin {
            return None;
        }
        if let Some(slot) = self.slots.get(&identity.declaration_span) {
            return Some(*slot);
        }
        let body = self
            .checker
            .callable_source_body(self.program, identity.declaration_span)?;
        let slot = self.inventory(identity, body);
        let facts = &self.checker.type_info;
        let inputs = facts
            .declarations
            .function_bindings_by_span
            .get(&identity.declaration_span)
            .or_else(|| {
                facts
                    .declarations
                    .method_bindings_by_span
                    .get(&identity.declaration_span)
            });
        // A method is judged by its body, as a function is, unless an adopter of its trait can replace that body.
        let replaceable = identity.kind == SemanticSourceTargetKind::Method
            && self
                .checker
                .method_declared_by_trait(self.program, identity.declaration_span);
        if replaceable
            || inputs.is_some_and(|binding| binding.params.iter().any(|parameter| deferred_input(&parameter.ty)))
        {
            self.effects[slot].writes.extend(self.roots.iter().cloned());
            self.effects[slot].unknown = true;
        }
        Some(slot)
    }

    /// Inventory a borrowed source body once, including a deferred owner nested in an expression.
    fn inventory(&mut self, identity: &CanonicalSymbolId, body: &[Spanned<Statement>]) -> usize {
        if let Some(slot) = self.slots.get(&identity.declaration_span) {
            return *slot;
        }
        let slot = self.effects.len();
        self.slots.insert(identity.declaration_span, slot);
        self.effects.push(Effects::default());
        if let (Some(first), Some(last)) = (body.first(), body.last()) {
            let start = Span::new(first.span.start, first.span.start).with_expansion(first.span.expansion);
            let implicit = self.implicit;
            for (span, target) in implicit
                .range(start..)
                .take_while(|(span, _)| span.start < last.span.end)
                .filter(|(span, _)| span.end <= last.span.end)
            {
                self.reached_call(*span, *target, Some(slot));
            }
        }
        // One pass names every lockable static the body uses; the retained roots among them also record their writes.
        let mut collector = EffectCollector {
            info: &self.checker.type_info,
            origin: &identity.origin,
            statics: &self.lockable.0,
            effects: LocalEffects::default(),
        };
        collector.body(body);
        for effect in collector.effects.direct {
            let (Effect::Read(index) | Effect::Write(index, _)) = effect;
            let root = &self.lockable.1[index];
            self.effects[slot].touches.insert(root.clone());
            if let Effect::Write(_, span) = effect
                && self.roots.contains(root)
            {
                self.effects[slot].writes.insert(root.clone());
                self.direct.entry(span).or_default().insert(root.clone());
            }
        }
        any_spanned_expr_in_body(body, |expr, span| {
            self.expression(expr, span, Some(slot));
            false
        });
        slot
    }

    /// Resolve calls from checked identities, preserving builtin dispatch and static receiver writes.
    fn expression(&mut self, expr: &Expr, span: Span, owner: Option<usize>) {
        self.initialization_effects(span, owner);
        if let Some(identity) = super::static_reader_locks::lockable_reference(&self.checker.type_info, span) {
            self.touched.entry(span).or_default().insert(identity.clone());
            if let Some(owner) = owner {
                self.effects[owner].touches.insert(identity.clone());
            }
        }
        let facts = &self.checker.type_info;
        if let Some(target) = self.implicit.get(&span) {
            self.reached_call(span, *target, owner);
            return;
        }
        let target = match expr {
            Expr::Call(callee, _, _) => {
                if facts.resolved_builtin_call(span).is_some() {
                    self.builtin_effects(expr, span, owner);
                    return;
                }
                facts.resolved_identity(callee.span)
            }
            Expr::MethodCall(receiver, _, _, arguments) => {
                if builtins::retained_iterator_method(facts, span).is_some() {
                    for argument in arguments {
                        let (crate::ast::CallArg::Positional(value) | crate::ast::CallArg::Named(_, value)) = argument
                        else {
                            continue;
                        };
                        // A stored Callable value is invoked through its signature, like a function value.
                        let callback = facts
                            .expr_type(value.span)
                            .map(|ty| ty.stored_callable_signature().unwrap_or(ty));
                        if !matches!(callback, Some(crate::symbols::ResolvedType::Function(..))) {
                            continue;
                        }
                        if let Some(identity) = facts.resolved_identity(value.span)
                            && matches!(
                                identity.kind,
                                SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Method
                            )
                        {
                            let target = self.callable(identity);
                            self.sites.insert(span, target);
                            if let Some(owner) = owner {
                                if let Some(target) = target {
                                    self.effects[target].readers.insert(owner);
                                } else {
                                    self.effects[owner].writes.extend(self.roots.iter().cloned());
                                    self.effects[owner].unknown = true;
                                }
                            }
                        } else if !matches!(value.node, Expr::Closure(..)) {
                            self.sites.insert(span, None);
                            if let Some(owner) = owner {
                                self.effects[owner].writes.extend(self.roots.iter().cloned());
                                self.effects[owner].unknown = true;
                            }
                        }
                    }
                    return;
                }
                if let Some(writes) = builtins::builtin_place_method_writes(facts, span) {
                    self.builtin_effects(expr, span, owner);
                    if writes {
                        self.argument_write(receiver, span, owner);
                    }
                    return;
                }
                if facts.resolved_builtin_method_call(span).is_some() {
                    self.builtin_effects(expr, span, owner);
                    return;
                }
                facts.resolved_identity(span)
            }
            _ => return,
        };
        if let Some(target) = target {
            self.argument_writes(target, expr, span, owner);
        }
        self.reached_call(span, target, owner);
    }

    /// Join one settled source target to the same reverse effect edges used by explicit syntax. Unknown targets
    /// retain a possible write rather than becoming an empty effect.
    fn reached_call(&mut self, span: Span, target: Option<&CanonicalSymbolId>, owner: Option<usize>) {
        let target = target.and_then(|identity| self.callable(identity));
        self.sites.insert(span, target);
        if let Some(owner) = owner {
            match target {
                Some(target) => {
                    self.effects[target].readers.insert(owner);
                }
                None => {
                    self.effects[owner].writes.extend(self.roots.iter().cloned());
                    self.effects[owner].unknown = true;
                }
            }
        }
    }

    /// A first read of another module can execute its initializers. The guarded source's owner is initialized before
    /// acquisition, as in eager static loops; a different owner has no established empty effect at this boundary.
    fn initialization_effects(&mut self, span: Span, owner: Option<usize>) {
        let Some(identity) = self.checker.type_info.resolved_identity(span).filter(|identity| {
            identity.kind == SemanticSourceTargetKind::Static
                && (identity.origin != self.origin
                    || self.checker.type_info.expr_type(span).is_some_and(deferred_input))
        }) else {
            return;
        };
        let writes: BTreeSet<_> = self
            .roots
            .iter()
            .filter(|root| {
                root.origin != identity.origin || self.checker.type_info.expr_type(span).is_some_and(deferred_input)
            })
            .cloned()
            .collect();
        if writes.is_empty() {
            return;
        }
        self.direct.entry(span).or_default().extend(writes.iter().cloned());
        self.uncertain.insert(span);
        if let Some(owner) = owner {
            self.effects[owner].writes.extend(writes);
            self.effects[owner].unknown = true;
        }
    }

    /// A compiler-owned operation may still invoke a nominal value's formatting, comparison or copy hooks.
    /// Reuse the static-loop layout classifier; unbounded callbacks cannot prove a static reader safe.
    fn builtin_effects(&mut self, expr: &Expr, span: Span, owner: Option<usize>) {
        use incan_lang::lang::builtins::BuiltinFnId;
        let facts = &self.checker.type_info;
        if matches!(
            facts.resolved_builtin_call(span),
            Some(BuiltinFnId::Enumerate | BuiltinFnId::Zip | BuiltinFnId::IsInstance)
        ) {
            return;
        }
        let (receiver, args) = match expr {
            Expr::Call(_, _, args) => (None, args),
            Expr::MethodCall(receiver, _, _, args) => (Some(receiver.as_ref()), args),
            _ => return,
        };
        let values = receiver.into_iter().chain(args.iter().filter_map(|arg| match arg {
            crate::ast::CallArg::Positional(value) | crate::ast::CallArg::Named(_, value) => Some(value),
            _ => None,
        }));
        if values.into_iter().any(|value| {
            facts.expr_type(value.span).is_none_or(|ty| {
                !incan_semantics_core::body_ir::native_value(
                    &crate::typechecker::type_info::semantic_type_from_resolved(ty),
                )
            })
        }) {
            self.sites.insert(span, None);
            if let Some(owner) = owner {
                self.effects[owner].writes.extend(self.roots.iter().cloned());
                self.effects[owner].unknown = true;
            }
        }
    }

    /// Project settled caller-visible parameter effects onto static argument places, including named arguments.
    /// Known empty effects are distinct from an unknown callee; no mutable input is assumed pure by its spelling.
    fn argument_writes(&mut self, target: &CanonicalSymbolId, expr: &Expr, span: Span, owner: Option<usize>) {
        let facts = &self.checker.type_info;
        let binding = facts
            .declarations
            .function_bindings_by_span
            .get(&target.declaration_span)
            .or_else(|| facts.declarations.method_bindings_by_span.get(&target.declaration_span));
        let Some(binding) = binding else { return };
        let args = match expr {
            Expr::Call(_, _, args) | Expr::MethodCall(_, _, _, args) => args,
            _ => return,
        };
        let known = self.mutation.bodies_checked.contains(target);
        let mut positional = 0;
        for arg in args {
            let (parameter, value) = match arg {
                crate::ast::CallArg::Positional(value) => {
                    let parameter = binding.params.get(positional);
                    positional += 1;
                    (parameter, value)
                }
                crate::ast::CallArg::Named(name, value) => (
                    binding.params.iter().find(|p| p.name.as_ref() == Some(&name.node)),
                    value,
                ),
                _ => continue,
            };
            if let Some(parameter) = parameter
                && parameter.is_mut
                && (!known
                    || parameter
                        .name
                        .as_ref()
                        .is_some_and(|name| self.mutation.changed.contains(&(target.clone(), name.clone()))))
            {
                self.argument_write(value, span, owner);
            }
        }
        if let Expr::MethodCall(receiver, _, _, _) = expr
            && facts.method_call_takes_mutable_receiver(span)
        {
            self.argument_write(receiver, span, owner);
        }
    }

    /// Attribute a caller-visible write to the original static root, borrowing only the checked place metadata.
    fn argument_write(&mut self, value: &Spanned<Expr>, span: Span, owner: Option<usize>) {
        let mut writes = BTreeSet::new();
        source_place(value, &self.checker.type_info, &mut writes);
        self.direct.entry(span).or_default().extend(writes.iter().cloned());
        if let Some(owner) = owner {
            self.effects[owner].writes.extend(writes);
        }
    }

    /// Close writes, lockable accesses and unknown effects over every reached caller.
    fn close(mut self) -> (CallEffects, BTreeSet<Span>, StaticTouches) {
        self.propagate(|effect| &mut effect.writes);
        self.propagate(|effect| &mut effect.touches);
        let mut unknown: VecDeque<_> = self
            .effects
            .iter()
            .enumerate()
            .filter_map(|(slot, effect)| effect.unknown.then_some(slot))
            .collect();
        while let Some(slot) = unknown.pop_front() {
            for reader in self.effects[slot].readers.iter().copied().collect::<Vec<_>>() {
                if !self.effects[reader].unknown {
                    self.effects[reader].unknown = true;
                    unknown.push_back(reader);
                }
            }
        }
        let mut unknown_sites: BTreeSet<_> = self
            .sites
            .iter()
            .filter_map(|(span, slot)| slot.is_none_or(|slot| self.effects[slot].unknown).then_some(*span))
            .collect();
        unknown_sites.extend(self.uncertain);
        let mut touches = StaticTouches {
            calls: self.touched,
            lockable: self.lockable.1.into_iter().collect(),
            ..StaticTouches::default()
        };
        for (span, slot) in &self.sites {
            if let Some(slot) = slot {
                touches
                    .calls
                    .entry(*span)
                    .or_default()
                    .extend(self.effects[*slot].touches.iter().cloned());
            }
        }
        touches.lockable.extend(touches.calls.values().flatten().cloned());
        let mut calls: CallEffects = self
            .sites
            .into_iter()
            .map(|(span, slot)| {
                let writes = slot.map_or_else(|| self.roots.clone(), |slot| self.effects[slot].writes.clone());
                (span, writes)
            })
            .collect();
        for (span, writes) in self.direct {
            calls.entry(span).or_default().extend(writes);
        }
        (calls, unknown_sites, touches)
    }

    /// Propagate each changed (callable, static) fact of one kind to its readers once, including recursive components.
    fn propagate(&mut self, facts: fn(&mut Effects) -> &mut BTreeSet<CanonicalSymbolId>) {
        let mut queue: VecDeque<_> = self
            .effects
            .iter_mut()
            .enumerate()
            .flat_map(|(slot, effect)| {
                facts(effect)
                    .iter()
                    .cloned()
                    .map(move |root| (slot, root))
                    .collect::<Vec<_>>()
            })
            .collect();
        while let Some((slot, root)) = queue.pop_front() {
            for reader in self.effects[slot].readers.iter().copied().collect::<Vec<_>>() {
                if facts(&mut self.effects[reader]).insert(root.clone()) {
                    queue.push_back((reader, root.clone()));
                }
            }
        }
    }
}

impl TypeChecker {
    /// Check static readers after callable settlement, using the same CFG, loan liveness and diagnostics as local
    /// lazy readers. Native lowering never substitutes an implicit snapshot for a refused source relationship.
    pub(in crate::typechecker) fn validate_static_readers(
        &mut self,
        program: &Program,
        mutation: &flow::MutationEffects,
    ) {
        self.type_info.protocols.static_reader_flows.clear();
        let mut deferred = Vec::new();
        crate::ast_walk::any_spanned_expr_in_program(program, |expr, span| {
            if let Expr::Closure(parameters, body) = expr
                && let Some(binding) = self.type_info.declarations.function_bindings_by_span.get(&span)
                && let Some(owner) = &binding.identity
                && crate::closure_body::is_closure(owner)
            {
                deferred.push((
                    span,
                    owner,
                    crate::closure_body::source_function(&owner.declaration_name, parameters, body),
                ));
            }
            false
        });
        let mut candidates = Vec::new();
        for declaration in &program.declarations {
            if let Declaration::Function(function) = &declaration.node
                && let Some(binding) = self
                    .type_info
                    .declarations
                    .function_bindings_by_span
                    .get(&declaration.span)
                && let Some(owner) = binding.identity.as_ref()
            {
                retain_candidate(
                    CallableSource::Function(function),
                    declaration.span,
                    owner,
                    &self.type_info,
                    &mut candidates,
                );
            }
            for method in crate::typechecker::canonical_nodes::nominal_methods(&declaration.node) {
                if let Some(binding) = self.type_info.declarations.method_bindings_by_span.get(&method.span)
                    && let Some(owner) = binding.identity.as_ref()
                {
                    retain_candidate(
                        CallableSource::Method(&method.node),
                        method.span,
                        owner,
                        &self.type_info,
                        &mut candidates,
                    );
                }
            }
        }
        for (span, owner, function) in &deferred {
            retain_candidate(
                CallableSource::Function(function),
                *span,
                owner,
                &self.type_info,
                &mut candidates,
            );
        }
        if candidates.is_empty() {
            return;
        }
        let implicit = implicit_calls(&self.type_info);
        let mut effects = EffectGraph {
            checker: self,
            origin: self.symbols.declaration_origin(),
            mutation,
            implicit: &implicit,
            program,
            roots: candidates
                .iter()
                .flat_map(|candidate| candidate.readers.values())
                .flat_map(|roots| roots.iter().cloned())
                .collect(),
            slots: HashMap::new(),
            effects: Vec::new(),
            sites: BTreeMap::new(),
            direct: BTreeMap::new(),
            uncertain: BTreeSet::new(),
            lockable: super::static_reader_locks::lockable_statics(&self.type_info, program),
            touched: BTreeMap::new(),
        };
        // A retained local root always records its writes, whatever its initializer.
        for root in effects.roots.iter().filter(|root| root.origin == effects.origin) {
            if !effects.lockable.0.contains_key(&root.declaration_span) {
                effects
                    .lockable
                    .0
                    .insert(root.declaration_span, effects.lockable.1.len());
                effects.lockable.1.push(root.clone());
            }
        }
        for candidate in &candidates {
            effects.inventory(candidate.owner, candidate.callable.body());
        }
        let (calls, unknown, mut touches) = effects.close();
        let (deferred, deferred_touches) = deferred_effects(&candidates, &self.type_info, [&calls, &touches.calls]);
        touches.deferred = deferred_touches;
        let mut errors = Vec::new();
        let mut retained = Vec::new();
        for candidate in candidates {
            match checked_reader_flow(self, &candidate, &calls, &deferred, &unknown, &touches) {
                Ok(flow) => retained.push((candidate.owner.clone(), std::sync::Arc::new(flow))),
                Err(conflicts) => errors.extend(conflicts),
            }
        }
        self.type_info.protocols.static_reader_flows.extend(retained);
        self.errors.extend(errors);
    }
}

/// Keep only a source lifetime whose diagnostics are clear. Its storage endpoints are useful independently of the
/// executable input contract, which remains owned by the original complete input-flow projection.
fn checked_reader_flow(
    checker: &TypeChecker,
    candidate: &ReaderBody<'_>,
    calls: &CallEffects,
    deferred: &CallEffects,
    unknown: &BTreeSet<Span>,
    touches: &StaticTouches,
) -> Result<StaticReaderFlow, Vec<CompileError>> {
    let graph = source::build_static_reader_graph(
        checker,
        candidate.callable,
        candidate.span,
        candidate.owner,
        calls,
        deferred,
        touches,
    )
    .map_err(|stop| vec![unproven(candidate, stop.span, &stop.reason)])?;
    let analysis = flow::analyze(&graph).map_err(|fault| vec![unproven(candidate, candidate.span, fault.0)])?;
    let mut conflicts: Vec<_> = report::conflicts(&graph, &analysis, &checker.type_info)
        .into_iter()
        .map(|error| {
            if unknown.contains(&error.span) {
                unproven(candidate, error.span, &unseen_effects(checker, error.span))
            } else {
                error
            }
        })
        .collect();
    if conflicts.is_empty() {
        conflicts = super::static_reader_locks::lock_conflicts(
            &graph,
            &analysis,
            candidate.callable.body(),
            &checker.type_info,
            &touches.lockable,
        );
    }
    if conflicts.is_empty() {
        Ok(StaticReaderFlow { graph, analysis })
    } else {
        Err(conflicts)
    }
}

/// Retain possible work for every lazy expression in a candidate frame, including a generator whose own source is
/// independent. The existing retained loan ancestry carries this environment to its actual poll position. One walk of
/// each candidate body answers both maps: the writes of `maps[0]` and the static touches of `maps[1]`.
fn deferred_effects(
    candidates: &[ReaderBody<'_>],
    facts: &TypeCheckInfo,
    maps: [&CallEffects; 2],
) -> (CallEffects, CallEffects) {
    let mut deferred = [BTreeMap::new(), BTreeMap::new()];
    for candidate in candidates {
        any_spanned_expr_in_body(candidate.callable.body(), |expr, span| {
            let lazy = matches!(expr, Expr::Generator(_) | Expr::Closure(..))
                || builtins::retained_iterator_method(facts, span)
                    .is_some_and(|method| !incan_lang::lang::surface::iterator_methods::is_terminal(method))
                || matches!(expr, Expr::Call(..))
                    && facts.expr_type(span).is_some_and(|ty| {
                        ty.iterator_item_type().is_some()
                            || matches!(ty, crate::symbols::ResolvedType::Generic(name, _)
                        if incan_lang::lang::types::collections::from_str(name)
                            == Some(incan_lang::lang::types::collections::CollectionTypeId::Generator))
                    });
            if lazy {
                for (calls, deferred) in maps.iter().zip(&mut deferred) {
                    let effects = calls
                        .range(span..)
                        .take_while(|(site, _)| site.start < span.end)
                        .filter(|(site, _)| deferred_work(expr, span, **site, facts))
                        .flat_map(|(_, effects)| effects.iter().cloned())
                        .collect();
                    deferred.insert(span, effects);
                }
            }
            false
        });
    }
    let [writes, touches] = deferred;
    (writes, touches)
}

/// A generator evaluates its first source eagerly; only its element, filters and later sources execute on polls.
pub(super) fn generator_work(generator: &crate::ast::GeneratorExpr) -> impl Iterator<Item = &Spanned<Expr>> {
    std::iter::once(&generator.expr).chain(generator.clauses.iter().skip(1).map(|clause| match clause {
        crate::ast::ComprehensionClause::For { iter, .. } => iter,
        crate::ast::ComprehensionClause::If(condition) => condition,
    }))
}

/// Separate deferred callbacks from eager source and count-argument evaluation without changing syntax spans.
fn deferred_work(expr: &Expr, span: Span, site: Span, facts: &TypeCheckInfo) -> bool {
    let contains = |region: Span| region.start <= site.start && site.end <= region.end;
    match expr {
        Expr::Generator(generator) => generator_work(generator).any(|value| contains(value.span)),
        Expr::MethodCall(_, _, _, arguments) => {
            site == span
                || arguments.iter().any(|arg| {
                    matches!(arg, crate::ast::CallArg::Positional(value) | crate::ast::CallArg::Named(_, value)
                if matches!(facts.expr_type(value.span), Some(crate::symbols::ResolvedType::Function(..)))
                    && contains(value.span))
                })
        }
        _ => contains(span),
    }
}

/// Index the exact reader positions within one callable while borrowing its syntax and canonical owner.
fn retain_candidate<'a>(
    callable: CallableSource<'a>,
    span: Span,
    owner: &'a CanonicalSymbolId,
    facts: &TypeCheckInfo,
    out: &mut Vec<ReaderBody<'a>>,
) {
    let mut readers = BTreeMap::new();
    any_spanned_expr_in_body(callable.body(), |expr, span| {
        let mut roots = BTreeSet::new();
        reader_sources(expr, span, facts, &mut roots);
        if !roots.is_empty() {
            readers.insert(span, roots);
        }
        false
    });
    if !readers.is_empty() {
        out.push(ReaderBody {
            callable,
            span,
            owner,
            readers,
        });
    }
}

/// Why a call at `span` may write the reader's static: the checker cannot see the body it runs, such as a trait
/// method an adopter can replace, a Callable value, or another module's initializer. The callee is named when the call
/// resolves to one.
fn unseen_effects(checker: &TypeChecker, span: Span) -> String {
    match checker.type_info.resolved_identity(span) {
        Some(callee) => format!(
            "the checker cannot see what `{}` does to static storage here",
            callee.declaration_name
        ),
        None => "the checker cannot see what this call does to static storage".to_owned(),
    }
}

/// Name the reader and static even when a missing source fact prevents CFG admission.
fn unproven(candidate: &ReaderBody<'_>, stop: Span, reason: &str) -> CompileError {
    let names = candidate
        .readers
        .values()
        .flatten()
        .map(|root| root.declaration_name.as_str())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(", ");
    CompileError::type_error(
        format!("cannot prove the generator is finished reading `{names}`: {reason}"),
        stop,
    )
    .with_stable_code("INCAN-T0001")
    .with_related_span(candidate.span, "the generator must finish inside this function")
    .with_hint(format!(
        "Use an explicit `{names}.clone()` snapshot as the generator's source"
    ))
}

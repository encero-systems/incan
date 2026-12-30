//! Access projection for builtin carriers, checked enum payloads and statement `match` arms. A stored scrutinee is
//! consumed under its checked Copy or move semantics; guards evaluate after their arm's bindings and before its body.

use std::collections::{BTreeMap, BTreeSet};

use incan_lang::lang::surface::constructors::{self, ConstructorId};
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};

use super::retained_results::RetainedResult;
use super::{Access, Builder, Event, LoanId, Path, Place, Projection, Root, Unavailable};
use crate::ast::{
    BindingKind, CallArg, Expr, ListEntry, Literal, MatchArm, MatchBody, Pattern, PatternArg, Span, Spanned,
    TupleUnpackStmt,
};
use crate::symbols::ResolvedType;

/// Frontiers after a pattern succeeds and fails, plus any aliases scoped to the successful branch.
pub(super) type ConditionEdges = (Vec<usize>, Vec<usize>, Vec<CanonicalSymbolId>);

/// How a continuing match arm supplies its selected result.
#[derive(Clone, Copy)]
pub(super) enum MatchUse<'a> {
    /// Only the arm's effects are observed.
    Statement,
    /// The classified payload is transferred to the destination.
    Bind(&'a CanonicalSymbolId),
    /// The classified payload is read through the subject's loan and copied to the destination.
    Copy(&'a CanonicalSymbolId),
    /// Each selected result transfers or copies into its checked storage type.
    Store(&'a ResolvedType),
}

/// One evaluation of a pattern's subject and the dependencies any selected payload retains.
struct PatternSource {
    place: Option<Path>,
    loans: Vec<LoanId>,
    in_place: bool,
}

/// Scoped aliases and moves whose arm has to pass a guard before taking the payload.
#[derive(Default)]
struct PatternArm {
    aliases: Vec<CanonicalSymbolId>,
    dependents: BTreeMap<CanonicalSymbolId, Vec<LoanId>>,
    guarded: bool,
    guarded_reads: Vec<(Span, Path)>,
}

/// A checked match subject retains exactly one source route for every arm.
enum MatchSource {
    Ordinary(PatternSource),
    View(Path, usize),
    Aggregate(Path, usize),
    Native(Vec<LoanId>, usize),
    Independent,
}

/// A local still holding a carried call: the payload carrying its view, and how many loops enclose its binding.
#[derive(Debug, Clone, Copy)]
pub(super) struct BoundCarrier {
    pub(super) payload: usize,
    pub(super) loop_depth: usize,
    pub(super) stores_reference: bool,
}

/// The carrier bookkeeping at a branch point: the locals still holding a carried call, each with its alias, and the
/// locals whose view was already taken out. Each branch starts from it, and the paths that continue join after.
#[derive(Clone)]
pub(super) struct CarrierState {
    bound: BTreeMap<CanonicalSymbolId, (BoundCarrier, Path)>,
    taken: BTreeSet<CanonicalSymbolId>,
}

impl Builder<'_> {
    /// Evaluate a pattern condition on both paths and initialize bindings only on the successful path.
    pub(super) fn pattern_condition(
        &mut self,
        pattern: &Spanned<Pattern>,
        value: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<ConditionEdges, Unavailable> {
        if let Some(edges) = self.dictionary_condition(pattern, value, incoming.clone())? {
            return Ok(edges);
        }
        let (unmatched, source) = self.match_source(value, incoming, true)?;
        if !self.prospective
            && matches!(&source, MatchSource::Ordinary(source) if source.loans.is_empty() && !source.in_place)
        {
            self.require_source_profile(Unavailable {
                span: pattern.span,
                reason: "pattern condition dependency".into(),
            })?;
        }
        let mut arm = PatternArm::default();
        let matched = self.match_arm_pattern(pattern, &source, &mut arm, unmatched.clone())?;
        Ok((matched, unmatched, arm.aliases))
    }

    /// Existing executable loan proofs may follow a subject whose storage already carries checked dependencies.
    fn pattern_subject_retains_loans(&mut self, value: &Spanned<Expr>) -> Result<bool, Unavailable> {
        if self.graph.dependent_locals.is_empty() {
            return Ok(false);
        }
        Ok(self
            .optional_place(value)?
            .is_some_and(|place| !self.graph.stored_dependencies(&place.place).is_empty()))
    }

    /// Read the checked subject once and preserve the dependencies held by its storage or returned value.
    fn pattern_source(
        &mut self,
        value: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, PatternSource), Unavailable> {
        let in_place = self.checker.type_info.match_scrutinee_is_changed_in_place(value.span)
            && self
                .checker
                .type_info
                .expr_type(value.span)
                .is_some_and(|ty| ty.union_members().is_none());
        let place = self.optional_place(value)?;
        let RetainedResult { incoming, loans } = if let Some(place) = &place {
            let loans = self.graph.stored_dependencies(&place.place).to_vec();
            let incoming = self.access_place_expression(value, place.clone(), incoming, Access::Read)?;
            RetainedResult { incoming, loans }
        } else {
            self.evaluate_input_value(value, incoming, false)?
        };
        Ok((incoming, PatternSource { place, loans, in_place }))
    }

    /// Use checked pattern shapes to read the selected storage and initialize each name with its source dependencies.
    /// In-place writes use the checker's recorded scrutinee permission, and record a loan of the selected projection.
    fn project_pattern(
        &mut self,
        pattern: &Spanned<Pattern>,
        source: PatternProjection<'_>,
        fresh: bool,
        arm: &mut PatternArm,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        match &pattern.node {
            Pattern::Wildcard | Pattern::Literal(_) => Ok(incoming),
            Pattern::Binding(name) | Pattern::MutBinding(name) => {
                self.project_pattern_binding(pattern, name, &source, fresh, arm, incoming)
            }
            Pattern::Group(inner) => self.project_pattern(inner, source, fresh, arm, incoming),
            Pattern::Tuple(elements) => elements
                .iter()
                .enumerate()
                .try_fold(incoming, |incoming, (index, item)| {
                    let part = source.projected(Projection::TupleSlot(index));
                    self.project_pattern(item, part, fresh, arm, incoming)
                }),
            Pattern::Constructor(constructor, arguments) => {
                arguments
                    .iter()
                    .enumerate()
                    .try_fold(incoming, |incoming, (index, argument)| {
                        let (projection, item) = match argument {
                            PatternArg::Positional(item) => (Projection::TupleSlot(index), item),
                            PatternArg::Named(name, item) => {
                                let field = self
                                    .checker
                                    .type_info
                                    .pattern_field_projection(constructor.span, name)
                                    .ok_or(Unavailable {
                                        span: name.span,
                                        reason: "pattern field lacks checked stored identity".into(),
                                    })?;
                                (field, item)
                            }
                        };
                        self.project_pattern(item, source.projected(projection), fresh, arm, incoming)
                    })
            }
            Pattern::Or(items) => {
                let mut outgoing = Vec::new();
                let aliases = arm.aliases.len();
                for item in items {
                    outgoing.extend(self.project_pattern(item, source.clone(), fresh, arm, incoming.clone())?);
                    if arm.aliases.len() != aliases {
                        // Distinct successful alternatives can name different writable places. A scoped alias
                        // requires one exact place even though the checker gives the alternatives one name.
                        return Err(Unavailable {
                            span: pattern.span,
                            reason: "writable pattern alternatives need an exact shared projection".into(),
                        });
                    }
                }
                Ok(outgoing)
            }
        }
    }

    /// Register the checked name, read its slot, and retain its inherited dependencies through its last use.
    fn project_pattern_binding(
        &mut self,
        pattern: &Spanned<Pattern>,
        name: &str,
        source: &PatternProjection<'_>,
        fresh: bool,
        arm: &mut PatternArm,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let binding = self
            .checker
            .type_info
            .resolved_write_identity(pattern.span, name)
            .cloned()
            .ok_or(Unavailable {
                span: pattern.span,
                reason: "missing checked match binding".into(),
            })?;
        let Some(place) = &source.place else {
            incoming = self.initialize_pattern_binding(&binding, pattern.span, fresh, incoming)?;
            Self::stage_pattern_dependencies(arm, binding, source.loans, pattern.span)?;
            return Ok(incoming);
        };
        let binding_span = binding.declaration_span;
        incoming = self.event(
            incoming,
            Event::Access {
                place: place.place.clone(),
                access: Access::Read,
                through: place.through,
            },
            binding_span,
        );
        if source.in_place && self.binding_is_writable(pattern.span, name) {
            let loan = self.call_loan(place.clone(), true, true, pattern.span);
            let path = Path {
                place: place.place.clone(),
                through: Some(loan),
            };
            self.view_arm_binding(name, pattern.span, &path)?;
            arm.aliases.push(binding);
            return Ok(self.event(incoming, Event::Borrow(loan), pattern.span));
        }
        incoming = self.initialize_pattern_binding(&binding, pattern.span, fresh, incoming)?;
        let ty = self.checker.type_info.expr_type(pattern.span).ok_or(Unavailable {
            span: pattern.span,
            reason: "pattern binding has no checked type".into(),
        })?;
        if !source.in_place && (matches!(ty, ResolvedType::RefMut(_)) || !self.source_can_copy(ty)) {
            if arm.guarded {
                arm.guarded_reads.push((binding_span, place.clone()));
            } else {
                self.graph.pattern_reads.insert(incoming[0], binding_span);
            }
        }
        let mut loans = source.loans.to_vec();
        loans.extend(place.through);
        if source.loans.is_empty() && place.through.is_some() {
            self.pattern_read_dependencies.insert(binding.clone());
        }
        Self::stage_pattern_dependencies(arm, binding, &loans, pattern.span)?;
        self.store_held_path(name, pattern.span, &place.place, incoming)
    }

    /// Alternate writes of one checked binding can carry the same subject loans. Different loans would require a
    /// path-dependent binding, so the graph leaves that shape unresolved.
    fn stage_pattern_dependencies(
        arm: &mut PatternArm,
        binding: CanonicalSymbolId,
        loans: &[LoanId],
        span: Span,
    ) -> Result<(), Unavailable> {
        if loans.is_empty() {
            return Ok(());
        }
        if let Some(previous) = arm.dependents.get(&binding) {
            if previous != loans {
                return Err(Unavailable {
                    span,
                    reason: "pattern binding has incompatible source dependencies".into(),
                });
            }
        } else {
            arm.dependents.insert(binding, loans.to_vec());
        }
        Ok(())
    }

    /// Give each arm binding its own dependent loans after its alternatives join and before its guard reads it.
    fn bind_pattern_dependencies(
        &mut self,
        arm: &mut PatternArm,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        for (binding, parents) in std::mem::take(&mut arm.dependents) {
            let result = self.carry_result(parents, binding.declaration_span, incoming)?;
            self.graph.dependent_locals.insert(binding, result.loans);
            incoming = result.incoming;
        }
        Ok(incoming)
    }

    /// Keep a move that the settled guarded pattern takes on its successful path only.
    fn after_pattern_guard(&mut self, arm: &mut PatternArm, mut incoming: Vec<usize>) -> Vec<usize> {
        for (span, place) in arm.guarded_reads.drain(..) {
            incoming = self.event(
                incoming,
                Event::Access {
                    place: place.place,
                    access: Access::Read,
                    through: place.through,
                },
                span,
            );
            self.graph.pattern_reads.insert(incoming[0], span);
        }
        incoming
    }

    /// Read the pattern declaration's checked permission rather than deriving access from its syntax.
    fn binding_is_writable(&self, span: Span, name: &str) -> bool {
        self.checker
            .type_info
            .resolved_write_identity(span, name)
            .and_then(|identity| self.locals.get(identity))
            .is_some_and(|permission| permission.writable)
    }

    /// The carrier bookkeeping as it stands, for a branch point.
    pub(super) fn carrier_state(&self) -> CarrierState {
        CarrierState {
            bound: self
                .carriers
                .iter()
                .filter_map(|(identity, carrier)| {
                    Some((identity.clone(), (*carrier, self.aliases.get(identity)?.clone())))
                })
                .collect(),
            taken: self.taken_carriers.clone(),
        }
    }

    /// Start a branch from `state`: carriers bound in an earlier branch are dropped, and those it took out return.
    pub(super) fn restore_carrier_state(&mut self, state: &CarrierState) {
        let stale: Vec<CanonicalSymbolId> = self
            .carriers
            .keys()
            .chain(&self.taken_carriers)
            .filter(|identity| !state.bound.contains_key(*identity))
            .cloned()
            .collect();
        for identity in stale {
            self.aliases.remove(&identity);
        }
        self.carriers.clear();
        for (identity, (carrier, path)) in &state.bound {
            self.carriers.insert(identity.clone(), *carrier);
            self.aliases.insert(identity.clone(), path.clone());
        }
        self.taken_carriers = state.taken.clone();
    }

    /// Join the branches that continue: a local whose view any of them took out is taken after the join, and the
    /// others stay bound. With no continuing branch, the code after is unreachable and keeps the entry state.
    pub(super) fn join_carrier_states(&mut self, entry: &CarrierState, ends: &[CarrierState]) {
        if ends.is_empty() {
            self.restore_carrier_state(entry);
            return;
        }
        let taken: BTreeSet<CanonicalSymbolId> = ends.iter().flat_map(|state| state.taken.iter().cloned()).collect();
        let mut bound = BTreeMap::new();
        for state in ends {
            for (identity, carrier) in &state.bound {
                if !taken.contains(identity) {
                    bound.entry(identity.clone()).or_insert_with(|| carrier.clone());
                }
            }
        }
        self.restore_carrier_state(&CarrierState { bound, taken });
    }

    /// The builtin carrier construction a value applies, through the shared admission definition.
    fn carrier_value<'a>(&self, value: &'a Spanned<Expr>) -> Option<(ConstructorId, &'a [CallArg])> {
        super::super::builtins::carrier_construction(&self.checker.type_info, value)
    }

    /// A builtin carrier wraps one payload in fresh storage, by the rule of every construction that takes a value: a
    /// fresh or Copy payload is evaluated, an owned place moves, and a borrowed or indexed place is copied field-wise
    /// into the payload slot, as a tuple or list element is.
    pub(super) fn carrier_construction(
        &mut self,
        variant: ConstructorId,
        arguments: &[CallArg],
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let [CallArg::Positional(payload)] = arguments else {
            return Err(Unavailable {
                span,
                reason: "carrier construction needs one positional payload".into(),
            });
        };
        let slot = usize::from(variant == ConstructorId::Err);
        let member = match self.checker.type_info.expr_type(span) {
            Some(ResolvedType::Generic(_, members)) => members.get(slot),
            _ => None,
        };
        // An owned payload moves, as before; only a place that cannot be moved out is copied into the slot.
        let copied = !self.fresh_or_copy_field(payload)
            && self.optional_place(payload)?.is_some_and(|path| {
                path.through.is_some()
                    || self.borrowed_inputs.contains(&path.place.root)
                    || path
                        .place
                        .projection
                        .iter()
                        .any(|projection| matches!(projection, Projection::Element(_)))
            });
        let Some(member) = member.filter(|_| copied) else {
            return self.expression(payload, incoming, true);
        };
        if let Some(plan) =
            self.classify_value_use(payload, super::value_uses::ValueUseContext::AggregateElement(member))?
        {
            return self.apply_value_use(payload, plan, incoming);
        }
        self.stored_value(payload, member, incoming)
    }

    /// A statement `match` evaluates its scrutinee once. Every arm starts from that evaluation and binds its payload
    /// as a fresh owner, and the arms that continue join after the match. A guard evaluates with that arm's binding;
    /// its false path continues to the next arm without retaining the binding. Source carried views alias their
    /// caller place; native carriers retain their physical payload and every signature-proven owner dependency.
    pub(super) fn match_statement(
        &mut self,
        scrutinee: &Spanned<Expr>,
        arms: &[Spanned<MatchArm>],
        usage: MatchUse<'_>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        if let Some(outgoing) = self.dictionary_match(scrutinee, arms, usage, incoming.clone())? {
            return Ok(outgoing);
        }
        // A copied payload reads its subject through the declaration's loan, and its one arm reads the payload at
        // once, so the binding needs no loan of its own.
        let (evaluated, subject) = if matches!(usage, MatchUse::Copy(_)) {
            (self.expression(scrutinee, incoming, false)?, MatchSource::Independent)
        } else {
            self.match_source(scrutinee, incoming, false)?
        };
        let mut outgoing = Vec::new();
        let mut remaining = evaluated;
        // Each arm starts from the carriers as the scrutinee left them; the arms that continue join after the match.
        let entry = self.carrier_state();
        let mut ends = Vec::new();
        for arm in arms {
            self.restore_carrier_state(&entry);
            let mut pattern_arm = PatternArm {
                guarded: arm.node.guard.is_some(),
                ..PatternArm::default()
            };
            let arm_input = self.match_arm_pattern(&arm.node.pattern, &subject, &mut pattern_arm, remaining.clone())?;
            if let MatchUse::Bind(payload) | MatchUse::Copy(payload) = usage {
                self.constrained.insert(Root::Binding(payload.clone()));
            }
            let arm_input = if let Some(guard) = &arm.node.guard {
                let guarded = self.expression(guard, arm_input, false)?;
                remaining.extend_from_slice(&guarded);
                guarded
            } else {
                arm_input
            };
            let arm_input = self.after_pattern_guard(&mut pattern_arm, arm_input);
            let continuing = self.match_arm_body(arm, usage, arm_input)?;
            self.leave_pattern_bindings(&pattern_arm.aliases);
            if !continuing.is_empty() {
                ends.push(self.carrier_state());
            }
            outgoing.extend(continuing);
        }
        self.join_carrier_states(&entry, &ends);
        Ok(outgoing)
    }

    /// Project the selected arm into the checked destination, or evaluate only its effects in statement position.
    pub(super) fn match_arm_body(
        &mut self,
        arm: &Spanned<MatchArm>,
        usage: MatchUse<'_>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        match (&arm.node.body, usage) {
            (MatchBody::Expr(value), MatchUse::Store(destination)) => self.stored_value(value, destination, incoming),
            (MatchBody::Expr(value), MatchUse::Bind(payload)) => self.expression(
                value,
                incoming,
                self.checker.type_info.resolved_identity(value.span) == Some(payload),
            ),
            (MatchBody::Expr(value), MatchUse::Statement | MatchUse::Copy(_)) => {
                self.expression(value, incoming, false)
            }
            (MatchBody::Block(body), _) => {
                let continuing = self.block(body, incoming)?;
                if matches!(usage, MatchUse::Bind(_) | MatchUse::Copy(_)) && !continuing.is_empty() {
                    return Err(Unavailable {
                        span: arm.span,
                        reason: "classified match fallback arm does not terminate".into(),
                    });
                }
                Ok(continuing)
            }
        }
    }

    /// Evaluate the subject and select its checked storage, view, or physical carrier once for all arms.
    fn match_source(
        &mut self,
        scrutinee: &Spanned<Expr>,
        incoming: Vec<usize>,
        condition: bool,
    ) -> Result<(Vec<usize>, MatchSource), Unavailable> {
        if let Some(relation) = self.call_relation(scrutinee)? {
            if let Some(payload) = relation.carried {
                let (evaluated, path) = self.evaluate_view_call(scrutinee, relation, incoming)?;
                return Ok((evaluated, MatchSource::View(path, payload)));
            }
            if let Some(&payload) = relation.component.first() {
                let (evaluated, path) = self.evaluate_view_call(scrutinee, relation, incoming)?;
                return Ok((evaluated, MatchSource::Aggregate(path, payload)));
            }
        }
        if let Some((identity, carrier)) = self.bound_carrier(scrutinee) {
            let (evaluated, path) = self.take_bound_view(scrutinee, identity, incoming)?;
            let source = if carrier.stores_reference {
                MatchSource::Aggregate(path, carrier.payload)
            } else {
                MatchSource::View(path, carrier.payload)
            };
            return Ok((evaluated, source));
        }
        if self.is_taken_carrier(scrutinee) {
            return Err(super::taken_carrier(scrutinee.span));
        }
        if let Some(relation) = self.native_result_relation(scrutinee)?
            && let Some(payload) = relation.carried_payload()
        {
            let (evaluated, loans) = self.evaluate_native_result(scrutinee, &relation, incoming)?;
            return Ok((evaluated, MatchSource::Native(loans, payload)));
        }
        if condition
            || self.prospective
            || self
                .checker
                .type_info
                .match_scrutinee_is_changed_in_place(scrutinee.span)
            || self.pattern_subject_retains_loans(scrutinee)?
        {
            let (evaluated, source) = self.pattern_source(scrutinee, incoming)?;
            return Ok((evaluated, MatchSource::Ordinary(source)));
        }
        Ok((
            self.owned_match_scrutinee(scrutinee, incoming)?,
            MatchSource::Independent,
        ))
    }

    /// Initialize one arm using the subject's checked route. Existing physical references and place aliases share
    /// the same checked binding identities as newly projected ordinary payloads.
    fn match_arm_pattern(
        &mut self,
        pattern: &Spanned<Pattern>,
        subject: &MatchSource,
        arm: &mut PatternArm,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let fresh = !self.loops.is_empty();
        match subject {
            MatchSource::Ordinary(source) => {
                let incoming = self.project_pattern(pattern, source.projection(), fresh, arm, incoming)?;
                self.bind_pattern_dependencies(arm, incoming)
            }
            MatchSource::Independent => self.arm_binding(pattern, true, fresh, incoming),
            MatchSource::View(path, payload) => {
                if let Some((name, span)) = super::super::builtins::carried_view_binding(pattern, *payload) {
                    self.view_arm_binding(name, span, path)?;
                    if let Some(binding) = self.checker.type_info.resolved_write_identity(span, name) {
                        arm.aliases.push(binding.clone());
                    }
                    Ok(incoming)
                } else {
                    self.arm_binding(pattern, false, false, incoming)
                }
            }
            MatchSource::Aggregate(path, payload) => {
                let loan = path.through.ok_or(Unavailable {
                    span: pattern.span,
                    reason: "aggregate match payload has no retained source loan".into(),
                })?;
                self.match_reference_pattern(pattern, *payload, &[loan], incoming)
            }
            MatchSource::Native(loans, payload) => self.match_reference_pattern(pattern, *payload, loans, incoming),
        }
    }

    /// Register an arm of a carrier whose payload physically stores the source references.
    fn match_reference_pattern(
        &mut self,
        pattern: &Spanned<Pattern>,
        payload: usize,
        loans: &[LoanId],
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let incoming = self.arm_binding(pattern, false, false, incoming)?;
        if let Some((name, span)) = super::super::builtins::carried_view_binding(pattern, payload) {
            self.native_arm_binding(name, span, loans)?;
        }
        Ok(incoming)
    }

    /// A carried view's body returns the variant holding the view (`Ok` or `Some`, or `Err` for a view carried in the
    /// error) of its declared source place, a carried view of the same source from another call, or another variant
    /// or `None`, which carries no view. A tuple result returns a tuple whose carrying element is its declared source
    /// place and whose other elements are owned values, or a carried view of the same source. Any other value is a
    /// program error.
    pub(super) fn carried_return(
        &mut self,
        value: &Spanned<Expr>,
        carried: usize,
        exclusive: bool,
        source: &Place,
        incoming: Vec<usize>,
    ) -> Result<(), Unavailable> {
        // The elements are evaluated in order, so a later element cannot give up the source the view borrows.
        if self.view_in_tuple
            && let Expr::Tuple(elements) = &value.node
        {
            let mut incoming = incoming;
            for (index, element) in elements.iter().enumerate() {
                incoming = if index == carried {
                    self.view_return(element, exclusive, source, incoming)?
                } else {
                    self.expression(element, incoming, true)?
                };
            }
            return Ok(());
        }
        match self.carrier_value(value) {
            Some((variant, arguments)) if super::super::builtins::variant_carries_view(variant, carried) => {
                let [CallArg::Positional(payload)] = arguments else {
                    return Err(Unavailable {
                        span: value.span,
                        reason: "carrier construction needs one positional payload".into(),
                    });
                };
                return self.view_return(payload, exclusive, source, incoming).map(|_| ());
            }
            Some(_) => {
                self.expression(value, incoming, true)?;
                return Ok(());
            }
            None => {}
        }
        if matches!(value.node, Expr::Literal(Literal::None)) {
            return Ok(());
        }
        if let Some(relation) = self
            .call_relation(value)?
            .filter(|relation| relation.carried == Some(carried))
        {
            let (incoming, path) = self.evaluate_view_call(value, relation, incoming)?;
            if path.place == *source {
                let loan = self.call_loan(path, exclusive, exclusive, value.span);
                self.event(incoming, Event::Borrow(loan), value.span);
            } else {
                self.view_errors.push(super::view_error(
                    "A returned carried view must carry its declared source place; this call carries a view of a \
                     different place",
                    value.span,
                ));
            }
            return Ok(());
        }
        self.view_errors.push(super::view_error(
            if self.view_in_tuple {
                "A returned tuple carrying a view must hold its declared source place in the view's element, or be a \
                 carried view of the same source"
            } else if carried == 0 {
                "A returned carried view must return Ok of its declared source place, an error, or a carried view of \
                 the same source"
            } else {
                "A returned carried view must return Err of its declared source place, a success value, or a carried \
                 view of the same source"
            },
            value.span,
        ));
        self.expression(value, incoming, true)?;
        Ok(())
    }

    /// Evaluate tuple and list structure while allowing their elements to be source-dependent aggregate calls.
    /// Ordinary expression evaluation owns every leaf; this helper only supplies the aggregate sequencing that the
    /// generic returned-view contract authenticates separately.
    fn aggregate_value_expression(
        &mut self,
        value: &Spanned<Expr>,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        match &value.node {
            Expr::Paren(inner) => self.aggregate_value_expression(inner, incoming),
            Expr::Tuple(elements) => {
                for element in elements {
                    incoming = self.expression(element, incoming, true)?;
                }
                Ok(incoming)
            }
            Expr::List(entries) => {
                for entry in entries {
                    let ListEntry::Element(element) = entry else {
                        return Err(Unavailable {
                            span: value.span,
                            reason: "a returned reference-carrying list cannot infer spread dependencies".into(),
                        });
                    };
                    incoming = self.expression(element, incoming, true)?;
                }
                Ok(incoming)
            }
            _ => self.expression(value, incoming, true),
        }
    }

    /// Prove a view stored at `component` inside a user-defined or nested aggregate. Constructors are decomposed by
    /// their checked type-parameter and field bindings; forwarding calls and dependent locals must retain the exact
    /// declared source. No aggregate spelling is trusted without those checked relationships.
    pub(super) fn aggregate_return(
        &mut self,
        value: &Spanned<Expr>,
        component: &[usize],
        _exclusive: bool,
        source: &Place,
        incoming: Vec<usize>,
    ) -> Result<(), Unavailable> {
        self.aggregate_value_expression(value, incoming)?;
        if !self.aggregate_carries_source(value, component, source)? {
            self.view_errors.push(super::view_error(
                "A returned aggregate carrying a view must retain its declared source place in the selected component",
                value.span,
            ));
        }
        Ok(())
    }

    /// Validate one aggregate component after ordinary evaluation has recorded every call and retained local loan.
    fn aggregate_carries_source(
        &mut self,
        value: &Spanned<Expr>,
        component: &[usize],
        source: &Place,
    ) -> Result<bool, Unavailable> {
        if let Expr::Paren(inner) = &value.node {
            return self.aggregate_carries_source(inner, component, source);
        }
        if let Some(relation) = self
            .call_relation(value)?
            .filter(|relation| relation.component == component && relation.carried.is_none())
        {
            return self
                .evaluated_view_call_place(value, &relation)
                .map(|place| place == *source);
        }
        if let Some(path) = self.optional_place(value)?
            && let Root::Binding(root) = &path.place.root
            && let Some(loans) = self.graph.dependent_locals.get(root)
        {
            return Ok(loans
                .iter()
                .all(|id| self.graph.loans.get(id.0).is_some_and(|loan| loan.source == *source)));
        }
        if component.is_empty() {
            return Ok(self.optional_place(value)?.is_some_and(|path| path.place == *source));
        }
        if let Expr::Call(_, _, arguments) = &value.node
            && let Some(selected) = self.constructor_view_arguments(value.span, component)
        {
            let mut found = false;
            for (argument, selected) in arguments.iter().zip(selected) {
                if !selected {
                    continue;
                }
                let expression = match argument {
                    CallArg::Positional(expression) | CallArg::Named(_, expression) => expression,
                    _ => return Ok(false),
                };
                found = true;
                if !self.aggregate_carries_source(expression, &component[1..], source)? {
                    return Ok(false);
                }
            }
            return Ok(found);
        }
        let selected = component[0];
        if let Some((variant, arguments)) = self.carrier_value(value) {
            if super::super::builtins::variant_carries_view(variant, selected) {
                let [CallArg::Positional(payload)] = arguments else {
                    return Ok(false);
                };
                return self.aggregate_carries_source(payload, &component[1..], source);
            }
            return Ok(true);
        }
        if matches!(value.node, Expr::Literal(Literal::None)) {
            return Ok(true);
        }
        match &value.node {
            Expr::Tuple(elements) => {
                let Some(element) = elements.get(selected) else {
                    return Ok(false);
                };
                self.aggregate_carries_source(element, &component[1..], source)
            }
            Expr::List(entries) if selected == 0 => {
                for entry in entries {
                    let ListEntry::Element(element) = entry else {
                        return Ok(false);
                    };
                    if !self.aggregate_carries_source(element, &component[1..], source)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Take the view out of a local still holding a carried call, for a `match` or `?` on it. The local's read
    /// through its loan keeps the loan live until here, and taking the view consumes the local. The view reborrows
    /// that loan, keyed to the same call, so each loan keeps one local destination. Inside a loop the local's binding
    /// does not enclose, every iteration would take the view out of the same local, so that is refused.
    pub(super) fn take_bound_view(
        &mut self,
        carrier: &Spanned<Expr>,
        identity: CanonicalSymbolId,
        incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, Path), Unavailable> {
        let bound = self.carriers.remove(&identity).ok_or(Unavailable {
            span: carrier.span,
            reason: "bound carried view has no carrier".into(),
        })?;
        if bound.loop_depth < self.loops.len() {
            return Err(Unavailable {
                span: carrier.span,
                reason: "a carried result bound outside this loop would be taken out on every iteration".into(),
            });
        }
        let path = self.aliases.get(&identity).cloned().ok_or(Unavailable {
            span: carrier.span,
            reason: "bound carried view has no source place".into(),
        })?;
        let carried = path
            .through
            .and_then(|loan| self.graph.loans.get(loan.0))
            .cloned()
            .ok_or(Unavailable {
                span: carrier.span,
                reason: "bound carried view has no result loan".into(),
            })?;
        let evaluated = self.expression(carrier, incoming, false)?;
        self.aliases.remove(&identity);
        self.taken_carriers.insert(identity);
        let exclusive = carried.kind == super::LoanKind::Exclusive;
        let view = self.call_loan(path.clone(), exclusive, carried.writable, carried.span);
        let evaluated = self.event(evaluated, Event::Borrow(view), carrier.span);
        Ok((
            evaluated,
            Path {
                place: path.place,
                through: Some(view),
            },
        ))
    }

    /// Whether an expression names, through parentheses, a local whose carried view was already taken out.
    fn is_taken_carrier(&self, expression: &Spanned<Expr>) -> bool {
        match &expression.node {
            Expr::Paren(inner) => self.is_taken_carrier(inner),
            Expr::Ident(_) => self
                .checker
                .type_info
                .resolved_identity(expression.span)
                .is_some_and(|identity| self.taken_carriers.contains(identity)),
            _ => false,
        }
    }

    /// The identity of a local still holding a carried view, through parentheses, with the payload carrying it.
    pub(super) fn bound_carrier(&self, expression: &Spanned<Expr>) -> Option<(CanonicalSymbolId, BoundCarrier)> {
        match &expression.node {
            Expr::Paren(inner) => self.bound_carrier(inner),
            Expr::Ident(_) => {
                let identity = self.checker.type_info.resolved_identity(expression.span)?;
                let carrier = self.carriers.get(identity)?;
                Some((identity.clone(), *carrier))
            }
            _ => None,
        }
    }

    /// Bind the payload holding a carried view's call's view as a view local of the caller's place under the call's
    /// result loan, as `view = call()?` binds it.
    fn view_arm_binding(&mut self, name: &str, span: Span, path: &Path) -> Result<(), Unavailable> {
        let identity = self
            .checker
            .type_info
            .resolved_write_identity(span, name)
            .cloned()
            .ok_or(Unavailable {
                span,
                reason: "missing checked match binding".into(),
            })?;
        let loan = path.through.ok_or(Unavailable {
            span,
            reason: "carried view has no result loan".into(),
        })?;
        if self.graph.local_loans.insert(identity.clone(), loan).is_some() {
            return Err(Unavailable {
                span,
                reason: "match binding has more than one ownership destination".into(),
            });
        }
        self.aliases.insert(identity, path.clone());
        Ok(())
    }

    /// Attach an evaluated payload's existing source loans to its checked binding. The destination owns its payload
    /// storage; carrying the loans does not turn it into an alias of their source.
    pub(super) fn native_arm_binding(
        &mut self,
        name: &str,
        span: Span,
        loans: &[super::LoanId],
    ) -> Result<(), Unavailable> {
        let identity = self
            .checker
            .type_info
            .resolved_write_identity(span, name)
            .cloned()
            .ok_or(Unavailable {
                span,
                reason: "missing checked native match binding".into(),
            })?;
        if loans.is_empty() {
            return Ok(());
        }
        if self.graph.dependent_locals.insert(identity, loans.to_vec()).is_some() {
            return Err(Unavailable {
                span,
                reason: "native match binding has more than one dependency destination".into(),
            });
        }
        Ok(())
    }

    /// Unpack a call with a view in one tuple element. A direct carried view aliases the caller place; an aggregate
    /// element retains the call's source loan while keeping its physical value. Every other name is a fresh owner.
    pub(super) fn tuple_unpack(
        &mut self,
        unpack: &TupleUnpackStmt,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let unavailable = |reason: &str| Unavailable {
            span: unpack.value.span,
            reason: reason.into(),
        };
        let Some(relation) = self
            .call_relation(&unpack.value)?
            .filter(|relation| relation.carried.is_some() || !relation.component.is_empty())
        else {
            let source = self.optional_place(&unpack.value)?;
            if let Some(source) = &source
                && (self.prospective || !self.graph.stored_dependencies(&source.place).is_empty())
                && unpack.names.len() == unpack.name_spans.len()
                && unpack.names.iter().zip(&unpack.name_spans).all(|(name, &span)| {
                    self.checker
                        .type_info
                        .resolved_write_identity(span, name)
                        .is_some_and(|identity| identity.declaration_span == span)
                })
            {
                return self.unpack_stored_slots(unpack, source, incoming);
            }
            let mut incoming = self.write_multiple_names(
                &unpack.value,
                &unpack.names,
                &unpack.name_spans,
                unpack.binding,
                incoming,
            )?;
            if let Expr::Tuple(values) = &unpack.value.node {
                for ((name, &span), value) in unpack.names.iter().zip(&unpack.name_spans).zip(values) {
                    incoming = self.store_held_name(name, span, value, incoming)?;
                }
            } else if let Some(source) = source {
                for (name, &span) in unpack.names.iter().zip(&unpack.name_spans) {
                    incoming = self.store_held_path(name, span, &source.place, incoming)?;
                }
            }
            return Ok(incoming);
        };
        if !self.tuple_carrier(&unpack.value) {
            return Err(unavailable("tuple unpacking needs checked aggregate dependency facts"));
        }
        let aggregate = relation.carried.is_none();
        let carried = relation.carried.unwrap_or_else(|| relation.component[0]);
        if unpack.binding == BindingKind::Reassign || unpack.names.len() != unpack.name_spans.len() {
            return Err(unavailable("unpacking a carried view needs new names"));
        }
        let (incoming, path) = self.evaluate_view_call(&unpack.value, relation, incoming)?;
        for (index, (name, &span)) in unpack.names.iter().zip(&unpack.name_spans).enumerate() {
            let identity = self
                .checker
                .type_info
                .resolved_write_identity(span, name)
                .cloned()
                .ok_or(Unavailable {
                    span,
                    reason: "missing checked unpacked name".into(),
                })?;
            if identity.declaration_span != span {
                return Err(unavailable("unpacking a carried view needs new names"));
            }
            if index == carried {
                if aggregate {
                    let loan = path.through.ok_or(Unavailable {
                        span,
                        reason: "aggregate tuple element has no retained source loan".into(),
                    })?;
                    self.native_arm_binding(name, span, &[loan])?;
                } else {
                    self.view_arm_binding(name, span, &path)?;
                }
            } else {
                self.root(&identity, span)?;
            }
        }
        Ok(incoming)
    }

    /// Read the tuple once and project each checked slot to its new binding. A noncopyable slot may transfer only
    /// when the existing Body IR tuple binding takes it from its owner.
    fn unpack_stored_slots(
        &mut self,
        unpack: &TupleUnpackStmt,
        source: &Path,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let components = self
            .checker
            .type_info
            .expr_type(unpack.value.span)
            .and_then(ResolvedType::tuple_elements)
            .filter(|types| types.len() == unpack.names.len())
            .ok_or(Unavailable {
                span: unpack.value.span,
                reason: "unpacking lacks checked tuple slots".into(),
            })?;
        let loans = self.graph.stored_dependencies(&source.place).to_vec();
        let mut incoming = self.access_place_expression(&unpack.value, source.clone(), incoming, Access::Read)?;
        for (index, ((name, &span), ty)) in unpack.names.iter().zip(&unpack.name_spans).zip(components).enumerate() {
            let mut slot = source.place.clone();
            slot.projection.push(Projection::TupleSlot(index));
            incoming = self.event(
                incoming,
                Event::Access {
                    place: slot,
                    access: Access::Read,
                    through: source.through,
                },
                span,
            );
            if !self.source_can_copy(ty) {
                self.graph.pattern_reads.insert(incoming[0], span);
            }
            let keeps_loan = self.value_holds_loan(ty) || super::retained_results::holds_lazy_reader(ty);
            if !loans.is_empty() && keeps_loan {
                let result = self.carry_result(loans.clone(), span, incoming)?;
                self.native_arm_binding(name, span, &result.loans)?;
                incoming = result.incoming;
            }
        }
        let mut incoming = self.write_names(&unpack.names, &unpack.name_spans, unpack.binding, incoming)?;
        for (name, &span) in unpack.names.iter().zip(&unpack.name_spans) {
            incoming = self.store_held_path(name, span, &source.place, incoming)?;
        }
        Ok(incoming)
    }

    /// Whether a call's checked result is a tuple, so the payload carrying its view is one of its elements.
    pub(super) fn tuple_carrier(&self, call: &Spanned<Expr>) -> bool {
        self.checker
            .type_info
            .expr_type(call.span)
            .and_then(ResolvedType::tuple_elements)
            .is_some()
    }

    /// Evaluate an ordinary match subject under its existing transfer rules. Tuple subjects evaluate their elements
    /// in order: creating a tuple must not hide a move from a borrowed input. Carried views are handled separately
    /// by `match_statement`; this path never turns a dependent payload into an independent owner.
    fn owned_match_scrutinee(
        &mut self,
        scrutinee: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        match &scrutinee.node {
            Expr::Paren(inner) => self.owned_match_scrutinee(inner, incoming),
            Expr::Tuple(elements) => {
                let mut incoming = incoming;
                for element in elements {
                    incoming = self.tuple_match_element(element, incoming)?;
                }
                Ok(incoming)
            }
            _ => self.expression(scrutinee, incoming, !fresh_scrutinee(scrutinee)),
        }
    }

    /// Project only independent stored tuple elements. Dependent carriers and fresh calls need component-wise loan
    /// propagation before their nested bindings can be admitted; treating those bindings as fresh owners would
    /// erase the source dependency. Ordinary borrowed places still undergo the usual move/Copy check.
    fn tuple_match_element(
        &mut self,
        element: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let unsupported = || Unavailable {
            span: element.span,
            reason: "tuple match element needs independent storage or checked component dependencies".into(),
        };
        match &element.node {
            Expr::Paren(inner) => self.tuple_match_element(inner, incoming),
            Expr::Tuple(_) | Expr::Literal(_) => self.owned_match_scrutinee(element, incoming),
            Expr::Ident(_) | Expr::SelfExpr | Expr::Field(_, _) | Expr::Index(_, _) => {
                let path = self.place(element)?;
                if self.bound_carrier(element).is_some()
                    || matches!(&path.place.root, Root::Binding(root)
                        if self.graph.dependent_locals.contains_key(root))
                {
                    return Err(unsupported());
                }
                self.expression(element, incoming, true)
            }
            _ => Err(unsupported()),
        }
    }

    /// Register checked pattern locals as fresh owners after the subject's transfer has been checked. Source enum
    /// constructors use their canonical variant identity, including through imports and aliases; their spelling
    /// grants no authority. Binding identities and permissions still come from pattern checking. Carrier views
    /// retain their separate alias/dependency path and flat payload patterns until nested dependency projection is
    /// available; unsupported patterns never receive guessed access facts.
    fn arm_binding(
        &mut self,
        pattern: &Spanned<Pattern>,
        independent: bool,
        fresh: bool,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let unsupported = || Unavailable {
            span: pattern.span,
            reason: "match pattern needs checked binding access".into(),
        };
        match &pattern.node {
            Pattern::Wildcard | Pattern::Literal(_) => Ok(incoming),
            Pattern::Binding(name) | Pattern::MutBinding(name) if independent => {
                let identity = self
                    .checker
                    .type_info
                    .resolved_write_identity(pattern.span, name)
                    .cloned()
                    .ok_or(Unavailable {
                        span: pattern.span,
                        reason: "missing checked match binding".into(),
                    })?;
                self.initialize_pattern_binding(&identity, pattern.span, fresh, incoming)
            }
            Pattern::Group(inner) if independent => self.arm_binding(inner, true, fresh, incoming),
            Pattern::Tuple(elements) if independent => {
                for element in elements {
                    incoming = self.arm_binding(element, true, fresh, incoming)?;
                }
                Ok(incoming)
            }
            Pattern::Constructor(name, arguments) => {
                let checked_variant = self
                    .checker
                    .type_info
                    .resolved_identity(name.span)
                    .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Variant);
                if checked_variant && !independent {
                    return Err(unsupported());
                }
                if !checked_variant {
                    match constructors::from_str(&name.node) {
                        Some(ConstructorId::None) if arguments.is_empty() => return Ok(incoming),
                        Some(ConstructorId::Ok | ConstructorId::Err | ConstructorId::Some) if arguments.len() == 1 => {}
                        _ => return Err(unsupported()),
                    }
                }
                for argument in arguments {
                    let PatternArg::Positional(payload) = argument else {
                        return Err(unsupported());
                    };
                    if !independent
                        && !matches!(
                            payload.node,
                            Pattern::Binding(_) | Pattern::MutBinding(_) | Pattern::Wildcard
                        )
                    {
                        return Err(unsupported());
                    }
                    incoming = self.arm_binding(payload, true, fresh, incoming)?;
                }
                Ok(incoming)
            }
            _ => Err(unsupported()),
        }
    }

    /// Register the binding's checked storage. Reentering an arm in a loop initializes a new payload,
    /// independently of whether the source allows writing to the binding later.
    fn initialize_pattern_binding(
        &mut self,
        identity: &CanonicalSymbolId,
        span: Span,
        fresh: bool,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let place = self.root(identity, span)?;
        if !fresh {
            return Ok(incoming);
        }
        let permission = self.graph.permissions.get_mut(&place.root).ok_or(Unavailable {
            span,
            reason: "pattern binding has no checked place permission".into(),
        })?;
        permission.writable = true;
        Ok(self.event(
            incoming,
            Event::Access {
                place,
                access: Access::Replace,
                through: None,
            },
            span,
        ))
    }
}

/// A checked path through the subject, borrowing the subject's one inventory of retained loans.
#[derive(Clone)]
struct PatternProjection<'a> {
    place: Option<Path>,
    loans: &'a [LoanId],
    in_place: bool,
}

impl PatternSource {
    /// Start projecting the subject at its root.
    fn projection(&self) -> PatternProjection<'_> {
        PatternProjection {
            place: self.place.clone(),
            loans: &self.loans,
            in_place: self.in_place,
        }
    }
}

impl<'a> PatternProjection<'a> {
    /// Descend to one component while keeping the parent value's retained dependencies.
    fn projected(&self, projection: Projection) -> Self {
        let place = self.place.clone().map(|mut path| {
            path.place.projection.push(projection);
            path
        });
        Self {
            place,
            loans: self.loans,
            in_place: self.in_place,
        }
    }
}

/// A call's or constructor's result is fresh storage the arms may own; a stored place would lend or give up its
/// payload, which needs checked binding access.
fn fresh_scrutinee(scrutinee: &Spanned<Expr>) -> bool {
    match &scrutinee.node {
        Expr::Call(..) | Expr::MethodCall(..) | Expr::Literal(_) => true,
        Expr::Paren(inner) => fresh_scrutinee(inner),
        _ => false,
    }
}

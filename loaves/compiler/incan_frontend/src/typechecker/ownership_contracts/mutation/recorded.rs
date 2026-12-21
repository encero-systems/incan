//! The mutation facts a completed body records, and what a restored body needs from them.

use std::collections::{BTreeMap, BTreeSet};

use crate::ast::Span;
use incan_semantics_core::CanonicalSymbolId;

use super::{
    CallableParam, MutParamForward, MutationLocal, MutationSource, PendingMutArgument, SemanticSourceTargetKind,
    TypeChecker, callable_param_is_marked,
};
use crate::typechecker::body_check::records::imported_members::package_method_parameters;
use crate::typechecker::ownership_contracts::{InputFlow, flow};
use crate::typechecker::type_info::{ExpressionArtifacts, ProtocolArtifacts};

/// Each callable with `mut` parameters whose changes reach the caller, with the position and name of each.
pub(in crate::typechecker) type MarkedCallees = BTreeMap<CanonicalSymbolId, Vec<(usize, String)>>;

/// Deterministically ordered, completed mutation facts accepted by the checker record adapter.
/// Empty changed-parameter sets remain explicit owner entries. Canonical owners and source spans still belong to
/// this check; the record adapter must bind them to stable identities and anchors before persistence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::typechecker) struct RecordedMutation {
    /// Source bodies whose mutation effects are known, including bodies that change no parameter.
    pub(in crate::typechecker) bodies: BTreeSet<CanonicalSymbolId>,
    /// Exact direct changed-parameter sets; an owner with an empty set is not omitted.
    pub(in crate::typechecker) changed: BTreeMap<CanonicalSymbolId, BTreeSet<String>>,
    /// Exact reassigned binding spans, retaining any generated-source expansion identity.
    pub(in crate::typechecker) reassigned: BTreeSet<Span>,
    /// Caller-visible parameters passed on to another callee, in the order the calls were checked.
    pub(in crate::typechecker) forwards: Vec<MutParamForward>,
    /// Arguments whose refusal waits for the module's effects. Each `order` counts from this body's first argument.
    pub(in crate::typechecker) arguments: Vec<PendingMutArgument>,
}

impl RecordedMutation {
    /// The declarations the body's forwarded parameters and undecided arguments name.
    pub(in crate::typechecker) fn callees(&self) -> impl Iterator<Item = &CanonicalSymbolId> {
        let forwards = self.forwards.iter().map(|forward| &forward.callee);
        forwards.chain(self.arguments.iter().filter_map(|argument| argument.callee.as_ref()))
    }
}

impl MutationLocal {
    /// Rebuild transient callable graph projections from the authenticated mutation record.
    ///
    /// Each owner gets back its known body, direct changes, forwarding edges and callable-local invalidations.
    /// Existing explicit-flow graphs remain the one graph for their callable; other owners receive a minimal
    /// canonical graph.
    pub(in crate::typechecker) fn restore_flow_graphs(&self, protocols: &mut ProtocolArtifacts) {
        let mut owners = self
            .source
            .bodies_checked
            .iter()
            .chain(self.source.changed.keys())
            .chain(self.source.forwards.iter().map(|forward| &forward.owner))
            .cloned()
            .collect::<BTreeSet<_>>();
        if !self.source.reassigned_locals.is_empty() {
            owners.extend(protocols.explicit_input_flow.keys().cloned());
        }
        for owner in owners {
            let mutation = flow::MutationBody {
                known: self.source.bodies_checked.contains(&owner),
                changed: self.source.changed.get(&owner).cloned().unwrap_or_default(),
                forwards: self
                    .source
                    .forwards
                    .iter()
                    .filter(|forward| forward.owner == owner)
                    .cloned()
                    .collect(),
                reassigned_locals: self.source.reassigned_locals.clone(),
            };
            let existing = protocols.explicit_input_flow.get_mut(&owner);
            match existing {
                Some(InputFlow::Checked { graph, .. } | InputFlow::Invalid { graph, .. }) => {
                    graph.mutation = mutation;
                }
                Some(InputFlow::Unavailable(_)) | None => {
                    protocols.mutation_flows.insert(
                        owner.clone(),
                        flow::Graph::mutation_only(owner.clone(), owner.declaration_span, mutation),
                    );
                }
            }
        }
    }

    /// Project the facts of a completed body. A loop view or an active frame belongs to a body that is still being
    /// checked and refuses the projection. Ordered collections remove hash iteration order without flattening empty
    /// changed-owner entries, and arguments keep their order within the body instead of within the module.
    pub(in crate::typechecker) fn record_projection(&self) -> Option<RecordedMutation> {
        let Self {
            source,
            function_values,
            loop_variables,
            pending,
            current,
        } = self;
        if !function_values.is_empty() || !loop_variables.is_empty() || current.is_some() {
            tracing::debug!(target: "incan::invocation", function_values = function_values.len(),
                loop_variables = loop_variables.len(), current = current.is_some(),
                "mutation facts of an unfinished body");
            return None;
        }
        let mut arguments = pending.clone();
        arguments.sort_by_key(|argument| argument.order);
        for (order, argument) in arguments.iter_mut().enumerate() {
            argument.order = order;
        }
        Some(RecordedMutation {
            bodies: source.bodies_checked.iter().cloned().collect(),
            changed: source
                .changed
                .iter()
                .map(|(owner, parameters)| (owner.clone(), parameters.iter().cloned().collect()))
                .collect(),
            reassigned: source.reassigned_locals.iter().copied().collect(),
            forwards: source.forwards.clone(),
            arguments,
        })
    }

    /// Restore all completed facts after the record adapter has rebound their identities and source anchors.
    /// Argument orders count from the body's own start, which a restored body records as zero.
    pub(in crate::typechecker) fn from_record_projection(record: RecordedMutation) -> Self {
        Self {
            source: MutationSource {
                bodies_checked: record.bodies.into_iter().collect(),
                changed: record
                    .changed
                    .into_iter()
                    .map(|(owner, parameters)| (owner, parameters.into_iter().collect()))
                    .collect(),
                forwards: record.forwards,
                reassigned_locals: record.reassigned.into_iter().collect(),
            },
            pending: record.arguments,
            ..Self::default()
        }
    }
}

impl TypeChecker {
    /// The callables a body names whose declarations mark a parameter `mut`, with each marked parameter's position and
    /// name.
    ///
    /// The markers decide which arguments the body's check looks at, so they are inputs of the body although another
    /// declaration owns them: a record keeps them, and a restored body with other markers is checked again. A package's
    /// method comes with the type or trait that declares it, whose layout carries the markers. A method another
    /// module's interface publishes needs none, because its key carries its signature.
    pub(in crate::typechecker) fn marked_callees<'a>(
        &self,
        callees: impl IntoIterator<Item = (&'a CanonicalSymbolId, Option<&'a CanonicalSymbolId>)>,
    ) -> MarkedCallees {
        let marked = |params: &[CallableParam]| {
            let params = params.iter().enumerate();
            params
                .filter(|(_, param)| callable_param_is_marked(param))
                .map(|(position, param)| (position, param.name.clone().unwrap_or_default()))
                .collect::<Vec<_>>()
        };
        callees
            .into_iter()
            .filter(|(callee, _)| {
                matches!(
                    callee.kind,
                    SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Method
                )
            })
            .collect::<BTreeMap<_, _>>()
            .into_iter()
            .filter_map(|(callee, owner)| {
                let marked = if let Some(slots) = self.mutation.declared.get(callee) {
                    slots
                        .iter()
                        .enumerate()
                        .filter(|(_, slot)| slot.shows_changes_to_caller)
                        .map(|(position, slot)| (position, slot.name.clone()))
                        .collect()
                } else if let Some(owner) = owner {
                    marked(&package_method_parameters(self, owner, callee)?)
                } else {
                    marked(&self.symbols.record_function(callee)?.params)
                };
                (!marked.is_empty()).then(|| (callee.clone(), marked))
            })
            .collect()
    }

    /// Whether the types of a restored body's undecided arguments can still be copied, or not, as its record says.
    pub(in crate::typechecker) fn recorded_mut_arguments_hold(
        &self,
        mutation: &MutationLocal,
        expressions: &ExpressionArtifacts,
    ) -> bool {
        mutation.pending.iter().all(|argument| {
            let uncopyable = expressions
                .expr_types
                .get(&argument.span)
                .filter(|ty| self.value_type_cannot_be_copied(ty))
                .map(|ty| self.diagnostic_type(ty));
            uncopyable == argument.uncopyable_type
        })
    }
}

//! Authenticate the source body's ownership proof before any native projection consumes it.

use std::collections::{BTreeMap, BTreeSet};

use incan_lang::lang::magic_methods::{self, ComparisonDunderId};
use incan_lang::lang::stdlib;
use incan_lang::lang::traits::TraitId;
use incan_lang::lang::types::ownership::OwnershipMode;
use incan_semantics_core::{
    CanonicalSymbolId, HirSourceSpan, IncanInputAccess, SemanticSourceTargetKind, SymbolOrigin,
};

use super::{InputCall, InputCallKind, InputFlow, flow};
use crate::typechecker::TypeCheckInfo;

mod accesses;
mod call_evaluation;
mod calls;
mod locals;
mod operations;
mod storage_ends;
mod transfers;
pub(crate) use calls::{CheckedInputInvocation, CheckedInputSource};

/// Storage endpoints and consuming captures from a source-only static-reader proof. This view cannot authorize
/// argument access, authored ownership modes, snapshots or native signatures.
pub(crate) struct CheckedStaticStorage<'a> {
    storage_ends: storage_ends::StorageEnds<'a>,
}

/// A completed source proof belongs to one exact callable. The view never grants authority to a nested closure,
/// default evaluator or another declaration that happens to reuse the same source range or display name.
pub(crate) struct CheckedInputBody<'a> {
    owner: CanonicalSymbolId,
    pub(super) facts: &'a TypeCheckInfo,
    pub(super) graph: &'a flow::Graph,
    /// Local capture lookup and reusable classifications shared by invocation and source validation.
    closure_locals: locals::ClosureLocals<'a>,
    /// Checked storage-end candidates indexed by original source coordinates.
    storage_ends: storage_ends::StorageEnds<'a>,
    snapshot_captures: &'a BTreeSet<flow::LoanId>,
    /// Reads whose owner remains visible through a local alias after the read.
    aliased_reads: BTreeSet<HirSourceSpan>,
    /// Uses that consume a read-only local alias at its last use and so move the alias's source.
    handed_over: BTreeSet<HirSourceSpan>,
}

impl CheckedInputBody<'_> {
    /// Retain the source proof's exact owner for the frame profile it publishes.
    pub(crate) fn canonical_owner(&self) -> &CanonicalSymbolId {
        &self.owner
    }

    /// Whether a checked source read must leave its storage available to a later use of a local alias.
    pub(crate) fn preserves_aliased_place(&self, span: HirSourceSpan) -> bool {
        self.aliased_reads.contains(&span)
    }

    /// Whether the use written at `span` consumes a read-only local alias at its last use, which moves the alias's
    /// source under the source's own permission (RFC 129).
    pub(crate) fn hands_over_source(&self, span: HirSourceSpan) -> bool {
        self.handed_over.contains(&span)
    }

    /// Authenticate one inline capture-free callback against the exact selected outer call and classified receiver.
    pub(super) fn capture_free_result_map_err_callback(
        &self,
        invocation_span: incan_semantics_core::HirSourceSpan,
        receiver: &crate::ast::Spanned<crate::ast::Expr>,
        arguments: &[crate::ast::CallArg],
    ) -> bool {
        let [crate::ast::CallArg::Positional(callback) | crate::ast::CallArg::Named(_, callback)] = arguments else {
            return false;
        };
        super::source::call_results::retained_result_map_err(
            self.facts,
            &self.owner,
            receiver,
            invocation_span,
            arguments,
            self.graph,
        ) == Some(callback.span)
    }

    /// Whether the invocation argument written at `span` passes a closure local to a parameter its callee only calls.
    pub(crate) fn is_closure_argument(&self, span: incan_semantics_core::HirSourceSpan) -> bool {
        self.graph
            .invocations
            .values()
            .flat_map(|invocation| &invocation.arguments)
            .any(|argument| argument.span == span && closure_argument(self.graph, argument))
    }

    /// Select the source checker's exact Copy decision for a checked expression in this body. Native storage may
    /// reject a carrier it cannot preserve, but cannot replace this semantic fact with its own ABI heuristic.
    pub(crate) fn value_is_copy(&self, span: incan_semantics_core::HirSourceSpan) -> Result<bool, &'static str> {
        let ty = self
            .facts
            .expr_type(span)
            .ok_or("input value has no checked source type")?;
        self.facts.checked_input_copy_value(self.canonical_owner(), ty)
    }
    /// Retain each authenticated call's unresolved result obligation for executable-template publication.
    pub(crate) fn result_requirements(
        &self,
    ) -> impl Iterator<Item = (incan_semantics_core::HirSourceSpan, &crate::symbols::ResolvedType)> {
        self.graph
            .invocations
            .iter()
            .filter_map(|(span, call)| call.result_requirement.as_ref().map(|ty| (*span, ty)))
    }

    /// Read a local's already authenticated request; bindings from other bodies are not part of this view.
    pub(crate) fn local_mode(&self, local: &CanonicalSymbolId) -> Option<OwnershipMode> {
        self.facts
            .protocols
            .explicit_local_modes
            .get(local)
            .filter(|mode| mode.owner == self.owner)
            .map(|mode| mode.mode)
    }
}

/// Project the validated local loans onto the reads that must preserve their storage. Body IR can then select
/// copies before recording a move, even when later source uses spell an alias rather than the physical owner.
fn aliased_reads(graph: &flow::Graph, analysis: &flow::Analysis) -> BTreeSet<HirSourceSpan> {
    let locals = graph.local_loans.values().copied().collect::<BTreeSet<_>>();
    if locals.is_empty() {
        return BTreeSet::new();
    }
    graph
        .nodes
        .iter()
        .zip(&analysis.live_after)
        .filter_map(|(node, live)| {
            let flow::Event::Access {
                place,
                access: flow::Access::Read,
                ..
            } = &node.event
            else {
                return None;
            };
            live.iter()
                .any(|loan| locals.contains(loan) && graph.loans[loan.0].source.overlaps(place))
                .then_some(node.span)
        })
        .collect()
}

/// Resolve one spelling against the exact nominal scope selected by the caller's checking phase.
pub(in crate::typechecker) fn checked_nominal_identity_in<'a>(
    identities: &'a dyn incan_semantics_core::body_ir::NominalLookup,
    name: &str,
) -> Option<&'a CanonicalSymbolId> {
    if let Some(exact) = identities.binding(name) {
        return Some(exact);
    }
    let mut matches = identities
        .entries()
        .map(|(_, identity)| identity)
        .filter(|identity| identity.declaration_name == name);
    let first = matches.next()?;
    matches.all(|identity| identity == first).then_some(first)
}

/// Compare two checked value types through one explicit retained nominal scope.
pub(in crate::typechecker) fn same_checked_value_type_in(
    identities: &dyn incan_semantics_core::body_ir::NominalLookup,
    actual: &crate::symbols::ResolvedType,
    expected: &crate::symbols::ResolvedType,
) -> bool {
    use crate::symbols::ResolvedType;

    if actual == expected {
        return true;
    }
    let same_nominal = |actual: &str, expected: &str| {
        actual == expected
            || matches!(
                (
                    checked_nominal_identity_in(identities, actual),
                    checked_nominal_identity_in(identities, expected),
                ),
                (Some(actual), Some(expected)) if actual == expected
            )
    };
    match (actual, expected) {
        (ResolvedType::Named(actual), ResolvedType::Named(expected)) => same_nominal(actual, expected),
        (ResolvedType::Generic(actual, actual_args), ResolvedType::Generic(expected, expected_args)) => {
            same_nominal(actual, expected)
                && actual_args.len() == expected_args.len()
                && actual_args
                    .iter()
                    .zip(expected_args)
                    .all(|(actual, expected)| same_checked_value_type_in(identities, actual, expected))
        }
        _ => false,
    }
}

impl TypeCheckInfo {
    /// Identify the selected source length hook and its exact checked receiver slot.
    pub(super) fn selected_length_input_call(&self, span: crate::ast::Span) -> Option<&InputCall> {
        let call = self.protocols.explicit_input_calls.get(&span)?;
        let dispatch = self.resolved_operator_call(span)?;
        (dispatch.kind == crate::typechecker::ResolvedOperatorKind::Len
            && self.resolved_identity(span) == Some(&call.callee)
            && call.receiver.is_some()
            && call.parameters.is_empty())
        .then_some(call)
    }

    /// Identify the selected source `__getitem__` hook of an index operator, with its receiver and one index slot.
    pub(super) fn selected_index_input_call(&self, span: crate::ast::Span) -> Option<&InputCall> {
        let call = self.protocols.explicit_input_calls.get(&span)?;
        let dispatch = self.resolved_operator_call(span)?;
        (dispatch.kind == crate::typechecker::ResolvedOperatorKind::Index
            && self.resolved_identity(span) == Some(&call.callee)
            && call.receiver.is_some()
            && call.parameters.len() == 1)
            .then_some(call)
    }

    /// Identify a selected binary hook through its canonical callable and exact receiver-first input frame.
    /// Arithmetic and comparisons share named calls' invocation proof; an operator spelling grants no access.
    pub(super) fn selected_binary_input_call(&self, span: crate::ast::Span) -> Option<&InputCall> {
        let call = self.protocols.explicit_input_calls.get(&span)?;
        let dispatch = self.resolved_operator_call(span)?;
        (dispatch.kind == crate::typechecker::ResolvedOperatorKind::Binary
            && self.resolved_identity(span) == Some(&call.callee)
            && call.receiver.is_some()
            && call.parameters.len() == 1)
            .then_some(call)
    }

    /// Retain a selected Boolean comparison's exact canonical method and its single receiver-first slot.
    pub(super) fn selected_comparison_input_call(
        &self,
        span: crate::ast::Span,
    ) -> Option<(ComparisonDunderId, &InputCall)> {
        let call = self.selected_binary_input_call(span)?;
        let comparison = magic_methods::comparison_from_str(&self.resolved_operator_call(span)?.method)?;
        (self.expr_type(span) == Some(&crate::symbols::ResolvedType::Bool)).then_some((comparison, call))
    }

    /// Match the exact subject of the existing executable equality proof.
    pub(super) fn selected_equality_input_call(&self, span: crate::ast::Span) -> Option<&InputCall> {
        let (comparison, call) = self.selected_comparison_input_call(span)?;
        (comparison == ComparisonDunderId::Eq).then_some(call)
    }

    /// Identify the standard Eq equality selected for an operator. The canonical declaration ties it to its stdlib
    /// owner, so an authored method with the same name never inherits the slot's shared access.
    pub(crate) fn is_standard_equality_operator(&self, span: crate::ast::Span) -> bool {
        let Some(operator) = self.resolved_operator_call(span) else {
            return false;
        };
        let Some(identity) = self.resolved_identity(span) else {
            return false;
        };
        if operator.kind != crate::typechecker::ResolvedOperatorKind::Binary
            || magic_methods::comparison_from_str(&operator.method) != Some(ComparisonDunderId::Eq)
            || identity.kind != SemanticSourceTargetKind::Method
            || identity.declaration_name != operator.method
        {
            return false;
        }
        stdlib::STDLIB_TRAIT_METHOD_MODULES
            .iter()
            .find(|entry| entry.owner == stdlib::StdlibTraitMethodOwner::Trait(TraitId::Eq))
            .is_some_and(|entry| match &identity.origin {
                SymbolOrigin::Module(path) => path
                    .iter()
                    .map(String::as_str)
                    .eq(entry.module_segments.iter().copied()),
                SymbolOrigin::Package { library, module_path } => {
                    let package = entry
                        .module_segments
                        .get(1)
                        .and_then(|name| stdlib::find_namespace(name))
                        .and_then(|namespace| namespace.package);
                    package == Some(library.as_str())
                        && module_path
                            .iter()
                            .map(String::as_str)
                            .eq(entry.module_segments.iter().skip(1).copied())
                }
                _ => false,
            })
    }

    /// Resolve one checked nominal spelling to its retained declaration identity. An exact key is authoritative;
    /// a leaf-name fallback exists only when every retained match is the same canonical declaration. Distinct
    /// same-leaf declarations therefore refuse instead of depending on map iteration order.
    pub(in crate::typechecker) fn checked_nominal_identity(&self, name: &str) -> Option<&CanonicalSymbolId> {
        checked_nominal_identity_in(&self.declarations.named_type_identities, name)
    }

    /// Compare checked value types through exact structure and the fail-closed retained nominal resolver. Generic
    /// arguments recurse so a transparent `Result` success type and a direct nominal result use one policy.
    pub(in crate::typechecker) fn same_checked_value_type(
        &self,
        actual: &crate::symbols::ResolvedType,
        expected: &crate::symbols::ResolvedType,
    ) -> bool {
        same_checked_value_type_in(&self.declarations.named_type_identities, actual, expected)
    }

    /// Authenticate an ordinary header affirmatively, not by absence of explicit metadata. Exact canonical
    /// identity and unchanged parameters preserve declaration ABI. A generic binder that does not change these
    /// parameters is not itself an access change; parameter substitution requires separate retained evidence.
    pub(in crate::typechecker) fn selected_input_contract(
        &self,
        call: &InputCall,
    ) -> Result<Option<&crate::ownership_metadata::CheckedOwnershipContract>, &'static str> {
        self.checked_input_contract(call, false)
    }

    /// Authenticate the instantiation selected for the prospective source graph. The native proof still requires
    /// the executable profile's concrete header.
    pub(super) fn selected_prospective_input_contract(
        &self,
        call: &InputCall,
    ) -> Result<Option<&crate::ownership_metadata::CheckedOwnershipContract>, &'static str> {
        self.checked_input_contract(call, true)
    }

    /// Read the checked contract for either consumer of the same selected declaration.
    fn checked_input_contract(
        &self,
        call: &InputCall,
        prospective: bool,
    ) -> Result<Option<&crate::ownership_metadata::CheckedOwnershipContract>, &'static str> {
        let contract = self.declarations.ownership_contracts.get(&call.callee);
        match call.kind {
            // A native call's contract is the one its selected Rust signature gives it.
            InputCallKind::Native => self
                .protocols
                .native_input_contracts
                .get(&call.callee)
                .map(Some)
                .ok_or("native invocation has no contract from its signature"),
            InputCallKind::Explicit => {
                let contract = contract.ok_or("invocation has no canonical ownership contract")?;
                // A returned view or independent owned result is an explicit obligation even when every input slot
                // is ordinary.
                if contract.result_source.is_none()
                    && !crate::ownership_metadata::owned_result(Some(contract))?.is_some()
                    && !contract.modes.iter().any(|mode| {
                        mode.component
                            .parameter
                            .is_some_and(|slot| slot < call.parameters.len())
                    })
                {
                    return Err("invocation has no canonical explicit input slot");
                }
                Ok(Some(contract))
            }
            InputCallKind::Ordinary => self.ordinary_input_contract(call, contract, prospective),
            InputCallKind::Indirect => {
                if !matches!(
                    call.callee.kind,
                    SemanticSourceTargetKind::Parameter
                        | SemanticSourceTargetKind::Local
                        | SemanticSourceTargetKind::Field
                        | SemanticSourceTargetKind::Static
                ) || contract.is_some()
                    || call.receiver.is_some()
                    || call.owner.is_none()
                {
                    return Err("indirect invocation requires a checked callable binding");
                }
                Ok(None)
            }
        }
    }

    /// Authenticate an ordinary invocation from its canonical source declaration and checked call-site header.
    /// The current executable proof also requires its admitted declaration shape. The compiler-owned clone and
    /// error-mapping operations authenticate their respective builtin selections.
    fn ordinary_input_contract(
        &self,
        call: &InputCall,
        contract: Option<&crate::ownership_metadata::CheckedOwnershipContract>,
        prospective: bool,
    ) -> Result<Option<&crate::ownership_metadata::CheckedOwnershipContract>, &'static str> {
        let selected_clone = call.callee
            == crate::symbols::canonical_builtin_member_identity(
                incan_lang::lang::traits::as_str(incan_lang::lang::traits::TraitId::Clone),
                incan_lang::lang::trait_bounds::rust::CLONE_METHOD,
            )
            && self.resolved_builtin_method_call(call.site)
                == Some(incan_lang::lang::builtins::BuiltinMethodId::Clone(
                    incan_lang::lang::surface::clone_methods::CloneMethodId::Clone,
                ));
        if selected_clone {
            self.require_builtin_clone_surface(call, contract)?;
            return Ok(None);
        }
        let selected_result_map_err = call.callee
            == crate::symbols::canonical_builtin_member_identity("Result", "map_err")
            && self.resolved_builtin_method_call(call.site)
                == Some(incan_lang::lang::builtins::BuiltinMethodId::Result(
                    incan_lang::lang::surface::result_methods::ResultMethodId::MapErr,
                ));
        if selected_result_map_err {
            self.require_builtin_map_err_surface(call, contract)?;
            return Ok(None);
        }
        if prospective && call.prospective_only && call.parameters.is_empty() {
            let selected_receiver = if super::builtins::selects_mutable_option_payload(self, call.site) {
                Some(crate::ast::Receiver::Mutable)
            } else if self.is_compiler_generated_member_identity(&call.callee) {
                Some(crate::ast::Receiver::Immutable)
            } else {
                None
            };
            if selected_receiver.is_some() {
                if call.receiver == selected_receiver
                    && call.owner.is_some()
                    && self.resolved_identity(call.site) == Some(&call.callee)
                    && contract.is_none()
                {
                    return Ok(None);
                }
                return Err("compiler-owned member differs from its checked receiver");
            }
        }
        if !matches!(
            call.callee.origin,
            SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }
        ) {
            return Err("ordinary invocation requires a canonical source declaration");
        }
        if contract.is_some() || call.owner.is_none() {
            return Err("ordinary invocation cannot replace an explicit contract");
        }
        if self.call_site_callable_params(call.site) != Some(call.parameters.as_slice()) {
            return Err("ordinary invocation differs from its selected call-site header");
        }
        // The call binder has already authenticated the selected declaration and closed its argument slots.
        // The prospective graph consumes that source header, including instantiations and parameter adapters.
        if prospective {
            return Ok(None);
        }
        let Some(binding) = self.ordinary_header_binding(call)? else {
            return Ok(None);
        };
        let free_parameter_types_changed = call.callee.kind == SemanticSourceTargetKind::Function
            && !instantiated_header_matches(&binding.params, &call.parameters);
        // An async callee whose inputs are all native borrows or Copy scalars passes each by its mode, as its
        // explicit spelling did (RFC 164); its loans last until the call is awaited.
        let async_by_modes = binding.params.iter().all(|parameter| {
            matches!(
                parameter.ty,
                crate::symbols::ResolvedType::Ref(_)
                    | crate::symbols::ResolvedType::RefMut(_)
                    | crate::symbols::ResolvedType::Int
                    | crate::symbols::ResolvedType::Float
                    | crate::symbols::ResolvedType::Bool
                    | crate::symbols::ResolvedType::Numeric(_)
            )
        });
        let async_with_mut_input = call.callee.kind == SemanticSourceTargetKind::Function
            && call.receiver.is_none()
            && binding.params.iter().any(|parameter| parameter.is_mut);
        if (binding.is_async && !(async_by_modes || async_with_mut_input))
            || !ordinary_header_matches(&binding.params, &call.parameters)
            || free_parameter_types_changed
        {
            return Err("ordinary invocation differs from its supported concrete header");
        }
        Ok(None)
    }

    /// Require a builtin `Clone.clone` call to be the selected immutable-receiver method with no parameters, at the
    /// identity and header its call site recorded.
    fn require_builtin_clone_surface(
        &self,
        call: &InputCall,
        contract: Option<&crate::ownership_metadata::CheckedOwnershipContract>,
    ) -> Result<(), &'static str> {
        let selected_identity = self.resolved_identity(call.site) == Some(&call.callee)
            || self.traits.inferred_method_identities.get(&call.site) == Some(&call.callee);
        if contract.is_some()
            || call.owner.is_none()
            || call.callee.kind != SemanticSourceTargetKind::Method
            || call.receiver != Some(crate::ast::Receiver::Immutable)
            || !call.parameters.is_empty()
            || !selected_identity
            || self.call_site_callable_params(call.site) != Some(call.parameters.as_slice())
        {
            return Err("builtin Clone invocation differs from its selected checked surface");
        }
        Ok(())
    }

    /// Require a builtin `Result.map_err` call to be the selected immutable-receiver method with one one-argument
    /// callback and a checked two-sided `Result`.
    fn require_builtin_map_err_surface(
        &self,
        call: &InputCall,
        contract: Option<&crate::ownership_metadata::CheckedOwnershipContract>,
    ) -> Result<(), &'static str> {
        let callback_is_checked = matches!(call.parameters.as_slice(), [parameter]
            if matches!(&parameter.ty, crate::symbols::ResolvedType::Function(parameters, _)
                if parameters.len() == 1));
        let result_is_checked = matches!(self.expr_type(call.site),
            Some(crate::symbols::ResolvedType::Generic(name, sides))
                if crate::typechecker::helpers::collection_type_id(name)
                    == Some(incan_lang::lang::types::collections::CollectionTypeId::Result)
                    && sides.len() == 2);
        if contract.is_some()
            || call.owner.is_none()
            || call.callee.kind != SemanticSourceTargetKind::Method
            || call.receiver != Some(crate::ast::Receiver::Immutable)
            || self.resolved_identity(call.site) != Some(&call.callee)
            || self.call_site_callable_params(call.site) != Some(call.parameters.as_slice())
            || !callback_is_checked
            || !result_is_checked
        {
            return Err("builtin Result.map_err invocation differs from its selected checked surface");
        }
        Ok(())
    }

    /// The canonical checked header an ordinary call selects: the one function binding with its identity, or the
    /// method's own binding. A package function or a method read through its selected call site has none.
    fn ordinary_header_binding(
        &self,
        call: &InputCall,
    ) -> Result<Option<&crate::typechecker::FunctionBindingInfo>, &'static str> {
        Ok(Some(match call.callee.kind {
            SemanticSourceTargetKind::Function if call.receiver.is_none() => {
                let mut binding = None;
                for candidate in self
                    .declarations
                    .function_bindings_by_span
                    .values()
                    .chain(self.declarations.function_bindings.values())
                    .filter(|candidate| candidate.identity.as_ref() == Some(&call.callee))
                {
                    if binding.is_some_and(|previous| previous != candidate) {
                        return Err("ordinary invocation has conflicting canonical headers");
                    }
                    binding = Some(candidate);
                }
                if let Some(binding) = binding {
                    binding
                } else if matches!(call.callee.origin, SymbolOrigin::Package { .. })
                    && !self.calls.body_ir_async_call_targets.contains_key(&call.site)
                {
                    return Ok(None);
                } else {
                    return Err("ordinary invocation has no canonical source header");
                }
            }
            SemanticSourceTargetKind::Property
                if call.receiver == Some(crate::ast::Receiver::Immutable) && call.parameters.is_empty() =>
            {
                let binding = self
                    .declarations
                    .body_ir_property_bindings
                    .get(&call.callee.declaration_span)
                    .filter(|binding| binding.callable.identity.as_ref() == Some(&call.callee))
                    .ok_or("ordinary getter invocation has no canonical selected header")?;
                &binding.callable
            }
            SemanticSourceTargetKind::Method => {
                let local = self
                    .declarations
                    .method_bindings_by_span
                    .get(&call.callee.declaration_span)
                    .filter(|binding| binding.identity.as_ref() == Some(&call.callee));
                if let Some(binding) = local {
                    binding
                } else {
                    if self.resolved_identity(call.site) != Some(&call.callee)
                        || self.call_site_callable_params(call.site) != Some(call.parameters.as_slice())
                        || self.calls.body_ir_async_call_targets.contains_key(&call.site)
                    {
                        return Err("ordinary method invocation has no canonical selected header");
                    }
                    return Ok(None);
                }
            }
            _ => return Err("ordinary invocation syntax differs from its canonical declaration"),
        }))
    }

    /// Read slot access from an authenticated call header. An ordinary async function's caller-visible
    /// mutable parameter lends its place exclusively to the selected future.
    pub(super) fn selected_input_access(
        &self,
        call: &InputCall,
        contract: Option<&crate::ownership_metadata::CheckedOwnershipContract>,
        slot: usize,
    ) -> Result<IncanInputAccess, &'static str> {
        let parameter = call.parameters.get(slot).ok_or("invocation parameter is absent")?;
        if call.kind == InputCallKind::Indirect
            && let Some((access, _)) = self.checked_function_input(&parameter.ty)
        {
            return Ok(access);
        }
        let access = crate::ownership_metadata::slot_input_access(contract, slot, &parameter.ty)?;
        if access == IncanInputAccess::Inferred
            && slot == 0
            && !parameter.is_mut
            && call.receiver == Some(crate::ast::Receiver::Immutable)
            && self.selected_equality_input_call(call.site).is_some()
            && self.is_standard_equality_operator(call.site)
        {
            return Ok(IncanInputAccess::InferredShared);
        }
        if access == IncanInputAccess::Inferred
            && call.kind == InputCallKind::Ordinary
            && parameter.is_mut
            && self.calls.body_ir_async_call_targets.get(&call.site) == Some(&call.callee)
        {
            return Ok(IncanInputAccess::Exclusive);
        }
        Ok(access)
    }

    /// A local without an ownership annotation may alias only a returned-view call's result: its loan is that call's
    /// result loan, keyed by the retained invocation, with its checked access over existing storage.
    fn validate_view_local(
        &self,
        graph: &flow::Graph,
        local: &CanonicalSymbolId,
        id: flow::LoanId,
    ) -> Result<(), &'static str> {
        if local.kind != SemanticSourceTargetKind::Local {
            return Err("local loan has no checked ownership annotation");
        }
        let loan = graph.loans.get(id.0).ok_or("returned view local has no result loan")?;
        // The builtin's selected method and the graph receiver prove this view. The ordinary-place profile may
        // discard its prospective callable header after building the graph.
        if super::builtins::selects_mutable_option_payload(self, loan.span) {
            let input = graph
                .invocations
                .get(&loan.span)
                .and_then(|invocation| invocation.receiver)
                .and_then(|receiver| graph.loans.get(receiver.0))
                .ok_or("mutable Option payload has no checked receiver loan")?;
            if !matches!(input.source.root, flow::Root::Binding(_))
                || loan.source != input.source
                || loan.parent != input.parent
                || loan.kind != flow::LoanKind::Exclusive
                || !loan.writable
            {
                return Err("mutable Option payload differs from its checked receiver loan");
            }
            return Ok(());
        }
        // `setdefault` returns an exclusive, writable view of the one entry its key selects in a dictionary place.
        if super::builtins::selects_dictionary_entry(self, loan.span) {
            if loan.kind != flow::LoanKind::Exclusive
                || !loan.writable
                || !matches!(loan.source.projection.last(), Some(flow::Projection::Element(_)))
            {
                return Err("setdefault entry differs from its checked dictionary loan");
            }
            return Ok(());
        }
        let call = self
            .protocols
            .explicit_input_calls
            .get(&loan.span)
            .filter(|_| graph.invocations.contains_key(&loan.span))
            .ok_or("local loan has no checked ownership annotation")?;
        let view = crate::ownership_metadata::returned_view(self.selected_input_contract(call)?)?
            .ok_or("returned view local names a call without a returned view")?;
        let expected = if view.access == incan_semantics_core::IncanInputAccess::Exclusive {
            flow::LoanKind::Exclusive
        } else {
            flow::LoanKind::Shared
        };
        if loan.kind != expected || !matches!(loan.source.root, flow::Root::Binding(_)) {
            return Err("returned view local differs from its callee's declared view");
        }
        Ok(())
    }

    /// Require the exact declaration, completed flow and matching canonical local facts before lowering uses an
    /// explicit input body. Ordinary bodies return no proof; a missing proof for an explicit obligation is an error.
    pub(crate) fn checked_input_body(
        &self,
        owner: &CanonicalSymbolId,
    ) -> Result<Option<CheckedInputBody<'_>>, &'static str> {
        // ---- Owning declaration and explicit obligations ----
        let required = self.declarations.ownership_contracts.contains_key(owner)
            || self.protocols.explicit_input_flow.contains_key(owner)
            || self.protocols.explicit_local_modes.has_owner(owner)
            || self.protocols.explicit_input_calls.has_owner(owner);
        if !required {
            return Ok(None);
        }
        let declaration = self
            .declarations
            .function_bindings_by_span
            .get(&owner.declaration_span)
            .into_iter()
            .chain(self.declarations.method_bindings_by_span.get(&owner.declaration_span))
            .chain(
                self.declarations
                    .body_ir_property_bindings
                    .get(&owner.declaration_span)
                    .map(|property| &property.callable),
            )
            .any(|binding| binding.identity.as_ref() == Some(owner))
            || (crate::closure_body::is_closure(owner)
                && self
                    .declarations
                    .nested_declaration_identities
                    .get(&owner.declaration_span)
                    == Some(owner));
        if !declaration {
            return Err("explicit input proof has no matching callable declaration");
        }

        // ---- Complete source-flow evidence ----
        let Some(InputFlow::Checked { graph, analysis }) = self.protocols.explicit_input_flow.get(owner) else {
            return Err("explicit input body has no completed source flow proof");
        };
        if &graph.owner != owner {
            return Err("explicit input graph belongs to another callable");
        }
        let ordinary_places = self.ordinary_place_body(owner);
        if graph.ordinary_place_aliases != ordinary_places {
            return Err("input body profile differs from its checked declaration");
        }
        if !analysis.settles(graph) || !analysis.conflicts.is_empty() {
            return Err("explicit input body has conflicting or foreign source flow evidence");
        }
        let closure_locals = locals::ClosureLocals::new(self, graph);
        if !ordinary_places {
            self.validate_input_invocations(owner, graph, &closure_locals)?;
        }

        // Current-source classifications are exact owner/type facts, checked here whether they are fresh or restored.
        for (span, value_use) in &graph.value_uses {
            if self.expr_type(*span) != Some(&value_use.value_type) {
                return Err("value-use classification differs from its checked source type");
            }
        }

        self.validate_local_loans(owner, graph)?;
        self.validate_owned_initializers(owner, graph)?;
        self.validate_local_modes(owner, graph)?;
        Ok(Some(CheckedInputBody {
            owner: owner.clone(),
            facts: self,
            graph,
            closure_locals,
            storage_ends: storage_ends::StorageEnds::new(graph, analysis),
            snapshot_captures: &analysis.snapshot_captures,
            aliased_reads: aliased_reads(graph, analysis),
            handed_over: analysis
                .handed_over
                .iter()
                .map(|&node| graph.nodes[node].span)
                .collect(),
        }))
    }

    /// Bind invocation loans to the selected canonical source signature. A graph's access tag cannot authorize a
    /// different callee, slot, receiver, or a contract unavailable to this checked body.
    fn validate_input_invocations(
        &self,
        owner: &CanonicalSymbolId,
        graph: &flow::Graph,
        closures: &locals::ClosureLocals<'_>,
    ) -> Result<(), &'static str> {
        let mut marker_roles = std::collections::BTreeSet::new();
        for (span, invocation) in &graph.invocations {
            let call = self
                .protocols
                .explicit_input_calls
                .get(span)
                .ok_or("invocation has no selected call facts")?;
            if call.owner.as_ref() != Some(owner)
                || call.callee != invocation.callee
                || call.receiver.is_some() != invocation.receiver_evaluation.is_some()
            {
                return Err("invocation differs from its checked caller or signature");
            }
            let result = self.expr_type(*span).ok_or("invocation result has no checked type")?;
            let contract = self.selected_input_contract(call)?;
            let required = call.kind == InputCallKind::Explicit
                && contract.is_some_and(|contract| {
                    contract.result_source.is_none()
                        && contract.modes.iter().all(|mode| mode.component.parameter.is_some())
                })
                && super::source::call_results::conditional_result(result);
            if invocation.result_requirement.as_ref() != required.then_some(result) {
                return Err("invocation has missing or mismatched generic result requirement");
            }
            let mut supplied = std::collections::BTreeSet::new();
            for argument in &invocation.arguments {
                if argument.slot >= call.parameters.len() || !supplied.insert(argument.slot) {
                    return Err("invocation differs from its checked caller or signature");
                }
            }
            if call
                .parameters
                .iter()
                .enumerate()
                .any(|(slot, parameter)| !supplied.contains(&slot) && !parameter.has_default)
            {
                return Err("invocation omits a required selected parameter");
            }
            if call.kind == InputCallKind::Indirect {
                for (slot, parameter) in call.parameters.iter().enumerate() {
                    let argument = invocation.arguments.iter().find(|argument| argument.slot == slot);
                    // A closure local passed to a function-typed parameter: checking admits a capturing closure only
                    // where its callee calls it and keeps it no longer.
                    let closure = matches!(parameter.ty, crate::symbols::ResolvedType::Function(..))
                        && argument.is_some_and(|argument| closure_argument(graph, argument));
                    let independent = argument.is_some_and(|argument| {
                        argument.access == IncanInputAccess::Inferred
                            && argument.source.is_none()
                            && argument.loan.is_none()
                            && argument.dependencies.is_empty()
                    });
                    if parameter.is_mut
                        || !(closure
                            || independent
                            || self.checked_function_input(&parameter.ty).is_some()
                            || self.checked_input_copy_value(owner, &parameter.ty)?
                            || (call.indirect_text_slot(slot)
                                && argument.is_some_and(|argument| callback_text_move(graph, argument))))
                    {
                        return Err("indirect invocation needs checked immutable input access");
                    }
                }
            }
            for index in std::iter::once(invocation.completion_node)
                .chain(
                    invocation
                        .receiver_evaluation
                        .iter()
                        .flat_map(|evaluation| [evaluation.start_node, evaluation.end_node]),
                )
                .chain(
                    invocation
                        .arguments
                        .iter()
                        .flat_map(|argument| [argument.evaluation.start_node, argument.evaluation.end_node]),
                )
            {
                if !marker_roles.insert(index) {
                    return Err("invocation marker fulfills more than one evaluation role");
                }
            }
            call_evaluation::validate_invocation_events(
                self,
                graph,
                closures,
                *span,
                invocation,
                &call.parameters,
                call.kind != InputCallKind::Indirect && call.receiver.is_none(),
            )?;
            validate_argument_accesses(self, call, contract, graph, invocation)?;
            self.validate_receiver_access(call, *span, invocation, graph)?;
        }
        Ok(())
    }

    /// Each local loan destination is a returned-view local, or a borrow annotation of this body whose loan has the
    /// annotation's kind and write permission over a stored binding.
    fn validate_local_loans(&self, owner: &CanonicalSymbolId, graph: &flow::Graph) -> Result<(), &'static str> {
        for (local, loan) in &graph.local_loans {
            let Some(mode) = self.protocols.explicit_local_modes.get(local) else {
                self.validate_view_local(graph, local, *loan)?;
                continue;
            };
            if &mode.owner != owner || local.kind != SemanticSourceTargetKind::Local {
                return Err("local loan annotation belongs to another declaration");
            }
            let loan = graph
                .loans
                .get(loan.0)
                .ok_or("local loan destination has no source loan")?;
            let expected = match mode.mode {
                OwnershipMode::Borrowed => flow::LoanKind::Shared,
                OwnershipMode::BorrowedMut => flow::LoanKind::Exclusive,
                _ => return Err("local loan destination does not declare a borrow"),
            };
            if loan.kind != expected || loan.writable != mode.writable {
                return Err("local loan permissions disagree with its checked annotation");
            }
            if !matches!(loan.source.root, flow::Root::Binding(_)) {
                return Err("local loan cannot retain a bounded invocation temporary");
            }
        }

        Ok(())
    }

    /// Each owned initializer belongs to an `Owned` annotation of this body with its checked value type, and reads a
    /// Copy source or moves any other.
    fn validate_owned_initializers(&self, owner: &CanonicalSymbolId, graph: &flow::Graph) -> Result<(), &'static str> {
        for (local, initializer) in &graph.owned_locals {
            let mode = self
                .protocols
                .explicit_local_modes
                .get(local)
                .ok_or("owned initializer has no checked annotation")?;
            if &mode.owner != owner
                || mode.mode != OwnershipMode::Owned
                || self.expr_type(initializer.initializer) != Some(&mode.value_type)
            {
                return Err("owned initializer differs from its checked owner or value type");
            }
            if let Some(index) = initializer.access_node {
                let node = graph
                    .nodes
                    .get(index)
                    .ok_or("owned initializer has no checked source event")?;
                let flow::Event::Access { access, .. } = node.event else {
                    return Err("owned initializer has no read or transfer event");
                };
                let copy = self.checked_input_copy_value(owner, &mode.value_type)?;
                if (copy && access != flow::Access::Read) || (!copy && access != flow::Access::Move) {
                    return Err("owned initializer access differs from its checked Copy or transfer contract");
                }
            }
        }

        Ok(())
    }

    /// Each local ownership annotation of this body names its checked value declaration, and its borrow or owned
    /// mode has the loan destination or retained initializer it requires.
    fn validate_local_modes(&self, owner: &CanonicalSymbolId, graph: &flow::Graph) -> Result<(), &'static str> {
        for (local, mode) in self.protocols.explicit_local_modes.of(owner) {
            if local.kind != SemanticSourceTargetKind::Local
                || self.resolved_write_identity(local.declaration_span, &local.declaration_name) != Some(local)
                || !mode.declares(self.resolved_write_type(local.declaration_span, &local.declaration_name))
            {
                return Err("local ownership annotation has no matching checked value declaration");
            }
            match mode.mode {
                OwnershipMode::Borrowed | OwnershipMode::BorrowedMut if !graph.local_loans.contains_key(local) => {
                    return Err("local borrow annotation has no source loan destination");
                }
                OwnershipMode::Owned if !graph.owned_locals.contains_key(local) => {
                    return Err("owned local annotation has no retained initializer");
                }
                OwnershipMode::Reference => {
                    return Err("returned local dependencies require a later ownership stage");
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The receiver of a checked invocation holds the loan its selected method's receiver mode grants, or is owned by
    /// a native value signature.
    fn validate_receiver_access(
        &self,
        call: &InputCall,
        span: crate::ast::Span,
        invocation: &flow::Invocation,
        graph: &flow::Graph,
    ) -> Result<(), &'static str> {
        if let Some(id) = invocation.receiver {
            let loan = graph.loans.get(id.0).ok_or("invocation receiver loan is absent")?;
            let mutable = call.receiver == Some(crate::ast::Receiver::Mutable);
            let expected = if mutable {
                flow::LoanKind::Exclusive
            } else {
                flow::LoanKind::Shared
            };
            if loan.kind != expected || loan.writable != mutable {
                return Err("invocation receiver access differs from the selected method");
            }
        } else if invocation.receiver_owned {
            if !self.native_value_receiver(span) {
                return Err("owned receiver is not selected by a native value signature");
            }
        } else if call.receiver.is_some() {
            return Err("invocation receiver has no access proof");
        }
        Ok(())
    }
}

/// A callback's inferred text slot consumes the whole source local named by its current-source move fact.
fn callback_text_move(graph: &flow::Graph, argument: &flow::InvocationArgument) -> bool {
    matches!(&argument.source, Some(place)
        if place.projection.is_empty()
            && matches!(&place.root, flow::Root::Binding(local) if local.kind == SemanticSourceTargetKind::Local))
        && argument.access == incan_semantics_core::IncanInputAccess::Owned
        && graph.value_uses.get(&argument.span).is_some_and(|value_use| {
            value_use.kind == flow::ValueUseKind::Move
                && matches!(value_use.accesses.as_slice(), [access]
                    if Some(&access.place) == argument.source.as_ref() && access.through.is_none())
        })
}

/// Each argument of a checked invocation has the access its selected parameter grants, or is an inferred slot the
/// checker classified as a move, or is an inferred `mut` slot that borrows its caller's place exclusively. A loan
/// writes only through an exclusive mutable parameter. Returns the first difference as the refusal.
fn validate_argument_accesses(
    facts: &TypeCheckInfo,
    call: &InputCall,
    contract: Option<&crate::ownership_metadata::CheckedOwnershipContract>,
    graph: &flow::Graph,
    invocation: &flow::Invocation,
) -> Result<(), &'static str> {
    use incan_semantics_core::IncanInputAccess;
    for argument in &invocation.arguments {
        let access = facts.selected_input_access(call, contract, argument.slot)?;
        let parameter = call
            .parameters
            .get(argument.slot)
            .ok_or("invocation parameter is absent")?;
        let classified_move = graph
            .value_uses
            .get(&argument.span)
            .is_some_and(|value_use| value_use.kind == flow::ValueUseKind::Move);
        let write_through = access == IncanInputAccess::Inferred
            && parameter.is_mut
            && argument.access == IncanInputAccess::Exclusive
            && argument.loan.is_some();
        if argument.access != access
            && !(access == IncanInputAccess::Inferred && argument.access == IncanInputAccess::Owned && classified_move)
            && !write_through
        {
            return Err("invocation argument access differs from the selected parameter");
        }
        if let Some(id) = argument.loan {
            let loan = graph.loans.get(id.0).ok_or("invocation argument loan is absent")?;
            let writable = argument.access == IncanInputAccess::Exclusive && parameter.is_mut;
            if writable != loan.writable {
                return Err("invocation argument write permission differs from the selected parameter");
            }
        }
    }
    Ok(())
}

/// Authenticate an instantiated ordinary call against its selected declaration without comparing open type
/// variables to their closed call-site types. Expression checking already proved those type substitutions; this
/// boundary owns only the parameter slots and passing shape consumed by the source-flow graph.
fn ordinary_header_matches(
    declared: &[crate::symbols::CallableParam],
    selected: &[crate::symbols::CallableParam],
) -> bool {
    declared.len() == selected.len()
        && declared.iter().zip(selected).all(|(declared, selected)| {
            declared.name == selected.name
                && declared.kind == selected.kind
                && declared.has_default == selected.has_default
                && declared.is_mut == selected.is_mut
                && declared.is_partial_preset == selected.is_partial_preset
        })
}

/// Whether a free function's selected slot types are its declared ones. A native borrow slot takes its access from
/// its mode, whatever instantiates its referent (RFC 164). A generic function's selected header replaces each of its
/// own type parameters by one type across every slot, as the call binder did; any other difference is an adapter
/// the source-flow graph does not describe.
pub(super) fn instantiated_header_matches(
    declared: &[crate::symbols::CallableParam],
    selected: &[crate::symbols::CallableParam],
) -> bool {
    use crate::symbols::ResolvedType::{Ref, RefMut};
    let mut instantiation = BTreeMap::new();
    declared.iter().zip(selected).all(|(declared, selected)| {
        matches!((&declared.ty, &selected.ty), (Ref(_), Ref(_)) | (RefMut(_), RefMut(_)))
            || instantiates(&declared.ty, &selected.ty, &mut instantiation)
    })
}

/// Whether `selected` is `declared` with each type parameter replaced by the type it was first bound to.
fn instantiates<'a>(
    declared: &'a crate::symbols::ResolvedType,
    selected: &'a crate::symbols::ResolvedType,
    instantiation: &mut BTreeMap<&'a str, &'a crate::symbols::ResolvedType>,
) -> bool {
    use crate::symbols::ResolvedType as Type;
    let each = |declared: &'a [Type], selected: &'a [Type], instantiation: &mut BTreeMap<&'a str, &'a Type>| {
        declared.len() == selected.len()
            && declared
                .iter()
                .zip(selected)
                .all(|(declared, selected)| instantiates(declared, selected, instantiation))
    };
    match (declared, selected) {
        (Type::TypeVar(name), _) => *instantiation.entry(name.as_str()).or_insert(selected) == selected,
        (Type::Generic(left, declared), Type::Generic(right, selected)) => {
            left == right && each(declared, selected, instantiation)
        }
        (Type::Tuple(declared), Type::Tuple(selected)) => each(declared, selected, instantiation),
        (Type::FrozenList(declared), Type::FrozenList(selected))
        | (Type::FrozenSet(declared), Type::FrozenSet(selected))
        | (Type::TypeToken(declared), Type::TypeToken(selected))
        | (Type::Ref(declared), Type::Ref(selected))
        | (Type::RefMut(declared), Type::RefMut(selected)) => instantiates(declared, selected, instantiation),
        (Type::FrozenDict(key, value), Type::FrozenDict(selected_key, selected_value)) => {
            instantiates(key, selected_key, instantiation) && instantiates(value, selected_value, instantiation)
        }
        (Type::Function(declared, result), Type::Function(selected, selected_result)) => {
            ordinary_header_matches(declared, selected)
                && declared
                    .iter()
                    .zip(selected.iter())
                    .all(|(declared, selected)| instantiates(&declared.ty, &selected.ty, instantiation))
                && instantiates(result, selected_result, instantiation)
        }
        _ => declared == selected,
    }
}

/// Whether an invocation argument passes a closure local: its source read is of the closure local itself.
pub(super) fn closure_argument(graph: &flow::Graph, argument: &flow::InvocationArgument) -> bool {
    let Some(flow::Event::Access {
        place, through: None, ..
    }) = argument
        .evaluation
        .source_node
        .and_then(|index| graph.nodes.get(index))
        .map(|node| &node.event)
    else {
        return false;
    };
    place.projection.is_empty()
        && graph
            .closures
            .values()
            .any(|closure| matches!(&place.root, flow::Root::Binding(local) if closure.local.as_ref() == Some(local)))
}

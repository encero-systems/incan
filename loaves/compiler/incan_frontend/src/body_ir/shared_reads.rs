//! Pass ordinary immutable parameters through shared storage, then publish that decision in the callable signature
//! before the executable ABI is consumed. Owned snapshots, mutable uses and escaping values materialize at the
//! operation that requires independent storage. A parameter its body consumes on any path keeps its by-value input, so
//! a caller's last use still moves it.

use crate::body_ir::ContextModules;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::{CanonicalSymbolId, IncanPrimitiveType, IncanType, bir};
use crate::typechecker::TypeCheckInfo;
use incan_lang::lang::builtins::{BuiltinFnId, BuiltinMethodId};
use incan_lang::lang::surface::{
    bytes_methods::BytesMethodId, dict_methods::DictMethodId, list_methods::ListMethodId,
    option_methods::OptionMethodId, result_methods::ResultMethodId, set_methods::SetMethodId,
};
use incan_lang::lang::types::collections::CollectionTypeId;

mod call_copies;
mod call_proofs;
mod callable_slots;
mod carrier_components;
mod carrier_reads;
mod closure_reads;
mod consumed_reads;
mod cursor_reads;
mod derived_reads;
mod ended_loans;
mod lookup_reads;
mod loop_reads;
pub(super) mod match_reads;
mod owned_inputs;
mod place_reads;
mod published_reads;
mod read_rules;
mod settlement;
mod stored_walker;
mod string_parameter_reads;
mod table_views;
mod whole_lists;

use closure_reads::FrameClosures;
use derived_reads::{
    derived_temporaries_are_read_only, lend_temporaries, observing_temporaries, retain_shared_temporaries,
    temporary_is_read_only,
};
use match_reads::pattern_is_read_only;
pub(super) use owned_inputs::plain_collection_input;
use place_reads::{argument_uses, borrowed, place_uses, projection_uses, scalar_projection, uses};
use read_rules::readonly;
use string_parameter_reads::retain_shared_call_temporaries;

type Candidate = (usize, usize, usize);

/// One canonical callable's already checked storage signature, in the callable's own type parameters.
struct Signature {
    identity: CanonicalSymbolId,
    /// The binders a call's type arguments close, in declaration order. A method's owner contributes none.
    type_parameters: Vec<String>,
    arguments: Vec<IncanType>,
    parameters: Vec<SignatureParameter>,
}

/// Canonical callable signatures grouped once by identity so each fixed-point call check visits only matching
/// declarations. Multiple entries remain visible because an ambiguous exact or generic signature must still refuse.
struct Signatures {
    by_identity: HashMap<CanonicalSymbolId, Vec<Signature>>,
}

/// One nominal layout's type parameters and any arguments that close its nongeneric runtime surface.
struct FieldOwner {
    parameters: Vec<String>,
    native_arguments: Vec<IncanType>,
}

/// One canonical field's type template and the frame its type variables belong to.
struct FieldType {
    owner: usize,
    ty: IncanType,
}

/// Checked field types grouped by canonical member identity. Repeated inherited layouts remain visible so a
/// conflicting projection refuses instead of choosing whichever declaration was collected first.
struct FieldTypes<'a> {
    by_identity: HashMap<CanonicalSymbolId, Vec<FieldType>>,
    owners: Vec<FieldOwner>,
    /// Available closed native loop-item layouts. A conflict between model and enum storage refuses the loan.
    native_loop_items: HashMap<CanonicalSymbolId, Option<incan_semantics_core::SemanticSourceTargetKind>>,
    places: crate::typechecker::LendingPlaces<'a>,
}

impl<'a> FieldTypes<'a> {
    /// Collect the exact field contracts available to the bodies participating in this analysis.
    fn collect(modules: &[bir::BodyIrModule], context: ContextModules<'_>, facts: &[&'a TypeCheckInfo]) -> Self {
        use incan_semantics_core::SemanticSourceTargetKind::{Enum, Model};

        let mut fields = Self {
            by_identity: HashMap::new(),
            owners: Vec::new(),
            native_loop_items: HashMap::new(),
            places: crate::typechecker::LendingPlaces::new(facts),
        };
        for module in context.iter().chain(modules) {
            for declaration in &module.nominal_declarations {
                fields.record_layout(declaration);
                if !declaration.fields.is_empty()
                    && declaration.type_parameters.is_empty()
                    && declaration.type_parameter_count == 0
                    && declaration.native_type_arguments.is_empty()
                {
                    fields.record_native_loop_item(
                        &declaration.canonical,
                        &declaration.name,
                        &declaration.native_item,
                        Model,
                    );
                }
            }
            for declaration in &module.enum_declarations {
                if !declaration.variants.is_empty()
                    && declaration.type_parameters.is_empty()
                    && declaration.native_type_arguments.is_empty()
                {
                    fields.record_native_loop_item(
                        &declaration.canonical,
                        &declaration.name,
                        &declaration.native_item,
                        Enum,
                    );
                }
            }
        }
        fields
    }

    /// Share a nominal's parameter frame across every field with a checked declaration identity.
    fn record_layout(&mut self, declaration: &bir::NominalDeclaration) {
        if declaration.field_identities.is_empty() || declaration.field_types.is_empty() {
            return;
        }
        let owner = self.owners.len();
        self.owners.push(FieldOwner {
            parameters: declaration.type_parameters.clone(),
            native_arguments: declaration.native_type_arguments.clone(),
        });
        for (identity, ty) in declaration.field_identities.iter().zip(&declaration.field_types) {
            self.by_identity
                .entry(identity.clone())
                .or_default()
                .push(FieldType { owner, ty: ty.clone() });
        }
    }

    /// Authenticate native storage once per identity. A repeated declaration requires no new path or owned key.
    fn record_native_loop_item(
        &mut self,
        identity: &CanonicalSymbolId,
        name: &str,
        item: &str,
        layout: incan_semantics_core::SemanticSourceTargetKind,
    ) {
        let incan_semantics_core::SymbolOrigin::RustCrate(path) = &identity.origin else {
            return;
        };
        if name != item || !name.split("::").eq(path.iter().map(String::as_str)) {
            return;
        }
        if let Some(previous) = self.native_loop_items.get_mut(identity) {
            if previous.as_ref() != Some(&layout) {
                *previous = None;
            }
        } else if bir::native_nominal_item(identity).is_some() {
            self.native_loop_items.insert(identity.clone(), Some(layout));
        }
    }

    /// Close one selected field against its checked owner type, declining missing or conflicting retained layouts.
    fn projected(&self, identity: &CanonicalSymbolId, owner: &IncanType) -> Option<IncanType> {
        let generic_arguments = match owner {
            IncanType::Generic { args, .. } => Some(args.as_slice()),
            IncanType::Named(_) => None,
            _ => return None,
        };
        let mut resolved = self.by_identity.get(identity)?.iter().filter_map(|field| {
            let owner = &self.owners[field.owner];
            let arguments = generic_arguments.unwrap_or(&owner.native_arguments);
            (owner.parameters.len() == arguments.len())
                .then(|| super::enum_types::close_payload_type(&field.ty, &owner.parameters, arguments))
        });
        let selected = resolved.next()?;
        resolved.all(|other| other == selected).then_some(selected)
    }
}

impl FromIterator<Signature> for Signatures {
    /// Build the read-only lookup without choosing between potentially conflicting declarations.
    fn from_iter<T: IntoIterator<Item = Signature>>(signatures: T) -> Self {
        let mut by_identity: HashMap<CanonicalSymbolId, Vec<Signature>> = HashMap::new();
        for signature in signatures {
            by_identity
                .entry(signature.identity.clone())
                .or_default()
                .push(signature);
        }
        Self { by_identity }
    }
}

impl Signatures {
    /// Whether every declaration a call can select only calls the callback at argument `index`, so the call keeps
    /// nothing of it. This is a declared fact, independent of which inputs settle as lent.
    fn only_calls(&self, callee: &bir::Callee, index: usize) -> bool {
        call_argument_slot(callee, index).is_some_and(|(identity, _, slot)| {
            self.by_identity.get(identity).is_some_and(|declarations| {
                declarations.iter().all(|declaration| {
                    declaration
                        .parameters
                        .get(slot)
                        .is_some_and(|parameter| parameter.callback_does_not_escape)
                })
            })
        })
    }
}

/// One callable input's value type and its single checked access decision.
#[derive(Clone, PartialEq)]
struct SignatureParameter {
    ty: IncanType,
    access: incan_semantics_core::IncanInputAccess,
    candidate: Option<Candidate>,
    /// An ordinary ABI may already lend a collection even without an inferred-shared tag.
    transfers: bool,
    callback_does_not_escape: bool,
    /// Whether the callable takes a list here as a reference to the list, never as a slice of it.
    whole_list: bool,
    /// Whether the callable's result may hold a loan of this input: a declared returned view or result dependency
    /// names it, the callable is deferred, or no checked frame says otherwise.
    result_holds_loan: bool,
}

impl SignatureParameter {
    /// Resolve this slot's current fixed-point hypothesis without rebuilding its containing signature.
    fn access(&self, candidates: &HashSet<Candidate>) -> incan_semantics_core::IncanInputAccess {
        if self.candidate.is_some_and(|candidate| candidates.contains(&candidate)) {
            incan_semantics_core::IncanInputAccess::InferredShared
        } else {
            self.access
        }
    }

    /// Whether this slot receives shared access under the current hypothesis.
    fn takes_loan(&self, candidates: &HashSet<Candidate>) -> bool {
        matches!(self.ty, IncanType::Ref(_)) || self.access(candidates).is_shared()
    }
}

/// A read-only proof is local to one frame and never grants an escaping or exclusive loan.
#[derive(Clone, Copy)]
struct ReadContext<'a> {
    locals: &'a [bir::LocalDecl],
    signatures: &'a Signatures,
    field_types: &'a FieldTypes<'a>,
    candidates: &'a HashSet<Candidate>,
    /// The closures this frame only calls ([`closure_reads::frame_closures`]).
    closures: &'a HashSet<bir::LocalId>,
    local: bir::LocalId,
    cursor: bool,
    derived: bool,
}

/// Retain native cursors, pass ordinary immutable parameters through shared storage and rewrite every caller from the
/// resulting signatures. A function-item closure remains the declared by-value callable adapter: only its internal
/// call lends the wrapper's owned argument to the inferred-shared target.
pub(super) fn retain_modules(modules: &mut [bir::BodyIrModule], context: ContextModules<'_>) {
    retain_modules_with_selected(modules, context, &HashSet::new());
}

/// Retain shared-read representation for fresh owners while selected final bodies remain immutable context.
pub(super) fn retain_modules_with_selected(
    modules: &mut [bir::BodyIrModule],
    context: ContextModules<'_>,
    selected: &HashSet<CanonicalSymbolId>,
) {
    retain_modules_with_namespaces(modules, context, selected, &[], &[]);
}

/// A namespace owns the settled ABI of all its bodies. Re-running inference over its rewritten reads can
/// lend an input that its published native plan takes by value. Its signatures still constrain fresh callers.
pub(super) fn retain_modules_with_namespaces(
    modules: &mut [bir::BodyIrModule],
    context: ContextModules<'_>,
    selected: &HashSet<CanonicalSymbolId>,
    restored: &[bool],
    type_infos: &[&TypeCheckInfo],
) {
    callable_slots::retain(modules, context, selected, restored);
    let no_candidates = HashSet::new();
    let field_types = FieldTypes::collect(modules, context, type_infos);
    let signatures = collect_signatures(modules, context);
    let closures = FrameClosures::collect(modules, &signatures);
    for (index, module) in modules.iter_mut().enumerate() {
        if restored.get(index) == Some(&true) {
            continue;
        }
        for body in &mut module.bodies {
            if super::body_is_selected(body, selected) {
                continue;
            }
            cursor_reads::retain_cursors(body, &signatures, &field_types, &no_candidates);
        }
    }

    // Fresh inference uses the never-consumed rule. While compatible published callables can retain the base ABI,
    // a published callable also keeps each shared input the base's read-only rule lends under its own hypothesis.
    let walker = stored_walker::borrowed_parameters(modules, context, selected, restored);
    let fixed = modules.iter().map(FixedFrames::collect).collect::<Vec<_>>();
    let base = candidate_parameters(modules, &fixed, selected, restored, InputRule::Base);
    let mut published = published_reads::read_only_parameters(modules, &signatures, &field_types, &closures, base)
        .into_iter()
        .filter(|&(module_index, body_index, _)| published_body(modules, module_index, body_index))
        .collect::<HashSet<_>>();
    published.extend(walker);
    let mut candidates = candidate_parameters(modules, &fixed, selected, restored, InputRule::NeverConsumed);
    candidates.extend(published.iter().copied());
    consumed_reads::refuse_consumed_parameters(
        modules,
        &signatures,
        &field_types,
        &closures,
        &published,
        &mut candidates,
    );

    for (module_index, body_index, parameter_index) in &candidates {
        if let Some(body) = modules
            .get_mut(*module_index)
            .and_then(|module| module.bodies.get_mut(*body_index))
        {
            retain_shared_parameter(body, *parameter_index, &signatures, &field_types, &candidates);
        }
    }
    owned_inputs::retain_owned_inputs(
        modules,
        &fixed,
        &signatures,
        &field_types,
        selected,
        restored,
        &closures,
        &candidates,
    );
    whole_lists::keep_whole_lists(modules, &signatures, &candidates, &|index, body| {
        restored.get(index) != Some(&true)
            && !super::body_is_selected(body, selected)
            && !body.is_async
            && fixed.get(index).is_some_and(|fixed| fixed.owns_inputs(body))
    });
    for (index, module) in modules.iter_mut().enumerate() {
        if restored.get(index) == Some(&true) {
            continue;
        }
        for (position, body) in module.bodies.iter_mut().enumerate() {
            if super::body_is_selected(body, selected) {
                continue;
            }
            let closures = closures.of(index, position);
            if let Some(receiver) = shared_receiver(body) {
                retain_shared_temporaries(body, receiver, &signatures, &field_types, &candidates);
            }
            match_reads::settle_input_payloads(body, &signatures, &field_types, &candidates, closures);
            carrier_reads::lend_results(body, &signatures, &field_types, &candidates);
            lookup_reads::lend_lookups(body, &signatures, &field_types, &candidates, closures);
            match_reads::retain_borrowed_payload_bindings(body, &signatures, &field_types, &candidates, closures);
            loop_reads::retain_borrowed_loop_items(body, &signatures, &field_types, &candidates, closures);
            retain_body_calls(
                body,
                &signatures,
                &field_types,
                &candidates,
                closures,
                type_infos.get(index).copied(),
            );
        }
        // A stored function value uses the same checked forwarder as an ordinary body.
        for storage in &mut module.static_declarations {
            if matches!(storage.ty, IncanType::Function { .. })
                && let bir::StaticInitializer::Computed(body) = &mut storage.initial
            {
                let closures = closure_reads::frame_closures(body, &signatures);
                carrier_reads::lend_results(body, &signatures, &field_types, &candidates);
                retain_body_calls(
                    body,
                    &signatures,
                    &field_types,
                    &candidates,
                    &closures,
                    type_infos.get(index).copied(),
                );
            }
        }
    }
}

/// The shared receiver a synchronous frame reads its fields through. A suspended frame keeps its field reads owned,
/// because a loan must not be held across a suspension.
fn shared_receiver(body: &bir::Body) -> Option<bir::LocalId> {
    let receiver = body.params.first()?.local;
    (!body.is_async
        && !body.is_generator()
        && matches!(
            body.locals.get(receiver.index())?.origin,
            bir::LocalOrigin::Receiver { mutable: false }
        ))
    .then_some(receiver)
}

/// Publish one inferred decision in both the executable slot and any already admitted checked-input profile. The
/// profile remains the authority for explicit inputs and returned views, so its complete slot inventory must not
/// drift merely because this later whole-body analysis refined an ordinary input.
fn retain_shared_parameter(
    body: &mut bir::Body,
    parameter_index: usize,
    signatures: &Signatures,
    field_types: &FieldTypes,
    candidates: &HashSet<Candidate>,
) {
    let Some(local) = body.params.get(parameter_index).map(|parameter| parameter.local) else {
        return;
    };
    retain_shared_temporaries(body, local, signatures, field_types, candidates);
    let Some(parameter) = body.params.get_mut(parameter_index) else {
        return;
    };
    parameter.input_access = incan_semantics_core::IncanInputAccess::InferredShared;
    if let Some(retained) = body
        .checked_input_profile
        .as_mut()
        .and_then(|profile| profile.parameters.get_mut(parameter_index))
        && retained.slot == parameter_index
    {
        retained.access = incan_semantics_core::IncanInputAccess::InferredShared;
    }
}

/// Select every ordinary non-Copy input whose source contract leaves access inferred, under `rule`. The base rule
/// selects every eligible callable's inputs for the read-only fixed point (`published_reads`); the never-consumed rule
/// selects them too, published or not, since an explicit ownership contract is the only override. Such a frame receives
/// shared storage because the binding is immutable; a move, store, return or owned call inside it materializes the
/// independent value at that operation, unless the body consumes the input on any path (`consumed_reads`). Frames
/// whose passing is fixed elsewhere ([`FixedFrames`]) keep their authored ABI. A generic frame follows the same rules:
/// its plain `T` input is duckborrowed like any other plain input (RFC 164).
fn candidate_parameters(
    modules: &[bir::BodyIrModule],
    fixed: &[FixedFrames],
    selected: &HashSet<CanonicalSymbolId>,
    restored: &[bool],
    rule: InputRule,
) -> HashSet<Candidate> {
    let mut candidates = HashSet::new();
    let copy_nominals = copy_nominal_identities(modules);
    for (module_index, (module, fixed)) in modules.iter().zip(fixed).enumerate() {
        if restored.get(module_index) == Some(&true) {
            continue;
        }
        for (body_index, body) in module.bodies.iter().enumerate() {
            if super::body_is_selected(body, selected) || !fixed.chooses_inputs(body) {
                continue;
            }
            for (parameter_index, parameter) in body.params.iter().enumerate() {
                let comparison_operand = parameter_index == 1
                    && body
                        .canonical
                        .as_ref()
                        .is_some_and(|identity| fixed.comparisons.contains(identity));
                if parameter_is_candidate(body, parameter, rule, &copy_nominals, comparison_operand) {
                    candidates.insert((module_index, body_index, parameter_index));
                }
            }
        }
    }
    candidates
}

/// The frames of one module whose input passing is fixed outside their own bodies: checked trait implementations
/// other than authored standard comparisons, whose second operand may still be lent because native comparison
/// bridges forward to its settled operand, the methods a partial targets, whose retained partial frame has already
/// copied that parameter surface, and decorated declarations.
struct FixedFrames {
    trait_implementations: HashSet<CanonicalSymbolId>,
    comparisons: HashSet<CanonicalSymbolId>,
    partial_targets: HashSet<CanonicalSymbolId>,
    decorated: HashSet<CanonicalSymbolId>,
}

impl FixedFrames {
    /// Index one module's trait implementations and method partial targets once per settlement.
    fn collect(module: &bir::BodyIrModule) -> Self {
        let mut trait_implementations = HashSet::new();
        let mut comparisons = HashSet::new();
        for implementation in &module.trait_implementations {
            if super::source_comparison::authored_comparison(implementation) {
                comparisons.insert(implementation.implementation.clone());
            } else {
                trait_implementations.insert(implementation.implementation.clone());
            }
        }
        let partial_targets = module
            .nominal_declarations
            .iter()
            .flat_map(|declaration| &declaration.method_partial_defaults)
            .map(|partial| partial.target.clone())
            .collect();
        let decorated = module
            .decorated_bindings
            .iter()
            .filter_map(|binding| binding.original_body.canonical.clone())
            .collect();
        Self {
            trait_implementations,
            comparisons,
            partial_targets,
            decorated,
        }
    }

    /// Whether a frame chooses its own read-only input passing: a synchronous frame whose own body decides how it
    /// takes its inputs. An async frame's future captures its inputs at their declared storage.
    fn chooses_inputs(&self, body: &bir::Body) -> bool {
        !body.is_async && self.decides_passing(body)
    }

    /// Whether a frame's own body decides how it takes its inputs: a non-generator body without native attributes
    /// that is neither a trait slot, a partial target nor a trait default over the open receiver. Open trait slots
    /// and their checked implementations keep the trait's authored ABI because an implementation body cannot refine
    /// that contract independently.
    fn decides_passing(&self, body: &bir::Body) -> bool {
        !body.is_generator()
            && body.native_attributes.is_empty()
            && body.canonical.as_ref().is_none_or(|identity| {
                !self.trait_implementations.contains(identity) && !self.partial_targets.contains(identity)
            })
            && !has_open_trait_receiver(body)
    }

    /// Whether a frame may take a consumed collection input owned: its own body decides its passing, synchronous or
    /// async, and its signature is no trait default's or authored standard comparison's, whose operands keep the
    /// trait's slot, nor a decorated declaration's, which matches the decorated value's stored signature. An async
    /// frame's future then owns the collection it consumes.
    fn owns_inputs(&self, body: &bir::Body) -> bool {
        self.decides_passing(body)
            && body.trait_default_instantiation.is_none()
            && body
                .canonical
                .as_ref()
                .is_none_or(|identity| !self.comparisons.contains(identity) && !self.decorated.contains(identity))
    }
}

/// The models, classes, newtypes and enums these modules declare whose checked derives include `Copy`.
fn copy_nominal_identities(modules: &[bir::BodyIrModule]) -> HashSet<CanonicalSymbolId> {
    modules
        .iter()
        .flat_map(|module| {
            let nominals = module
                .nominal_declarations
                .iter()
                .filter(|declaration| super::places_and_ownership::derives_copy(&declaration.derives))
                .map(|declaration| declaration.canonical.clone());
            let enums = module
                .enum_declarations
                .iter()
                .filter(|declaration| super::places_and_ownership::derives_copy(&declaration.derives))
                .map(|declaration| declaration.canonical.clone());
            nominals.chain(enums)
        })
        .collect()
}

/// Whether `ty` names one of `copy_nominals` through the body's retained identity, never its spelling. Such a value is
/// copied in as a scalar is, so lending it would only turn each owned use into a clone of the referent.
fn is_copy_nominal(body: &bir::Body, ty: &IncanType, copy_nominals: &HashSet<CanonicalSymbolId>) -> bool {
    matches!(ty, IncanType::Named(name) | IncanType::Generic { base: name, .. } if body
        .named_type_identities
        .get(name)
        .is_some_and(|identity| copy_nominals.contains(identity)))
}

/// Whether this is a trait-owned default body whose receiver is still the open `Self` contract. Abstract trait
/// methods have no body; concrete adopters are excluded separately through the checked implementation registry.
fn has_open_trait_receiver(body: &bir::Body) -> bool {
    body.params.first().is_some_and(|parameter| {
        parameter.ty == IncanType::SelfType
            && body
                .locals
                .get(parameter.local.index())
                .is_some_and(|local| matches!(local.origin, bir::LocalOrigin::Receiver { .. }))
    })
}

/// Which rule selects an input for shared access: the base's read-only rule, whose lent inputs a published callable
/// also keeps, or the never-consumed rule every callable follows.
#[derive(Clone, Copy, PartialEq)]
enum InputRule {
    Base,
    NeverConsumed,
}

/// Whether this body's declaration is published (`pub`): another module, package or Rust caller can name it, so its
/// parameter passing is part of its signature.
pub(super) fn published_body(modules: &[bir::BodyIrModule], module_index: usize, body_index: usize) -> bool {
    modules.get(module_index).is_some_and(|module| {
        module
            .bodies
            .get(body_index)
            .and_then(|body| body.canonical.as_ref())
            .is_some_and(|identity| module.published_callables.contains(identity))
    })
}

/// Keep receivers, rest packs, defaults, explicit modes, mutable inputs and Copy values (scalars, and the nominals in
/// `copy_nominals`) and type parameters the body calls (`called_type_parameter`) on their established passing rules.
/// Under the base rule every other type except an explicit reference carrier and callable storage may borrow. Under
/// the never-consumed rule only a checked type that lowering gives a shared executable form
/// (`IncanType::has_shared_executable_form`) may, because lowering materializes its owned uses, and a type parameter,
/// which each instantiation lends in its argument's shared form. A stored shared callable can also lend when the
/// checked call graph proves that it never transfers out of its caller's storage. A callable used directly as a
/// nonescaping callback already has a borrowed calling convention and needs no additional loan. Defaults need a
/// retained invocation owner before they can publish a borrowed parameter contract.
fn parameter_is_candidate(
    body: &bir::Body,
    parameter: &bir::CallableParam,
    rule: InputRule,
    copy_nominals: &HashSet<CanonicalSymbolId>,
    comparison_operand: bool,
) -> bool {
    let ty = declaring_parameter_type(body, parameter);
    let shareable = match rule {
        InputRule::Base => !matches!(
            ty.callable_view_signature(),
            IncanType::Ref(_) | IncanType::RefMut(_) | IncanType::Function { .. } | IncanType::SelfType
        ),
        InputRule::NeverConsumed => {
            ty.has_shared_executable_form()
                || matches!(ty, IncanType::TypeVar(_))
                || (matches!(ty, IncanType::Generic { base, .. } if base == incan_semantics_core::OWNED_CALLABLE_STORAGE)
                    && !only_called_parameter(body, parameter))
                || (comparison_operand && matches!(ty, IncanType::Generic { .. }))
        }
    };
    parameter.input_access == incan_semantics_core::IncanInputAccess::Inferred
        && parameter.kind == incan_semantics_core::IncanCallableParamKind::Normal
        && body
            .params
            .iter()
            .all(|input| input.kind == incan_semantics_core::IncanCallableParamKind::Normal)
        && (comparison_operand || matches!(parameter.default, bir::CallableParamDefault::Required))
        && !parameter.mutable
        && !parameter.native_owned
        && !ty.abi_v0_facts().ownership.is_trivially_copy()
        && !is_copy_nominal(body, ty, copy_nominals)
        && shareable
        && !called_type_parameter(body, parameter)
        && !body
            .locals
            .get(parameter.local.index())
            .is_some_and(|local| matches!(local.origin, bir::LocalOrigin::Receiver { .. }))
}

/// Whether `parameter` is a type parameter its body calls as a Callable. Its arguments are callable storage, which
/// each instantiation passes by value, and an omitted argument's default is selected through that by-value slot.
fn called_type_parameter(body: &bir::Body, parameter: &bir::CallableParam) -> bool {
    matches!(parameter.ty, IncanType::TypeVar(_))
        && body
            .callable_representation
            .as_ref()
            .is_some_and(|representation| representation.closure_holding_parameters.contains(&parameter.local))
}

/// Finalize only this body's call-loan operands from selected final signatures, including its lexical closures and
/// generators. Callee signature production and shared-loan group settlement have already finished.
fn retain_body_calls(
    body: &mut bir::Body,
    signatures: &Signatures,
    field_types: &FieldTypes,
    candidates: &HashSet<Candidate>,
    closures: &HashSet<bir::LocalId>,
    facts: Option<&TypeCheckInfo>,
) {
    closure_reads::retain(body, signatures, field_types, candidates, closures);
    retain_shared_call_temporaries(body, signatures, field_types, candidates, facts);
    let locals = &mut body.locals;
    let mut visited = 0;
    let mut ended = Vec::new();
    let mut copies = HashMap::new();
    walk_calls_mut(&mut Arc::make_mut(&mut body.block).stmts, &mut |statement| {
        closure_reads::retain_function_item_adapter(statement, locals, signatures, candidates);
        if let Some(inputs) = facts.and_then(|facts| facts.call_input_overlaps(statement.span)) {
            let prepared = call_copies::prepare(statement, locals, signatures, field_types, candidates, inputs);
            if !prepared.is_empty() {
                copies.insert(statement.span, prepared);
            }
        }
        for local in retain_call_loans(statement, locals, signatures, field_types, candidates) {
            ended.push((visited, local));
        }
        visited += 1;
    });
    carrier_components::retain(body, signatures, field_types, candidates);
    ended_loans::drop_after_last_loans(body, signatures, candidates, &field_types.places, &ended);
    if !copies.is_empty() {
        call_copies::insert(&mut Arc::make_mut(&mut body.block).stmts, &mut copies);
    }
}

/// Combine linked, previously settled module and current-body signatures without deriving a callable from its name.
fn collect_signatures(modules: &[bir::BodyIrModule], context: ContextModules<'_>) -> Signatures {
    context
        .iter()
        .flat_map(module_signatures)
        .chain(modules.iter().enumerate().flat_map(|(module_index, module)| {
            module.loaf_callables.iter().map(loaf_signature).chain(
                module
                    .bodies
                    .iter()
                    .enumerate()
                    .filter_map(move |(body_index, body)| body_signature(body, Some((module_index, body_index)))),
            )
        }))
        .collect()
}

/// Read already settled signatures from a dependency module.
fn module_signatures(module: &bir::BodyIrModule) -> impl Iterator<Item = Signature> + '_ {
    module
        .loaf_callables
        .iter()
        .map(loaf_signature)
        .chain(module.bodies.iter().filter_map(|body| body_signature(body, None)))
}

/// Prefer an authenticated declaration frame's access facts; a native callable without one retains its reference
/// spelling as the shared/exclusive authority it already had.
fn loaf_signature(callable: &bir::LoafCallable) -> Signature {
    let parameters = callable
        .declaration_frame()
        .filter(|frame| frame.params.len() == callable.parameters.len())
        .map(|frame| {
            frame
                .params
                .iter()
                .enumerate()
                .map(|(index, parameter)| SignatureParameter {
                    ty: callable.parameters[index].clone(),
                    access: parameter.input_access,
                    candidate: None,
                    transfers: crate::typechecker::settled_call_access(frame, index)
                        == Some(incan_semantics_core::IncanInputAccess::Owned),
                    callback_does_not_escape: only_called_parameter(frame, parameter),
                    whole_list: parameter.native_vector,
                    result_holds_loan: result_holds_loan(frame, index),
                })
                .collect()
        })
        .unwrap_or_else(|| {
            callable
                .parameters
                .iter()
                .map(|ty| SignatureParameter {
                    ty: ty.clone(),
                    access: incan_semantics_core::IncanInputAccess::Inferred,
                    candidate: None,
                    transfers: !matches!(ty, IncanType::Ref(_) | IncanType::RefMut(_)),
                    callback_does_not_escape: false,
                    whole_list: false,
                    result_holds_loan: true,
                })
                .collect()
        });
    Signature {
        identity: callable.canonical.clone(),
        type_parameters: callable.type_parameters.clone(),
        arguments: callable.native_type_arguments.clone(),
        parameters,
    }
}

/// Project one body's parameter access independently from its executable statements. Receivers retain the same
/// shared/exclusive representation as `LoafCallable::from_body`; anonymous frames supply no named signature.
/// Authored slots carry their stable position. The current hypothesis selects access at lookup, so all
/// stages can share these signatures. An imported slot keeps its published access throughout.
fn body_signature(body: &bir::Body, owner: Option<(usize, usize)>) -> Option<Signature> {
    Some(Signature {
        identity: body.canonical.clone()?,
        type_parameters: body.type_parameters.clone(),
        arguments: Vec::new(),
        parameters: body
            .params
            .iter()
            .enumerate()
            .map(|(parameter_index, parameter)| SignatureParameter {
                ty: match body.locals.get(parameter.local.index()).map(|local| &local.origin) {
                    Some(bir::LocalOrigin::Receiver { mutable: false }) => {
                        IncanType::Ref(Box::new(parameter.ty.clone()))
                    }
                    Some(bir::LocalOrigin::Receiver { mutable: true }) => {
                        IncanType::RefMut(Box::new(parameter.ty.clone()))
                    }
                    _ => declaring_parameter_type(body, parameter).clone(),
                },
                access: parameter.input_access,
                candidate: owner.map(|(module, body)| (module, body, parameter_index)),
                transfers: crate::typechecker::settled_call_access(body, parameter_index)
                    == Some(incan_semantics_core::IncanInputAccess::Owned),
                callback_does_not_escape: only_called_parameter(body, parameter),
                whole_list: parameter.native_vector,
                result_holds_loan: result_holds_loan(body, parameter_index),
            })
            .collect(),
    })
}

/// Access settlement reads the concrete value in the declaration's frame. A written `Self` in the signature
/// remains open for inheritance and cannot change the declaring body's existing access classification.
fn declaring_parameter_type<'a>(body: &'a bir::Body, parameter: &'a bir::CallableParam) -> &'a IncanType {
    if parameter.ty.contains_self_type()
        && let Some(local) = body.locals.get(parameter.local.index())
    {
        return &local.ty;
    }
    &parameter.ty
}

/// Whether a callable's result may hold a loan of its input `index`. A returned view and an owned result's dependency
/// are declared, and each names its one source input (a method's receiver is input 0), so every other input of a
/// plain callable is free again when the call returns. A deferred callable's result holds its inputs until it runs,
/// and a generic one's result obligations are only settled per instantiation.
fn result_holds_loan(body: &bir::Body, index: usize) -> bool {
    body.is_async
        || body.is_generator()
        || !body.type_parameters.is_empty()
        || body.returned_view.as_ref().is_some_and(|view| view.slot == index)
        || body
            .checked_input_profile
            .as_ref()
            .is_some_and(|profile| !profile.result_requirements.is_empty())
}

/// Concrete function-typed slots retain the checker's `body_only_calls` proof. Generic closure-storage slots do not
/// establish escape behavior, so instantiations and asynchronous/deferred bodies supply no additional authority.
fn only_called_parameter(body: &bir::Body, parameter: &bir::CallableParam) -> bool {
    body.type_parameters.is_empty()
        && body.nominal_instantiation.is_empty()
        && body.trait_default_instantiation.is_none()
        && !body.is_async
        && !body.is_generator()
        && matches!(parameter.ty.callable_view_signature(), IncanType::Function { .. })
        && body
            .callable_representation
            .as_ref()
            .is_some_and(|representation| representation.closure_holding_parameters.contains(&parameter.local))
}

/// Read the checked type of a whole reference binding; projected initialization keeps its checked destination type.
fn whole_type<'a>(place: &bir::Place, locals: &'a [bir::LocalDecl]) -> Option<&'a IncanType> {
    if !place.projection.is_empty() {
        return None;
    }
    locals.get(place.local_id()?.index()).map(|local| &local.ty)
}

/// Recover the exact checked type read from a local or global place through retained nominal, collection and payload
/// projections. An index is admitted only where the checked container itself determines one element type.
fn place_type(place: &bir::Place, locals: &[bir::LocalDecl], field_types: &FieldTypes) -> Option<IncanType> {
    let mut ty = match &place.root {
        bir::PlaceRoot::Local(local) => locals.get(local.index())?.ty.clone(),
        bir::PlaceRoot::Global(global) => global.ty.clone(),
    };
    for projection in &place.projection {
        while let IncanType::Ref(inner) | IncanType::RefMut(inner) = ty {
            ty = *inner;
        }
        ty = match projection {
            bir::PlaceElem::Field {
                canonical: Some(identity),
                structural: false,
                ..
            } => field_types.projected(identity, &ty)?,
            bir::PlaceElem::Field {
                name, structural: true, ..
            } => tuple_slot_type(&ty, name)?,
            bir::PlaceElem::Index(index) => indexed_type(&ty, index)?,
            bir::PlaceElem::Slice { .. } => sliced_type(&ty)?,
            bir::PlaceElem::UnionMember { ty } => ty.clone(),
            bir::PlaceElem::OptionPayload { payload_type, .. } => payload_type.clone(),
            _ => return None,
        };
    }
    Some(ty)
}

/// Read one element's checked type from a tuple field such as `pair.0`.
fn tuple_slot_type(ty: &IncanType, name: &str) -> Option<IncanType> {
    let IncanType::Tuple(elements) = ty else {
        return None;
    };
    elements.get(name.parse::<usize>().ok()?).cloned()
}

/// Resolve an indexed place without guessing a user-defined indexing contract or a heterogeneous dynamic tuple slot.
fn indexed_type(ty: &IncanType, index: &bir::Operand) -> Option<IncanType> {
    match ty {
        IncanType::NativeArray { element, .. } => return Some(element.as_ref().clone()),
        IncanType::Tuple(elements) => {
            let bir::Operand::Constant(bir::Constant::Int(index)) = index else {
                return None;
            };
            return usize::try_from(*index)
                .ok()
                .and_then(|index| elements.get(index))
                .cloned();
        }
        _ => {}
    }
    let (collection, arguments) = ty.collection()?;
    match collection {
        CollectionTypeId::List | CollectionTypeId::FrozenList => arguments.first().cloned(),
        CollectionTypeId::Dict | CollectionTypeId::FrozenDict => arguments.get(1).cloned(),
        _ => None,
    }
}

/// Preserve the checked carrier of a builtin slice. Element selection is separate from slicing and remains covered by
/// [`indexed_type`].
fn sliced_type(ty: &IncanType) -> Option<IncanType> {
    match ty {
        IncanType::Primitive(IncanPrimitiveType::Str | IncanPrimitiveType::Bytes) | IncanType::NativeArray { .. } => {
            Some(ty.clone())
        }
        _ if matches!(
            ty.collection(),
            Some((CollectionTypeId::List | CollectionTypeId::FrozenList, _))
        ) =>
        {
            Some(ty.clone())
        }
        _ => None,
    }
}

/// Return the checked value type of a place operand without treating literals as storage.
fn operand_type(value: &bir::Operand, locals: &[bir::LocalDecl], field_types: &FieldTypes) -> Option<IncanType> {
    let bir::Operand::Place(read) = value else {
        return None;
    };
    place_type(&read.place, locals, field_types)
}

/// Return the checked value type of one of a call's place arguments.
fn argument_type(
    arguments: &[bir::ArgumentElement],
    index: usize,
    locals: &[bir::LocalDecl],
    field_types: &FieldTypes,
) -> Option<IncanType> {
    operand_type(arguments.get(index)?.as_one()?, locals, field_types)
}

/// Whether a builtin method only observes this argument: the receiver and the probe of a collection query, the inputs
/// of a text operation, and the receiver of a carrier's variant test. The result is independent of all of them.
fn observed_argument(callee: &bir::Callee, index: usize) -> bool {
    let bir::Callee::Method(target) = callee else {
        return false;
    };
    match target.builtin_operation() {
        Some(BuiltinMethodId::List(ListMethodId::Contains | ListMethodId::Count | ListMethodId::Index))
        | Some(BuiltinMethodId::Dict(DictMethodId::ContainsKey))
        | Some(BuiltinMethodId::Set(SetMethodId::Contains))
        | Some(BuiltinMethodId::FrozenDict(_) | BuiltinMethodId::FrozenSet(_))
        | Some(BuiltinMethodId::Option(OptionMethodId::IsSome | OptionMethodId::IsNone))
        | Some(BuiltinMethodId::Result(ResultMethodId::IsOk | ResultMethodId::IsErr))
        | Some(BuiltinMethodId::Str(_) | BuiltinMethodId::FrozenStr(_))
        | Some(BuiltinMethodId::Bytes(BytesMethodId::Decode)) => true,
        // A missing key returns the default itself, so only the receiver and the key are observed.
        Some(BuiltinMethodId::Dict(DictMethodId::Get)) => index <= 1,
        Some(BuiltinMethodId::Dict(DictMethodId::Keys | DictMethodId::Values)) => index == 0,
        _ => false,
    }
}

/// Hashed collection operations keep an inserted key or value and a returned default, so those arguments need owned
/// carriers. A probe is only observed ([`observed_argument`]).
fn collection_argument_requires_owned(callee: &bir::Callee, index: usize) -> bool {
    let bir::Callee::Method(target) = callee else {
        return false;
    };
    index > 0
        && !observed_argument(callee, index)
        && (target.builtin_dict().is_some()
            || target.builtin_set().is_some()
            || target.builtin_frozen_dict().is_some()
            || target.builtin_frozen_set().is_some())
}

/// A compiler temporary may carry a checked shared observation without turning an ordinary user binding into an
/// alias implicitly. A last-use move is provisional until whole-body inference proves that the temporary never owns
/// or escapes the value; [`retain_shared_temporaries`] then publishes the reference representation.
fn borrowed_temporary(
    value: &bir::Operand,
    destination: &bir::Place,
    source: &IncanType,
    locals: &[bir::LocalDecl],
) -> bool {
    matches!(value, bir::Operand::Place(read)
        if matches!(read.fact, bir::OwnershipFact::Borrow | bir::OwnershipFact::Clone)
            || (read.fact == bir::OwnershipFact::Move
                && (*source == IncanType::Primitive(IncanPrimitiveType::Str)
                    || carrier_reads::is_carrier(source)
                    || carrier_reads::takes_answer(read, source, locals))))
        && whole_type(destination, locals) == Some(source)
        && destination
            .local_id()
            .and_then(|local| locals.get(local.index()))
            .is_some_and(|local| matches!(local.origin, bir::LocalOrigin::Temporary))
}

/// Whether a read reaches a narrowed union or option payload, which native lowering can't project through a lent enum.
fn through_payload(value: &bir::Operand) -> bool {
    matches!(value, bir::Operand::Place(read) if read.place.projection.iter().any(|step| matches!(
        step,
        bir::PlaceElem::UnionMember { .. } | bir::PlaceElem::OptionPayload { .. }
    )))
}

/// Compiler-owned helpers whose inputs are observations or explicit value-producing operations over observations.
/// Extraction and validation helpers stay owned because they may consume carrier payloads.
fn read_only_callee(callee: &bir::Callee) -> bool {
    if let bir::Callee::Function(bir::CallableTarget::Named(target)) = callee {
        return target.builtin == Some(BuiltinFnId::Len);
    }
    let bir::Callee::Helper(helper) = callee else {
        return false;
    };
    matches!(
        helper,
        bir::HelperOp::StrConcat
            | bir::HelperOp::StrEq
            | bir::HelperOp::StrNe
            | bir::HelperOp::StrLt
            | bir::HelperOp::StrLe
            | bir::HelperOp::StrGt
            | bir::HelperOp::StrGe
            | bir::HelperOp::StrUpper
            | bir::HelperOp::StrLower
            | bir::HelperOp::StrStrip
            | bir::HelperOp::StrLen
            | bir::HelperOp::StrReplace
            | bir::HelperOp::StrJoin
            | bir::HelperOp::StrSplit
            | bir::HelperOp::StrContains
            | bir::HelperOp::StrNotContains
            | bir::HelperOp::ListConcat
            | bir::HelperOp::ListRepeat
            | bir::HelperOp::ListContains
            | bir::HelperOp::ListNotContains
            | bir::HelperOp::SetContains
            | bir::HelperOp::SetNotContains
            | bir::HelperOp::DictContainsKey
            | bir::HelperOp::DictNotContainsKey
    )
}

/// Resolve a checked call slot once its full declaration signature agrees under the current hypothesis.
fn call_input<'a>(
    callee: &'a bir::Callee,
    index: usize,
    signatures: &'a Signatures,
    candidates: &HashSet<Candidate>,
) -> Option<call_proofs::CallInput<'a>> {
    let (input, agreement) = call_proofs::Checks::current(candidates).slot(signatures, callee, index)?;
    agreement.holds(candidates).then_some(input)
}

/// Read the declared slot of a call input where the type it closes to at the call does not matter.
fn call_parameter<'a>(
    callee: &'a bir::Callee,
    index: usize,
    signatures: &'a Signatures,
    candidates: &HashSet<Candidate>,
) -> Option<&'a SignatureParameter> {
    call_input(callee, index, signatures, candidates).map(|input| input.parameter)
}

/// Read the same checked declaration and slot for settlement and for linking source overlap positions.
pub(super) fn call_argument_slot(
    callee: &bir::Callee,
    index: usize,
) -> Option<(&CanonicalSymbolId, &[IncanType], usize)> {
    let (identity, arguments, slot) = match callee {
        bir::Callee::Function(bir::CallableTarget::Named(target)) => (
            target.canonical.as_ref()?,
            &target.type_args,
            target.binding.slot_arguments()?.get(index)?.slot,
        ),
        bir::Callee::Method(target) => {
            let slot = if index == 0 {
                0
            } else {
                target.binding.slot_arguments()?.get(index - 1)?.slot + 1
            };
            (target.canonical.as_ref()?, &target.type_args, slot)
        }
        _ => return None,
    };
    Some((identity, arguments, slot))
}

/// Record the callee's shared passing decision at each source call. A read of the selected owner, or of a checked
/// reference to it, becomes a loan. Lowering lends by its plan types, so two reads keep their facts: a conversion
/// and a temporary, which may hold a range declared as the list it converts to, because each holds a value this call
/// consumes or lends once.
///
/// A read moved to another input of the same call would leave that loan reading moved storage, so the move becomes the
/// clone the lent read no longer needs.
fn retain_call_loans(
    statement: &mut bir::Statement,
    locals: &[bir::LocalDecl],
    signatures: &Signatures,
    field_types: &FieldTypes,
    candidates: &HashSet<Candidate>,
) -> Vec<bir::LocalId> {
    let bir::StatementKind::Call { callee, args, .. } = &mut statement.kind else {
        return Vec::new();
    };
    let mut lent = Vec::new();
    let mut ended = Vec::new();
    for index in 0..args.len() {
        if !matches!(args[index].as_one(), Some(bir::Operand::Place(_))) {
            continue;
        }
        let Some(input) = call_input(callee, index, signatures, candidates) else {
            continue;
        };
        let Some(owner) = input.shared_owner(candidates, || argument_type(args, 0, locals, field_types)) else {
            continue;
        };
        let owner = owner.as_ref();
        let bir::ArgumentElement::One(bir::Operand::Place(read)) = &mut args[index] else {
            continue;
        };
        lent.push((index, read.place.clone()));
        let temporary = read
            .place
            .local_id()
            .and_then(|local| locals.get(local.index()))
            .is_some_and(|local| matches!(local.origin, bir::LocalOrigin::Temporary));
        let actual = place_type(&read.place, locals, field_types);
        let retained_temporary = matches!(&actual,
            Some(IncanType::Ref(referent)) if referent.as_ref() == owner);
        if (!temporary || retained_temporary)
            && actual.is_some_and(|actual| {
                actual == *owner || matches!(actual, IncanType::Ref(referent) if referent.as_ref() == owner)
            })
        {
            if !input.parameter.result_holds_loan && ended_loans::replaces_last_transfer(read, locals, owner) {
                ended.extend(read.place.local_id());
            }
            read.fact = bir::OwnershipFact::Borrow;
            read.last_use = false;
        }
    }
    for (index, argument) in args.iter_mut().enumerate() {
        if let bir::ArgumentElement::One(bir::Operand::Place(read)) = argument
            && read.fact == bir::OwnershipFact::Move
            && lent
                .iter()
                .any(|(slot, place)| *slot != index && field_types.places.overlaps(place, &read.place, locals))
        {
            read.fact = bir::OwnershipFact::Clone;
            read.last_use = false;
        }
    }
    ended
}

/// Traverse lexical control flow while leaving closure and generator frames independent.
pub(super) fn walk(statements: &[bir::Statement], visit: &mut impl FnMut(&bir::Statement)) {
    walk_neighbors(statements, &mut |statement, _next| visit(statement));
}

/// Visit the statements of a body's own frame, then those of each closure inside it. A closure is a frame of its own,
/// but its locals live in the body's table.
pub(super) fn walk_frames<'a>(statements: &'a [bir::Statement], visit: &mut dyn FnMut(&'a [bir::Statement])) {
    visit(statements);
    walk_neighbors(statements, &mut |statement, _next| {
        if let bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Closure { body, .. },
            ..
        } = &statement.kind
        {
            walk_frames(&body.stmts, visit);
        }
    });
}

/// Visit each lexical statement with its next sibling, never treating the end of one branch as adjacent to another.
pub(in crate::body_ir) fn walk_neighbors<'a>(
    statements: &'a [bir::Statement],
    visit: &mut impl FnMut(&'a bir::Statement, Option<&'a bir::Statement>),
) {
    for (index, statement) in statements.iter().enumerate() {
        visit(statement, statements.get(index + 1));
        match &statement.kind {
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Match { arms, .. },
                ..
            } => {
                for arm in arms {
                    walk_neighbors(&arm.guard_stmts, visit);
                    walk_neighbors(&arm.body_stmts, visit);
                }
            }
            bir::StatementKind::If {
                then_block, else_block, ..
            } => {
                walk_neighbors(&then_block.stmts, visit);
                if let Some(block) = else_block {
                    walk_neighbors(&block.stmts, visit);
                }
            }
            bir::StatementKind::Loop { body } | bir::StatementKind::UnsafeRegion { body, .. } => {
                walk_neighbors(&body.stmts, visit)
            }
            bir::StatementKind::Race { arms, .. } => {
                for arm in arms {
                    walk_neighbors(&arm.body.stmts, visit);
                }
            }
            _ => {}
        }
    }
}

/// Rewrite the same lexical statement surface without allowing a nested callable to share frame-local identities.
pub(super) fn walk_mut(statements: &mut [bir::Statement], visit: &mut impl FnMut(&mut bir::Statement)) {
    walk_statements_mut(statements, false, visit);
}

/// Rewrite every call site of one body, including the calls inside its closure and generator bodies.
pub(super) fn walk_calls_mut(statements: &mut [bir::Statement], visit: &mut impl FnMut(&mut bir::Statement)) {
    walk_statements_mut(statements, true, visit);
}

/// The one mutable statement walk: lexical control flow always, closure and generator bodies when `enter_callables`.
fn walk_statements_mut(
    statements: &mut [bir::Statement],
    enter_callables: bool,
    visit: &mut impl FnMut(&mut bir::Statement),
) {
    for statement in statements {
        visit(statement);
        match &mut statement.kind {
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Match { arms, .. },
                ..
            } => {
                for arm in arms {
                    walk_statements_mut(&mut arm.guard_stmts, enter_callables, visit);
                    walk_statements_mut(&mut arm.body_stmts, enter_callables, visit);
                }
            }
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Closure { body, .. },
                ..
            } if enter_callables => walk_statements_mut(&mut body.stmts, enter_callables, visit),
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Generator { body, .. },
                ..
            } if enter_callables => walk_statements_mut(&mut body.stmts, enter_callables, visit),
            bir::StatementKind::If {
                then_block, else_block, ..
            } => {
                walk_statements_mut(&mut then_block.stmts, enter_callables, visit);
                if let Some(block) = else_block {
                    walk_statements_mut(&mut block.stmts, enter_callables, visit);
                }
            }
            bir::StatementKind::Loop { body } | bir::StatementKind::UnsafeRegion { body, .. } => {
                walk_statements_mut(&mut body.stmts, enter_callables, visit)
            }
            bir::StatementKind::Race { arms, .. } => {
                for arm in arms {
                    walk_statements_mut(&mut arm.body.stmts, enter_callables, visit);
                }
            }
            _ => {}
        }
    }
}

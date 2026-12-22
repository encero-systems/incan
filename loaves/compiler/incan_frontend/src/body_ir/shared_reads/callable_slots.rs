//! Settle inferred input modes of function-valued storage from checked invocation liveness.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use incan_lang::lang::surface::constructors::ConstructorId;
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_semantics_core::{CanonicalSymbolId, IncanInputAccess, IncanType};

use crate::symbols::canonical_builtin_constructor_identity;

use super::{ContextModules, bir, call_argument_slot, walk_calls_mut};

/// One physical frame in the authored unit.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Frame {
    Body(usize, usize),
    FieldDefaults(usize, usize),
}

/// The declaration or local that owns a function value's type.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Storage {
    Local(Frame, bir::LocalId),
    Field(CanonicalSymbolId),
    PublishedInput(CanonicalSymbolId, usize),
}

/// A single input of a function-valued storage slot.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Input(Storage, usize);

/// A pending input reaches an upstream write or a pattern that reads the same physical payload.
#[derive(PartialEq, Eq, Hash)]
enum Flow {
    Write(Storage),
    Payload(Storage),
}

/// Callable flow from checked writes and the invocation liveness that requires a shared input.
#[derive(Default)]
struct Slots {
    inputs: HashMap<Storage, Vec<IncanInputAccess>>,
    optional: HashSet<Storage>,
    flow: HashMap<Storage, HashSet<Flow>>,
    lending: HashSet<Input>,
    /// Inputs that take a list, a set or a dictionary without a written mode. A function value always receives a
    /// reference to such a value and copies it itself when it keeps it. An owned native collection is taken by value.
    collections: HashSet<Input>,
    /// Pattern locals keep the callable ABI of the payload they read.
    pattern_locals: HashSet<Storage>,
    pending: Vec<Input>,
}

impl Slots {
    /// Index the checked declaration of an already settled callable. Generic Loaf methods can retain a body
    /// for consumer specialization instead of publishing a native symbol and declaration frame.
    fn declare_published(&mut self, owner: &CanonicalSymbolId, params: &[bir::CallableParam]) -> Option<Vec<Storage>> {
        if !params
            .iter()
            .any(|parameter| matches!(callable_payload(&parameter.ty), IncanType::Function { .. }))
        {
            return None;
        }
        Some(
            params
                .iter()
                .enumerate()
                .map(|(index, parameter)| {
                    let storage = Storage::PublishedInput(owner.clone(), index);
                    self.declare(storage.clone(), &parameter.ty);
                    storage
                })
                .collect(),
        )
    }

    /// Index the function-valued storage this activation can read. A fixed parameter keeps its written mode.
    fn declare(&mut self, storage: Storage, ty: &IncanType) {
        let IncanType::Function { params, .. } = callable_payload(ty) else {
            return;
        };
        if ty.collection_arguments(CollectionTypeId::Option).is_some() {
            self.optional.insert(storage.clone());
        }
        let inputs = params
            .iter()
            .map(|parameter| {
                if parameter.is_mut {
                    IncanInputAccess::Exclusive
                } else {
                    parameter.input_access
                }
            })
            .collect::<Vec<_>>();
        for (index, access) in inputs.iter().enumerate() {
            if *access == IncanInputAccess::InferredShared {
                self.require_lending(Input(storage.clone(), index));
            }
            if *access == IncanInputAccess::Inferred
                && !params[index].native_owned
                && matches!(
                    params[index].ty.collection(),
                    Some((
                        CollectionTypeId::List | CollectionTypeId::Set | CollectionTypeId::Dict,
                        _
                    ))
                )
            {
                self.collections.insert(Input(storage.clone(), index));
            }
        }
        self.inputs.insert(storage, inputs);
    }

    /// Retain the checked source of a callable value so a consumer's demand can reach its producer.
    fn store(&mut self, frame: Frame, destination: Storage, operand: &bir::Operand) {
        let bir::Operand::Place(read) = operand else {
            return;
        };
        let Some(source) = storage(frame, &read.place) else {
            return;
        };
        self.link(destination, source);
    }

    /// Link function values through checked writes. Optional storage carries its existing function pointer
    /// through packing, assignment, and extraction, so these edges require the same inferred signature.
    fn link(&mut self, destination: Storage, source: Storage) {
        if source == destination || !self.inputs.contains_key(&destination) || !self.inputs.contains_key(&source) {
            return;
        }
        if self.optional.contains(&source) || self.optional.contains(&destination) {
            self.flow
                .entry(source.clone())
                .or_default()
                .insert(Flow::Write(destination.clone()));
        }
        self.flow.entry(destination).or_default().insert(Flow::Write(source));
    }

    /// Pattern locals keep the carrier's checked input modes. An Option provides its physical callable signature
    /// to the binding, so a later invocation can read that signature without driving inference on the carrier.
    fn bind_match(&mut self, frame: Frame, scrutinee: &bir::Operand, arms: &[bir::MatchArm]) {
        let carrier = match scrutinee {
            bir::Operand::Place(read) => storage(frame, &read.place).filter(|source| self.optional.contains(source)),
            _ => None,
        };
        for arm in arms {
            super::super::match_::visit_pattern_bindings(&arm.pattern, &mut |binding| {
                let local = Storage::Local(frame, binding.local);
                if self.inputs.contains_key(&local) {
                    self.pattern_locals.insert(local);
                }
            });
            if let Some((source, local)) = carrier.as_ref().zip(optional_binding(&arm.pattern)) {
                let binding = Storage::Local(frame, local);
                if self.inputs.contains_key(&binding) {
                    self.flow
                        .entry(source.clone())
                        .or_default()
                        .insert(Flow::Payload(binding));
                }
            }
        }
    }

    /// Mark a lending input once and schedule its upstream writes for settlement.
    fn require_lending(&mut self, input: Input) {
        if self.lending.insert(input.clone()) {
            self.pending.push(input);
        }
    }

    /// Record the retained argument reads discovered by the existing last-use analysis.
    fn invocation(&mut self, frame: Frame, target: &bir::LocalCallableTarget, values: &[bir::ArgumentElement]) {
        let Some(storage) = storage(frame, &target.operand.place) else {
            return;
        };
        let Some(slots) = target.binding.slot_arguments() else {
            return;
        };
        for (operand, bound) in values.iter().zip(slots) {
            if self.is_inferred(&storage, bound.slot)
                && matches!(operand.as_one(), Some(bir::Operand::Place(read))
                    if matches!(read.fact, bir::OwnershipFact::Clone | bir::OwnershipFact::Borrow) && !read.last_use)
            {
                self.require_lending(Input(storage.clone(), bound.slot));
            }
        }
    }

    /// An authored input contract or a stored pattern payload is a callable conversion boundary.
    fn is_inferred(&self, storage: &Storage, slot: usize) -> bool {
        !self.pattern_locals.contains(storage) && self.has_inferred_mode(storage, slot)
    }

    /// Only freshly inferred slots can adopt the access resolved for a related storage slot.
    fn has_inferred_mode(&self, storage: &Storage, slot: usize) -> bool {
        !matches!(storage, Storage::PublishedInput(..))
            && self.inputs.get(storage).and_then(|inputs| inputs.get(slot)) == Some(&IncanInputAccess::Inferred)
    }

    /// Propagate lending to each eligible supplier or physical payload binding once, including recursive flow.
    fn settle(&mut self) {
        while let Some(Input(destination, slot)) = self.pending.pop() {
            let inputs = self
                .flow
                .get(&destination)
                .into_iter()
                .flatten()
                .filter_map(|flow| match flow {
                    Flow::Write(source) if self.is_inferred(source, slot) => Some(source.clone()),
                    Flow::Payload(binding) if self.has_inferred_mode(binding, slot) => Some(binding.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            for input in inputs {
                self.require_lending(Input(input, slot));
            }
        }
    }

    /// Project the settled modes into the type the rest of the compiler already reads.
    fn publish(&self, storage: &Storage, ty: &mut IncanType) {
        let IncanType::Function { params, .. } = callable_payload_mut(ty) else {
            return;
        };
        for (index, param) in params.iter_mut().enumerate() {
            if param.input_access == IncanInputAccess::Inferred
                && !param.is_mut
                && self.lending.contains(&Input(storage.clone(), index))
            {
                param.input_access = IncanInputAccess::InferredShared;
            }
        }
    }
}

/// Read the callable type stored directly or in the checked Some payload of an Option.
fn callable_payload(mut ty: &IncanType) -> &IncanType {
    while let Some([payload]) = ty.collection_arguments(CollectionTypeId::Option) {
        ty = payload;
    }
    ty.callable_view_signature()
}

/// Update the callable type through the same intrinsic Option boundary used when indexing it.
fn callable_payload_mut(ty: &mut IncanType) -> &mut IncanType {
    let nested = matches!(ty.collection_arguments(CollectionTypeId::Option), Some([_]))
        || matches!(ty, IncanType::Generic { base, args }
            if matches!(base.as_str(), incan_semantics_core::OWNED_CALLABLE_STORAGE | incan_semantics_core::MUTABLE_CALLABLE_STORAGE)
                && args.len() == 1);
    if !nested {
        return ty;
    }
    match ty {
        IncanType::Generic { args, .. } => callable_payload_mut(&mut args[0]),
        _ => ty,
    }
}

/// Find the local bound by a checked Some pattern, including a nested Some extraction.
fn optional_binding(pattern: &bir::Pattern) -> Option<bir::LocalId> {
    match pattern {
        bir::Pattern::Var(binding) => Some(binding.local),
        bir::Pattern::Enum {
            canonical: Some(identity),
            fields,
            ..
        } if *identity == canonical_builtin_constructor_identity(ConstructorId::Some) => {
            if let [payload] = fields.as_slice() {
                optional_binding(payload)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Identify callable storage using the checked field or the exact local, independent of source spelling.
fn storage(frame: Frame, place: &bir::Place) -> Option<Storage> {
    match place.projection.last() {
        Some(bir::PlaceElem::Field {
            canonical: Some(field), ..
        }) => Some(Storage::Field(field.clone())),
        None => place.local_id().map(|local| Storage::Local(frame, local)),
        _ => None,
    }
}

/// Settle function-valued storage before the enclosing parameters and named calls publish their signatures.
pub(super) fn retain(
    modules: &mut [bir::BodyIrModule],
    context: ContextModules<'_>,
    selected: &HashSet<CanonicalSymbolId>,
    restored: &[bool],
) {
    let mut slots = Slots::default();
    let mut constructors = HashMap::new();
    let mut signatures = HashMap::new();
    for module in context.iter().chain(modules.iter()) {
        for nominal in &module.nominal_declarations {
            if !nominal
                .field_types
                .iter()
                .any(|ty| matches!(callable_payload(ty), IncanType::Function { .. }))
            {
                continue;
            }
            for (field, ty) in nominal.field_identities.iter().zip(&nominal.field_types) {
                slots.declare(Storage::Field(field.clone()), ty);
            }
            constructors.insert(nominal.canonical.clone(), nominal.field_identities.clone());
        }
        for callable in &module.loaf_callables {
            if let Some(frame) = callable.declaration_frame()
                && let Some(parameters) = slots.declare_published(&callable.canonical, &frame.params)
            {
                signatures.insert(callable.canonical.clone(), parameters);
            }
        }
    }
    for frame in context.iter().flat_map(|module| &module.bodies) {
        if let Some(owner) = &frame.canonical
            && let Some(parameters) = slots.declare_published(owner, &frame.params)
        {
            signatures.insert(owner.clone(), parameters);
        }
    }
    for (module_index, module) in modules.iter().enumerate() {
        for (declaration_index, declaration) in module.nominal_declarations.iter().enumerate() {
            if constructors.contains_key(&declaration.canonical)
                && let Some(body) = &declaration.field_default_body
            {
                let frame = Frame::FieldDefaults(module_index, declaration_index);
                declare_default_slots(&mut slots, frame, body, &declaration.field_identities);
            }
        }
        for (body_index, body) in module.bodies.iter().enumerate() {
            let frame = Frame::Body(module_index, body_index);
            for local in &body.locals {
                slots.declare(Storage::Local(frame, local.id), &local.ty);
            }
            if let Some(owner) = &body.canonical
                && body
                    .params
                    .iter()
                    .any(|parameter| matches!(callable_payload(&parameter.ty), IncanType::Function { .. }))
            {
                signatures.insert(
                    owner.clone(),
                    body.param_locals.iter().map(|&id| Storage::Local(frame, id)).collect(),
                );
            }
        }
    }
    for (module_index, module) in modules.iter().enumerate() {
        if restored.get(module_index) == Some(&true) {
            continue;
        }
        for (declaration_index, declaration) in module.nominal_declarations.iter().enumerate() {
            if constructors.contains_key(&declaration.canonical)
                && let Some(body) = &declaration.field_default_body
            {
                let frame = Frame::FieldDefaults(module_index, declaration_index);
                for parameter in &body.params {
                    if let bir::CallableParamDefault::Source(computation) = &parameter.default {
                        walk_calls(&computation.stmts, &mut |statement| {
                            collect(&mut slots, frame, statement, &constructors, &signatures);
                        });
                    }
                }
            }
        }
        for (body_index, body) in module.bodies.iter().enumerate() {
            let frame = Frame::Body(module_index, body_index);
            // A selected frame's final signature still constrains freshly assembled field storage. Read its
            // existing flow without rewriting its body or deriving a new parameter contract from rewritten liveness.
            walk_calls(&body.block.stmts, &mut |statement| {
                collect(&mut slots, frame, statement, &constructors, &signatures);
            });
        }
    }
    slots.settle();
    publish_settled_slots(modules, &slots, &constructors, selected, restored);
}

/// Read callable flow through the same lexical, match and nested-callable blocks as invocation publication.
/// The immutable walk borrows selected blocks without copying their statements or changing their checked facts.
fn walk_calls(statements: &[bir::Statement], visit: &mut impl FnMut(&bir::Statement)) {
    for statement in statements {
        visit(statement);
        match &statement.kind {
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Match { arms, .. },
                ..
            } => {
                for arm in arms {
                    walk_calls(&arm.guard_stmts, visit);
                    walk_calls(&arm.body_stmts, visit);
                }
            }
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Closure { body, .. },
                ..
            } => walk_calls(&body.stmts, visit),
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Generator { body, .. },
                ..
            } => walk_calls(&body.stmts, visit),
            bir::StatementKind::If {
                then_block, else_block, ..
            } => {
                walk_calls(&then_block.stmts, visit);
                if let Some(block) = else_block {
                    walk_calls(&block.stmts, visit);
                }
            }
            bir::StatementKind::Loop { body } | bir::StatementKind::UnsafeRegion { body, .. } => {
                walk_calls(&body.stmts, visit);
            }
            bir::StatementKind::Race { arms, .. } => {
                for arm in arms {
                    walk_calls(&arm.body.stmts, visit);
                }
            }
            _ => {}
        }
    }
}

/// Apply the settled representation to fresh bodies and their bound defaults. Restored frames keep their ABI.
fn publish_settled_slots(
    modules: &mut [bir::BodyIrModule],
    slots: &Slots,
    constructors: &HashMap<CanonicalSymbolId, Vec<CanonicalSymbolId>>,
    selected: &HashSet<CanonicalSymbolId>,
    restored: &[bool],
) {
    for (module_index, module) in modules.iter_mut().enumerate() {
        if restored.get(module_index) == Some(&true) {
            continue;
        }
        for (declaration_index, nominal) in module.nominal_declarations.iter_mut().enumerate() {
            for (field, ty) in nominal.field_identities.iter().zip(&mut nominal.field_types) {
                slots.publish(&Storage::Field(field.clone()), ty);
            }
            if constructors.contains_key(&nominal.canonical)
                && let Some(body) = &mut nominal.field_default_body
            {
                let frame = Frame::FieldDefaults(module_index, declaration_index);
                publish_body(slots, frame, body, false);
                for parameter in &mut body.params {
                    if let bir::CallableParamDefault::Source(computation) = &mut parameter.default {
                        publish_invocations(slots, frame, &body.locals, &mut computation.stmts, false);
                    }
                }
            }
        }
        let decorated = module
            .decorated_bindings
            .iter()
            .filter_map(|binding| binding.original_body.canonical.as_ref())
            .collect::<HashSet<_>>();
        for (body_index, body) in module.bodies.iter_mut().enumerate() {
            if super::super::body_is_selected(body, selected) {
                continue;
            }
            let wrapper = body.canonical.as_ref().is_some_and(|owner| decorated.contains(owner));
            publish_body(slots, Frame::Body(module_index, body_index), body, wrapper);
        }
    }
}

/// The deferred default's parameter local and computed result share the canonical field's stored type.
fn declare_default_slots(slots: &mut Slots, frame: Frame, body: &bir::Body, fields: &[CanonicalSymbolId]) {
    for local in &body.locals {
        slots.declare(Storage::Local(frame, local.id), &local.ty);
    }
    for (field, parameter) in fields.iter().zip(&body.params) {
        let storage = Storage::Field(field.clone());
        slots.link(Storage::Local(frame, parameter.local), storage.clone());
        if let bir::CallableParamDefault::Source(computation) = &parameter.default {
            slots.store(frame, storage, &computation.result);
        }
    }
}

/// Collect callable flow and keep the physical signature of checked pattern payloads.
fn collect(
    slots: &mut Slots,
    frame: Frame,
    statement: &bir::Statement,
    constructors: &HashMap<CanonicalSymbolId, Vec<CanonicalSymbolId>>,
    signatures: &HashMap<CanonicalSymbolId, Vec<Storage>>,
) {
    match &statement.kind {
        bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Match { scrutinee, arms },
            ..
        } => slots.bind_match(frame, scrutinee, arms),
        bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(source),
        } => {
            if let Some(destination) = storage(frame, place) {
                slots.store(frame, destination, source);
            }
        }
        bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Aggregate(bir::AggregateKind::OptionSome, values),
        } => {
            if let Some(destination) = storage(frame, place)
                && let [value] = values.as_slice()
                && let Some(value) = value.as_one()
            {
                slots.store(frame, destination, value);
            }
        }
        bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Aggregate(bir::AggregateKind::Constructor(target), values),
            ..
        } => {
            let fields = target.canonical.as_ref().and_then(|owner| constructors.get(owner));
            if let Some((fields, binding)) = fields.zip(target.binding.slot_arguments()) {
                for (operand, bound) in values.iter().zip(binding) {
                    if let Some((field, value)) = fields.get(bound.slot).zip(operand.as_one()) {
                        slots.store(frame, Storage::Field(field.clone()), value);
                    }
                }
            }
        }
        bir::StatementKind::Call {
            callee: bir::Callee::Function(bir::CallableTarget::Local(target)),
            args,
            ..
        } => {
            slots.invocation(frame, target, args);
        }
        bir::StatementKind::Call { callee, args, .. } => {
            for (index, argument) in args.iter().enumerate() {
                if let Some((owner, _, slot)) = call_argument_slot(callee, index)
                    && let Some(params) = signatures.get(owner)
                    && let Some((parameter, value)) = params.get(slot).zip(argument.as_one())
                {
                    slots.store(frame, parameter.clone(), value);
                }
            }
        }
        _ => {}
    }
}

/// Update declaration parameters and physical locals together, then consume their checked slots at each call. A
/// `wrapper` calls the function value that replaces its decorated declaration.
fn publish_body(slots: &Slots, frame: Frame, body: &mut bir::Body, wrapper: bool) {
    for local in &mut body.locals {
        slots.publish(&Storage::Local(frame, local.id), &mut local.ty);
    }
    for parameter in &mut body.params {
        slots.publish(&Storage::Local(frame, parameter.local), &mut parameter.ty);
    }
    let statements = &mut Arc::make_mut(&mut body.block).stmts;
    publish_invocations(slots, frame, &body.locals, statements, wrapper);
}

/// Apply the settled input modes at calls inside an ordinary frame or a deferred default computation. A temporary
/// that holds the whole argument stays a move: it can hold a range that the call turns into the list. A `wrapper` lends
/// only what its function value's signature lends, because its own inputs must keep that signature.
fn publish_invocations(
    slots: &Slots,
    frame: Frame,
    locals: &[bir::LocalDecl],
    statements: &mut [bir::Statement],
    wrapper: bool,
) {
    let stored = |place: &bir::Place| {
        let local = place.local_id().and_then(|local| locals.get(local.index()));
        !place.projection.is_empty() || local.is_some_and(|local| !matches!(local.origin, bir::LocalOrigin::Temporary))
    };
    walk_calls_mut(statements, &mut |statement| {
        if let bir::StatementKind::Call {
            callee: bir::Callee::Function(bir::CallableTarget::Local(target)),
            args,
            ..
        } = &mut statement.kind
            && let Some(storage) = storage(frame, &target.operand.place)
            && let Some(binding) = target.binding.slot_arguments()
        {
            for (argument, bound) in args.iter_mut().zip(binding) {
                let input = Input(storage.clone(), bound.slot);
                if let bir::ArgumentElement::One(bir::Operand::Place(read)) = argument
                    && matches!(read.fact, bir::OwnershipFact::Clone | bir::OwnershipFact::Move)
                    && (slots.lending.contains(&input)
                        || (!wrapper && slots.collections.contains(&input) && stored(&read.place)))
                {
                    read.fact = bir::OwnershipFact::Borrow;
                    read.last_use = false;
                }
            }
        }
    });
}

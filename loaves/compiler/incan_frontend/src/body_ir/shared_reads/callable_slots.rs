//! Settle inferred input modes of function-valued storage from checked invocation liveness.

use std::collections::{HashMap, HashSet};

use incan_semantics_core::{CanonicalSymbolId, IncanInputAccess, IncanType};

use super::{ContextModules, bir, call_argument_slot, walk_calls_mut};

/// One physical frame in the authored unit.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Frame(usize, usize);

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

/// Callable flow from checked writes and the invocation liveness that requires a shared input.
#[derive(Default)]
struct Slots {
    inputs: HashMap<Storage, Vec<IncanInputAccess>>,
    sources: HashMap<Storage, HashSet<Storage>>,
    lending: HashSet<Input>,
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
            .any(|parameter| matches!(parameter.ty, IncanType::Function { .. }))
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
        let IncanType::Function { params, .. } = ty else {
            return;
        };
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
        if source != destination && self.inputs.contains_key(&destination) && self.inputs.contains_key(&source) {
            self.sources.entry(destination).or_default().insert(source);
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
                    if read.fact == bir::OwnershipFact::Clone && !read.last_use)
            {
                self.require_lending(Input(storage.clone(), bound.slot));
            }
        }
    }

    /// An authored input contract or a stored pattern payload is a callable conversion boundary.
    fn is_inferred(&self, storage: &Storage, slot: usize) -> bool {
        !matches!(storage, Storage::PublishedInput(..))
            && !self.pattern_locals.contains(storage)
            && self.inputs.get(storage).and_then(|inputs| inputs.get(slot)) == Some(&IncanInputAccess::Inferred)
    }

    /// Propagate each shared demand to its supplying plain slots once, including through recursive forwarding.
    fn settle(&mut self) {
        while let Some(Input(destination, slot)) = self.pending.pop() {
            let producers = self
                .sources
                .get(&destination)
                .into_iter()
                .flatten()
                .filter(|source| self.is_inferred(source, slot))
                .cloned()
                .collect::<Vec<_>>();
            for producer in producers {
                self.require_lending(Input(producer, slot));
            }
        }
    }

    /// Project the settled modes into the type the rest of the compiler already reads.
    fn publish(&self, storage: &Storage, ty: &mut IncanType) {
        let IncanType::Function { params, .. } = ty else {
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
                .any(|ty| matches!(ty, IncanType::Function { .. }))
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
        for (body_index, body) in module.bodies.iter().enumerate() {
            let frame = Frame(module_index, body_index);
            for local in &body.locals {
                slots.declare(Storage::Local(frame, local.id), &local.ty);
            }
            if let Some(owner) = &body.canonical
                && body
                    .params
                    .iter()
                    .any(|parameter| matches!(parameter.ty, IncanType::Function { .. }))
            {
                signatures.insert(
                    owner.clone(),
                    body.param_locals.iter().map(|&id| Storage::Local(frame, id)).collect(),
                );
            }
        }
    }
    for (module_index, module) in modules.iter_mut().enumerate() {
        if restored.get(module_index) == Some(&true) {
            continue;
        }
        for (body_index, body) in module.bodies.iter_mut().enumerate() {
            if super::super::body_is_selected(body, selected) {
                continue;
            }
            let frame = Frame(module_index, body_index);
            walk_calls_mut(&mut body.block.stmts, &mut |statement| {
                collect(&mut slots, frame, statement, &constructors, &signatures);
            });
        }
    }
    slots.settle();
    for (module_index, module) in modules.iter_mut().enumerate() {
        if restored.get(module_index) == Some(&true) {
            continue;
        }
        for nominal in &mut module.nominal_declarations {
            for (field, ty) in nominal.field_identities.iter().zip(&mut nominal.field_types) {
                slots.publish(&Storage::Field(field.clone()), ty);
            }
        }
        for (body_index, body) in module.bodies.iter_mut().enumerate() {
            if !super::super::body_is_selected(body, selected) {
                publish_body(&slots, Frame(module_index, body_index), body);
            }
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
            rvalue: bir::Rvalue::Match { arms, .. },
            ..
        } => {
            // A pattern local gets its callable signature from the matched carrier's payload.
            for arm in arms {
                super::super::match_::visit_pattern_bindings(&arm.pattern, &mut |binding| {
                    let local = Storage::Local(frame, binding.local);
                    if slots.inputs.contains_key(&local) {
                        slots.pattern_locals.insert(local);
                    }
                });
            }
        }
        bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(source),
        } => {
            if let Some(destination) = storage(frame, place) {
                slots.store(frame, destination, source);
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

/// Update declaration parameters and physical locals together, then consume their checked slots at each call.
fn publish_body(slots: &Slots, frame: Frame, body: &mut bir::Body) {
    for local in &mut body.locals {
        slots.publish(&Storage::Local(frame, local.id), &mut local.ty);
    }
    for parameter in &mut body.params {
        slots.publish(&Storage::Local(frame, parameter.local), &mut parameter.ty);
    }
    walk_calls_mut(&mut body.block.stmts, &mut |statement| {
        if let bir::StatementKind::Call {
            callee: bir::Callee::Function(bir::CallableTarget::Local(target)),
            args,
            ..
        } = &mut statement.kind
            && let Some(storage) = storage(frame, &target.operand.place)
            && let Some(binding) = target.binding.slot_arguments()
        {
            for (argument, bound) in args.iter_mut().zip(binding) {
                if slots.lending.contains(&Input(storage.clone(), bound.slot))
                    && let bir::ArgumentElement::One(bir::Operand::Place(read)) = argument
                    && matches!(read.fact, bir::OwnershipFact::Clone | bir::OwnershipFact::Move)
                {
                    read.fact = bir::OwnershipFact::Borrow;
                    read.last_use = false;
                }
            }
        }
    });
}

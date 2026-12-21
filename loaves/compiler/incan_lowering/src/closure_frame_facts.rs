//! Project literal closure declarations whose capture storage follows directly from checked local types.

use std::collections::{BTreeMap, BTreeSet};

use incan_semantics_core::body_ir::{
    AggregateKind, ArgumentBinding, ArgumentElement, Body, CallableTarget, Callee, ConstructorTarget, LoafCallable,
    LocalOrigin, Operand, OwnershipFact, PlaceElem, Rvalue, Statement, StatementKind,
};
use incan_semantics_core::{CanonicalSymbolId, IncanPrimitiveType, IncanType, SymbolOrigin};
use internal_models_native::namespace_nominal_records::{
    CallableArgumentFacts, CallableArgumentSource, CallableItemFacts, ClosureBranch, ClosureCaptureAccess,
    ClosureCaptureSource, ClosureFrameFacts,
};

use crate::nominal_frames::whole_slot;
use crate::partial_callables::default_flags;
use crate::shared_callables::scalar_capture;
use crate::types::primitive_type;

/// Literal callable and argument selections at reached checked statements.
#[derive(Default)]
pub(crate) struct Projection {
    live: BTreeMap<usize, CallableArgumentSource>,
    dominating: BTreeMap<usize, CallableArgumentSource>,
    pointer_bindings: BTreeSet<usize>,
    scope: Vec<ClosureBranch>,
    separate_evaluator_demands: bool,
    pub(crate) closures: Vec<ClosureFrameFacts>,
    pub(crate) arguments: Vec<CallableArgumentFacts>,
    pub(crate) items: Vec<CallableItemFacts>,
}

impl Projection {
    /// Index the checked slots that reify a callable's supplier before later argument uses.
    pub(crate) fn for_body(body: &Body) -> Self {
        let pointer_bindings = body
            .callable_representation
            .iter()
            .flat_map(|facts| &facts.function_pointer_locals)
            .map(|local| local.index())
            .collect();
        Self {
            pointer_bindings,
            ..Self::default()
        }
    }

    /// Keep executable role demands in independent namespace records.
    pub(crate) fn for_namespace(body: &Body) -> Self {
        Self {
            separate_evaluator_demands: true,
            ..Self::for_body(body)
        }
    }

    /// Keep a callable locally available until its destination changes and identify the named supplier of a return.
    /// `callables` are the module's checked Rust calls, which name the parameter slots that take a native callback.
    pub(crate) fn observe<'a>(
        &mut self,
        owner: &Body,
        statement: &Statement,
        position: usize,
        branches: &[ClosureBranch],
        declaration: impl Fn(&CanonicalSymbolId) -> Option<&'a Body>,
        callables: &[LoafCallable],
    ) -> Option<usize> {
        let item = crate::callable_item_declarations::checked_named_item(owner, statement, position, branches);
        if self.scope != branches {
            self.live.clear();
            self.scope.clear();
            self.scope.extend_from_slice(branches);
        }
        match &statement.kind {
            StatementKind::Assign { place, rvalue } => {
                if let Rvalue::Aggregate(AggregateKind::Constructor(target), elements) = rvalue {
                    self.checked_constructor(owner, target, elements, (position, statement.span.start, branches));
                }
                let moved = match rvalue {
                    Rvalue::Use(Operand::Place(read)) if read.fact == OwnershipFact::Move => whole_slot(&read.place)
                        .and_then(|source| {
                            self.live
                                .remove(&source)
                                .or_else(|| self.dominating.get(&source).copied())
                        }),
                    _ => None,
                };
                if let Some(local) = place.local_id() {
                    self.live.remove(&local.index());
                    self.dominating.remove(&local.index());
                }
                if let Some(closure) = project(owner, statement, position, branches, self.separate_evaluator_demands) {
                    let source = if branches.is_empty() {
                        CallableArgumentSource::Closure(position)
                    } else {
                        CallableArgumentSource::ScopedClosure(self.closures.len())
                    };
                    self.live.insert(closure.destination, source);
                    if branches.is_empty() {
                        self.dominating.insert(closure.destination, source);
                    }
                    self.closures.push(closure);
                } else if let Some((destination, source)) = whole_slot(place).zip(moved.or_else(|| {
                    item.as_ref()
                        .map(|item| CallableArgumentSource::Local(item.destination))
                })) {
                    self.live.insert(destination, source);
                    if branches.is_empty() {
                        self.dominating.insert(destination, source);
                    }
                }
                self.items.extend(item);
            }
            StatementKind::Call {
                destination,
                callee,
                args,
                ..
            } => {
                self.checked_call(
                    owner,
                    callee,
                    args,
                    (position, statement.span.start, branches),
                    declaration,
                    callables,
                );
                if let Some(local) = destination.as_ref().and_then(|place| place.local_id()) {
                    self.live.remove(&local.index());
                    self.dominating.remove(&local.index());
                }
                for argument in args {
                    use incan_semantics_core::body_ir::ArgumentElement;
                    let operand = match argument {
                        ArgumentElement::Spread(spread) => Some(&spread.source),
                        value => value.as_one(),
                    };
                    if let Some(Operand::Place(read)) = operand
                        && read.fact == OwnershipFact::MutBorrow
                        && let Some(local) = read.place.local_id()
                    {
                        self.dominating.remove(&local.index());
                    }
                }
            }
            StatementKind::Drop { local } => {
                self.live.remove(&local.index());
            }
            StatementKind::Return {
                value: Some(Operand::Place(read)),
            } => {
                let representation = owner.callable_representation.as_ref()?;
                let local = read.place.local_id()?;
                if !representation.closure_holding_return
                    || representation.function_pointer_locals.contains(&local)
                    || !read.place.projection.is_empty()
                {
                    return None;
                }
                if let Some(CallableArgumentSource::Local(source)) = self
                    .live
                    .get(&local.index())
                    .or_else(|| self.dominating.get(&local.index()))
                {
                    return Some(*source);
                }
            }
            StatementKind::Expr { .. } => {}
            _ => self.live.clear(),
        }
        None
    }

    /// Record the written callable argument and the call site's path before either native helper is emitted.
    fn checked_call<'a>(
        &mut self,
        owner: &Body,
        callee: &Callee,
        arguments: &[incan_semantics_core::body_ir::ArgumentElement],
        (statement, start, branches): (usize, usize, &[ClosureBranch]),
        declaration: impl Fn(&CanonicalSymbolId) -> Option<&'a Body>,
        callables: &[LoafCallable],
    ) {
        let (identity, binding, type_args, offset) = match callee {
            Callee::Function(CallableTarget::Named(target)) if target.builtin.is_none() => {
                let Some(identity) = &target.canonical else { return };
                if target.receiver_type.is_some() && !matches!(identity.origin, SymbolOrigin::RustCrate(_)) {
                    return;
                }
                (identity, &target.binding, &target.type_args, 0)
            }
            Callee::Method(target) if target.operation.is_none() && target.intrinsic_carrier.is_none() => {
                let Some(identity) = &target.canonical else { return };
                if !matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }) {
                    return;
                }
                (identity, &target.binding, &target.type_args, 1)
            }
            _ => return,
        };
        let rust = matches!(identity.origin, SymbolOrigin::RustCrate(_));
        let Some(arguments) = arguments.get(offset..) else {
            return;
        };
        let binding = binding.slot_arguments();
        if !(binding.is_some_and(|slots| arguments.len() == slots.len()) || rust && binding.is_none()) {
            return;
        }
        let declared = std::cell::OnceCell::new();
        for (index, element) in arguments.iter().enumerate() {
            let slot = binding.map_or(index, |slots| slots[index].slot) + offset;
            let Some(Operand::Place(read)) = element.as_one() else {
                continue;
            };
            let Some(local) = read.place.local_id().map(|local| local.index()) else {
                continue;
            };
            let (source, fields) = if read.place.projection.is_empty() {
                let callback = || native_callback_slot(callables, identity, slot);
                let Some(source) = self.argument_source(owner, local, rust, callback) else {
                    continue;
                };
                (source, Vec::new())
            } else {
                let Some(body) = declared.get_or_init(|| declaration(identity)) else {
                    continue;
                };
                let Some(param) = body.params.get(slot) else {
                    continue;
                };
                let ty = match &param.ty {
                    IncanType::TypeVar(binder) => body
                        .type_parameters
                        .iter()
                        .position(|name| name == binder)
                        .and_then(|position| type_args.get(position))
                        .unwrap_or(&param.ty),
                    ty => ty,
                };
                if !matches!(ty.callable_view_signature(), IncanType::Function { .. }) {
                    continue;
                }
                let projection = &read.place.projection;
                let prefix = projection.strip_prefix(&[PlaceElem::Deref]).unwrap_or(projection);
                let Some(fields) = crate::frame_collection_uses::checked_collection_fields_in(prefix) else {
                    continue;
                };
                if fields.is_empty() {
                    continue;
                }
                (CallableArgumentSource::Local(local), fields)
            };
            self.arguments.push(CallableArgumentFacts {
                branches: branches.to_vec(),
                statement,
                start,
                target: identity.clone(),
                slot,
                source,
                fields,
            });
        }
    }

    /// Lend a live closure or its dominating binding across a branch that cannot replace the stored item. A local
    /// typed by one of the frame's own type parameters at a Rust callee's native callback slot holds that callback in
    /// every instance, so the instance reads its native callback from that local's storage.
    ///
    /// `rust` says whether the callee is a Rust function. `callback_slot` says whether the argument's slot takes a
    /// native callback; it searches the callable inventory, so it is asked only for a local typed by a type parameter.
    fn argument_source(
        &self,
        owner: &Body,
        local: usize,
        rust: bool,
        callback_slot: impl FnOnce() -> bool,
    ) -> Option<CallableArgumentSource> {
        if self.pointer_bindings.contains(&local) {
            return Some(CallableArgumentSource::Local(local));
        }
        if let Some(&source) = self.live.get(&local).or_else(|| self.dominating.get(&local)) {
            return Some(source);
        }
        let binding = owner.locals.get(local)?;
        if rust
            && matches!(&binding.ty, IncanType::TypeVar(name) if owner.type_parameters.contains(name))
            && callback_slot()
        {
            return Some(CallableArgumentSource::Local(local));
        }
        if !matches!(binding.ty.callable_view_signature(), IncanType::Function { .. }) {
            return None;
        }
        if rust && binding.origin == LocalOrigin::Temporary {
            // A temporary from a native expression is not automatically a concrete function pointer.
            return None;
        }
        Some(CallableArgumentSource::Local(local))
    }

    /// Retain the lexical address of a written field whose carrier can hold a function pointer.
    fn checked_constructor(
        &mut self,
        owner: &Body,
        target: &ConstructorTarget,
        elements: &[ArgumentElement],
        (statement, start, branches): (usize, usize, &[ClosureBranch]),
    ) {
        let Some(identity) = &target.canonical else { return };
        let ArgumentBinding::Resolved {
            arguments,
            defaulted_slots,
        } = &target.binding
        else {
            return;
        };
        if !crate::frame_source_operands::constructor_kind(&identity.kind) || arguments.len() != elements.len() {
            return;
        }
        for (index, (bound, element)) in arguments.iter().zip(elements).enumerate() {
            let Some(Operand::Place(read)) = element.as_one() else {
                continue;
            };
            let Some(source) = whole_slot(&read.place) else {
                continue;
            };
            if owner.locals.get(source).is_some_and(|local| {
                matches!(local.ty.callable_view_signature(), IncanType::Function { .. })
                    || contains_callable_carrier(&local.ty)
            }) {
                self.arguments.push(CallableArgumentFacts {
                    branches: branches.to_vec(),
                    statement,
                    start,
                    target: identity.clone(),
                    slot: if defaulted_slots.is_empty() { index } else { bound.slot },
                    source: CallableArgumentSource::Local(source),
                    fields: Vec::new(),
                });
            }
        }
    }
}

/// Whether the checked Rust call `target` takes a native callback at parameter `slot`.
fn native_callback_slot(callables: &[LoafCallable], target: &CanonicalSymbolId, slot: usize) -> bool {
    callables.iter().any(|callable| {
        callable.canonical == *target
            && callable
                .native_callable_parameters
                .iter()
                .any(|parameter| parameter.parameter_slot == slot)
    })
}

/// Whether a checked value can convert a stored callable through an Option or Result payload.
pub(crate) fn contains_callable_carrier(ty: &IncanType) -> bool {
    use incan_lang::lang::types::collections::CollectionTypeId;

    [CollectionTypeId::Option, CollectionTypeId::Result]
        .into_iter()
        .filter_map(|kind| ty.collection_arguments(kind))
        .flatten()
        .any(|payload| {
            matches!(payload.callable_view_signature(), IncanType::Function { .. })
                || contains_callable_carrier(payload)
        })
}

/// Capture the stable helper site and the binding storage. Neither evaluator statements nor operands escape.
fn project(
    owner: &Body,
    statement: &Statement,
    position: usize,
    branches: &[ClosureBranch],
    separate_evaluator_demands: bool,
) -> Option<ClosureFrameFacts> {
    let StatementKind::Assign {
        place,
        rvalue: Rvalue::Closure {
            params,
            captured_operands,
            body,
        },
    } = &statement.kind
    else {
        return None;
    };
    let destination = place.local_id()?.index();
    let local = owner.locals.get(destination)?;
    if !branches.is_empty() && local.origin != LocalOrigin::Temporary
        || !place.projection.is_empty()
        || body.function_item
        || body.original_callable.is_some()
        || body
            .native_storage
            .as_ref()
            .is_some_and(|storage| !storage.move_capture)
        || captured_operands.len() != body.capture_locals.len()
    {
        return None;
    }
    let mut capture_sources = Vec::new();
    for (position, (operand, local)) in captured_operands.iter().zip(&body.capture_locals).enumerate() {
        let binding = owner.locals.get(local.index())?;
        let scalar = match &binding.ty {
            IncanType::Primitive(ty) if *ty != IncanPrimitiveType::Str => scalar_capture(&primitive_type(ty).ok()?),
            _ => false,
        };
        let Operand::Place(read) = operand else {
            // A literal already has the binding's value carrier.
            if scalar || binding.ty == IncanType::Primitive(IncanPrimitiveType::Str) {
                continue;
            }
            return None;
        };
        let access = ClosureCaptureAccess::from_ownership(read.fact)?;
        if scalar
            && matches!(access, ClosureCaptureAccess::Copy | ClosureCaptureAccess::Move)
            && read.place.local_id().is_some()
            && !read.place.projection.is_empty()
            && read.place.projection.iter().all(|step| {
                matches!(
                    step,
                    incan_semantics_core::body_ir::PlaceElem::Deref
                        | incan_semantics_core::body_ir::PlaceElem::Field { .. }
                )
            })
        {
            // Projected scalars already have their exact binding carrier. Keep the whole-local source for scoped
            // evaluator instructions that must choose the original copy or move before emission.
            continue;
        }
        let source = read.place.local_id()?.index();
        let projection = &read.place.projection;
        let (dereference, fields) = if projection.is_empty() {
            (false, Vec::new())
        } else {
            if !matches!(access, ClosureCaptureAccess::Shared | ClosureCaptureAccess::Exclusive) {
                return None;
            }
            let referent = projection.strip_prefix(&[PlaceElem::Deref]);
            let fields = crate::frame_collection_uses::checked_collection_fields_in(referent.unwrap_or(projection))?;
            (referent.is_some(), fields)
        };
        capture_sources.push(ClosureCaptureSource {
            position,
            source,
            access,
            dereference,
            fields,
        });
    }
    let defaults = default_flags(params);
    let mut closure = ClosureFrameFacts {
        branches: branches.to_vec(),
        statement: position,
        start: statement.span.start,
        destination,
        captures: body.capture_locals.iter().map(|local| local.index()).collect(),
        shared_text: Vec::new(),
        capture_sources,
        defaults,
        consumes: body.consumes_environment,
        send: body.native_storage.as_ref().is_some_and(|storage| storage.send),
        sync: body.native_storage.as_ref().is_some_and(|storage| storage.sync),
        formats: Vec::new(),
    };
    if !separate_evaluator_demands && !has_scoped_evaluator(owner, &closure) {
        closure.formats = crate::nominal_frames::closure_format_uses(owner, &body.stmts);
    }
    Some(closure)
}

/// Identify a direct evaluator whose binding needs no default and whose every capture has a typed instruction: a
/// copied or moved whole scalar, or a retained shared or exclusive loan of a local or one of its fields.
pub(crate) fn has_scoped_evaluator(body: &Body, site: &ClosureFrameFacts) -> bool {
    site.branches.is_empty()
        && !site.defaults.contains(&true)
        && site.capture_sources.len() == site.captures.len()
        && site
            .capture_sources
            .iter()
            .zip(&site.captures)
            .all(|(source, binding)| match source.access {
                ClosureCaptureAccess::Shared | ClosureCaptureAccess::Exclusive => true,
                ClosureCaptureAccess::Copy | ClosureCaptureAccess::Move => {
                    !source.is_projected()
                        && body.locals.get(*binding).is_some_and(|local| {
                            matches!(
                                local.ty,
                                IncanType::Primitive(
                                    IncanPrimitiveType::Int
                                        | IncanPrimitiveType::Float
                                        | IncanPrimitiveType::Bool
                                        | IncanPrimitiveType::Unit
                                )
                            )
                        })
                }
                ClosureCaptureAccess::Clone => false,
            })
}

#[cfg(test)]
mod tests {
    use incan_semantics_core::body_ir::{
        ArgumentBinding, ArgumentElement, BodyIrModule, CallableRepresentation, CallableTarget, Callee, LoafCallable,
        LocalDecl, LocalId, LocalOrigin, NamedCallableTarget, NativeCallableParameter, Operand, OwnershipFact, Place,
        Rvalue, ScopeId, Statement, StatementKind, rust_item_identity,
    };
    use incan_semantics_core::{
        CanonicalSymbolId, HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind,
    };
    use internal_models_native::namespace_nominal_records::{
        CallableArgumentSource, CheckedOperandAccess, CheckedTextInput, ClosureBranch, ClosureRegion,
        CollectionCallKind,
    };

    use super::Projection;
    use crate::frame_source_operands::checked_projected_return;
    use crate::tests::bodies::empty_body;

    /// Owned returns retain the exact named supplier or independent pointer on each reached branch.
    #[test]
    fn owned_callable_return_selects_each_returned_local() -> Result<(), String> {
        let mut body = empty_body("select_callback");
        body.return_type = IncanType::Function {
            params: Vec::new(),
            return_type: Box::new(IncanType::Primitive(IncanPrimitiveType::Int)),
        };
        for id in [LocalId(0), LocalId(1), LocalId(2), LocalId(3)] {
            body.locals.push(LocalDecl {
                id,
                name: None,
                identity: None,
                ty: body.return_type.clone(),
                inferred_loan: false,
                origin: LocalOrigin::Temporary,
                scope: ScopeId(0),
                span: body.span,
            });
        }
        body.callable_representation = Some(CallableRepresentation {
            closure_holding_return: true,
            function_pointer_locals: vec![LocalId(3)],
            ..CallableRepresentation::default()
        });
        let mut projection = Projection::for_body(&body);
        projection.live.insert(3, CallableArgumentSource::Closure(1));
        assert_eq!(
            projection.argument_source(&body, 3, false, || false),
            Some(CallableArgumentSource::Local(3))
        );
        for (slot, source) in [
            (0, CallableArgumentSource::Local(0)),
            (2, CallableArgumentSource::Local(2)),
        ] {
            projection.live.insert(slot, source);
            projection.dominating.insert(slot, source);
        }
        let alias = Statement {
            kind: StatementKind::Assign {
                place: Place::from_local(LocalId(1)),
                rvalue: Rvalue::Use(Operand::place(Place::from_local(LocalId(0)), OwnershipFact::Move, true)),
            },
            span: body.span,
        };
        assert_eq!(projection.observe(&body, &alias, 2, &[], |_| None, &[]), None);
        for (region, id, expected) in [
            (ClosureRegion::Then, LocalId(1), 0),
            (ClosureRegion::Else, LocalId(2), 2),
        ] {
            let returned = Statement {
                kind: StatementKind::Return {
                    value: Some(Operand::place(Place::from_local(id), OwnershipFact::Copy, true)),
                },
                span: body.span,
            };
            let branches = [ClosureBranch { statement: 3, region }];
            let source = projection.observe(&body, &returned, 0, &branches, |_| None, &[]);
            let selected = checked_projected_return(&body, &returned, source)
                .ok_or("owned callable return did not retain its source")?;
            assert_eq!(selected.local, expected);
            assert!(matches!(selected.kind, CollectionCallKind::ProjectedReturn(input)
                if input.access == CheckedOperandAccess::Direct
                    && matches!(input.value, CheckedTextInput::Local { slot, clone: false } if slot == expected)));
        }
        let pointer_return = Statement {
            kind: StatementKind::Return {
                value: Some(Operand::place(Place::from_local(LocalId(3)), OwnershipFact::Copy, true)),
            },
            span: body.span,
        };
        let source = projection.observe(&body, &pointer_return, 4, &[], |_| None, &[]);
        assert_eq!(source, None);
        let selected = checked_projected_return(&body, &pointer_return, source)
            .ok_or("owned callable return did not retain the checked pointer")?;
        assert_eq!(selected.local, 3);
        assert!(matches!(selected.kind, CollectionCallKind::ProjectedReturn(input)
            if input.access == CheckedOperandAccess::Direct
                && matches!(input.value, CheckedTextInput::Local { slot: 3, clone: false })));
        Ok(())
    }

    /// A generic frame's local typed by its own type parameter is the source of a Rust callee's native callback at
    /// that callee's callback slot, and of no other argument. The callback slots come from the inventory the projection
    /// is given, because a dependency module's frames are projected after the unit joined its callables into the entry.
    #[test]
    fn a_type_parameter_local_at_a_native_callback_slot_is_its_source() -> Result<(), String> {
        let mut body = empty_body("forward");
        body.canonical = Some(CanonicalSymbolId::module_declaration(
            vec!["app".into()],
            "forward",
            SemanticSourceTargetKind::Function,
            body.span,
        ));
        body.type_parameters = vec!["TaskFuture".into(), "OnWin".into()];
        for (id, parameter) in [(LocalId(0), "TaskFuture"), (LocalId(1), "OnWin")] {
            body.locals.push(LocalDecl {
                id,
                name: None,
                identity: None,
                ty: IncanType::TypeVar(parameter.into()),
                inferred_loan: false,
                origin: LocalOrigin::Parameter,
                scope: ScopeId(0),
                span: body.span,
            });
        }
        let target = rust_item_identity("demo::arm").ok_or("no Rust item identity")?;
        let argument =
            |local| ArgumentElement::One(Operand::place(Place::from_local(local), OwnershipFact::Move, true));
        std::sync::Arc::make_mut(&mut body.block).stmts.push(Statement {
            kind: StatementKind::Call {
                destination: None,
                callee: Callee::Function(CallableTarget::Named(NamedCallableTarget {
                    name: "arm".into(),
                    direct_call_id: None,
                    builtin: None,
                    type_args: Vec::new(),
                    binding: ArgumentBinding::resolved_positional(2),
                    canonical: Some(target.clone()),
                    receiver_type: None,
                    trait_arguments: None,
                })),
                args: vec![argument(LocalId(0)), argument(LocalId(1))],
                may_panic: false,
            },
            span: HirSourceSpan::new(4, 9),
        });
        let mut module = BodyIrModule::declarations_only("app".into());
        module.bodies.push(body);
        let callables = [LoafCallable {
            canonical: target.clone(),
            item: "demo::arm".into(),
            parameters: Vec::new(),
            return_type: IncanType::Primitive(IncanPrimitiveType::Unit),
            type_parameters: Vec::new(),
            native_type_arguments: Vec::new(),
            native_callable_parameters: vec![NativeCallableParameter {
                parameter_slot: 1,
                type_argument_slot: 0,
            }],
            parameter_defaults: Vec::new(),
            declaration_frame: None,
        }];
        let sources = |callables: &[LoafCallable]| {
            crate::namespace_nominal_frames(&module, callables)
                .into_iter()
                .flat_map(|frame| frame.demands.callable_arguments)
                .map(|argument| (argument.target, argument.start, argument.slot, argument.source))
                .collect::<Vec<_>>()
        };
        assert_eq!(sources(&callables), [(target, 4, 1, CallableArgumentSource::Local(1))]);
        assert!(sources(&module.loaf_callables).is_empty());
        Ok(())
    }
}

//! Prove whole-loop static effects from checked bodies and retain native guard owners on existing cleanup paths.

use std::collections::{BTreeMap, BTreeSet};

use incan_mir_plan_native::plan::static_loan_accessor;
use incan_mir_plan_native::{ExternalFunction, Place, PlanType, RvalueKind, SourceSpan, assign};
use incan_semantics_core::body_ir::{
    AssertionKind, Block, Body, BodyIrModule, BuiltinFnId, CallableTarget, Callee, GlobalPlace, LocalId, Operand,
    OwnershipFact, Place as SourcePlace, PlaceElem, Rvalue, ScopeId, Statement, StatementKind, StaticDeclaration,
    StorageAccess,
};
use incan_semantics_core::{CanonicalSymbolId, IncanType, canonical_module_identity};

use crate::computed_statics::{
    has_native_static_cell, initialize_module_statics, is_computed_static, linked_static, linked_static_item,
    static_initializer_name, static_owner,
};
use crate::decls::static_slot;
use crate::frame::{Builder, drop_owned, read_place, temporary};
use crate::frame_storage_inputs::visit_frame_statements;
use crate::layout_types::shared_receiver_type;
use crate::namespace_executable::held_statements;
use crate::static_storage::static_carrier;

/// A checked source whose single eager loop consumer can hold its native static loan.
pub(crate) struct LoopSource {
    pub(crate) place: SourcePlace,
    pub(crate) adapter: LoopAdapter,
    /// Every static the loop and its callees read, its own sources included, in the global lock order. The loop
    /// takes all of these guards at its entry, so its body reads under held leases and acquires no further lock.
    pub(crate) guards: Vec<GlobalPlace>,
}

/// Immediate adapters keep only references or scalar ordering state under the same loop loan.
#[derive(Clone)]
pub(crate) enum LoopAdapter {
    Plain,
    Enumerate,
    Zip(SourcePlace),
    Sorted,
}

/// Admit source initializers whose exact builtin iterator is polled by this loop. Include every intervening
/// statement in the proof: a zip's second input must not change its already borrowed first input.
pub(crate) fn prepare(module: &BodyIrModule, builder: &mut Builder, block: &Block) -> Result<(), String> {
    if !block
        .stmts
        .iter()
        .any(|statement| matches!(statement.kind, StatementKind::Loop { .. }))
    {
        return Ok(());
    }
    let Some(identity) = &builder.body_identity else {
        return Ok(());
    };
    let mut bodies = module
        .bodies
        .iter()
        .filter(|body| body.canonical.as_ref() == Some(identity));
    let Some(frame) = bodies.next() else { return Ok(()) };
    if bodies.next().is_some()
        || frame.returned_view.is_some()
        || contains_reference(&frame.return_type)
        || crate::explicit_arguments::reference_contract(&builder.locals[0].ty).is_ok()
        || builder.carries_view
    {
        return Ok(());
    }
    let initialization_effects = uninitialized_modules(module, frame);
    for (end, statement) in block.stmts.iter().enumerate() {
        let StatementKind::Loop { body } = &statement.kind else {
            continue;
        };
        let iterators = body
            .stmts
            .iter()
            .filter_map(|statement| match &statement.kind {
                StatementKind::IterNext {
                    iterator: Operand::Place(read),
                    ..
                } => read.place.local_id(),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        for (start, initializer) in block.stmts[..end].iter().enumerate() {
            let StatementKind::Assign {
                place,
                rvalue: Rvalue::Use(Operand::Place(read)),
            } = &initializer.kind
            else {
                continue;
            };
            let Some(local) = place.local_id() else { continue };
            if !iterators.contains(&local)
                || !place.projection.is_empty()
                || (read.place.global().is_some() && read.fact != OwnershipFact::Borrow)
            {
                continue;
            }
            let Some((source, elided)) = original_source(module, builder, block, start, &read.place) else {
                continue;
            };
            let mut initialization_effects = initialization_effects.clone();
            // Acquiring this root initializes its owner before any read guard exists.
            if let Some(owner) = source
                .place
                .global()
                .and_then(|global| canonical_module_identity(&global.identity))
            {
                initialization_effects.remove(&owner);
            }
            if let LoopAdapter::Zip(right) = &source.adapter
                && right
                    .global()
                    .and_then(|global| canonical_module_identity(&global.identity))
                    .is_some_and(|owner| initialization_effects.contains(&owner))
            {
                continue;
            }
            let mut proof = LoopProof {
                module,
                visited: BTreeSet::new(),
                reads: BTreeMap::new(),
                frame,
                loop_scope: Some(body.scope),
                iterators: &iterators,
                initialization_effects: &initialization_effects,
            };
            if proof.statements(&block.stmts[start + 1..=end]) {
                let Some(guards) = loop_guards(&builder.program.statics, &source, proof.reads) else {
                    continue;
                };
                let mut source = source;
                source.guards = guards;
                let slot = builder.plan_local(local);
                let global = source.place.global().ok_or("static loop lost its source declaration")?;
                let slot_source = static_slot(&builder.program.statics, global)?;
                if !has_native_static_cell(&builder.program.statics[slot_source]) {
                    continue;
                }
                if !matches!(
                    static_carrier(builder, global)?,
                    PlanType::String | PlanType::List(..) | PlanType::Dict(..) | PlanType::Set(..)
                ) {
                    continue;
                }
                let constructors = std::sync::Arc::clone(&builder.program.constructors);
                crate::stored_collection_abi::retain_walk_carriers(&global.ty, &mut |ty| {
                    crate::options::retain_carrier(&constructors, module, &mut builder.intrinsics, ty, &builder.file)
                })?;
                let text = global.ty == IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Str);
                builder.static_loop_candidates.insert(slot, source);
                builder.static_loop_elided.extend(elided);
                if !text {
                    lend_read_only_items(builder, frame, body, local)?;
                }
            }
        }
    }
    Ok(())
}

/// A first entry to another computed module can execute arbitrary initializer code. Do not silently run it
/// under a loop guard; the current frame and guarded source owners have already initialized before acquisition.
fn uninitialized_modules(module: &BodyIrModule, frame: &Body) -> BTreeSet<String> {
    let mut owners: BTreeSet<_> = module
        .static_declarations
        .iter()
        .filter(|declaration| is_computed_static(declaration))
        .map(static_owner)
        .collect();
    if crate::computed_statics::enters_module_initialization(frame)
        && let Some(owner) = frame.canonical.as_ref().and_then(canonical_module_identity)
    {
        owners.remove(&owner);
    }
    owners
}

/// Follow only one-use compiler temporaries, preserving all authored values and evaluation-order effects.
fn original_source(
    module: &BodyIrModule,
    builder: &Builder,
    block: &Block,
    before: usize,
    source: &SourcePlace,
) -> Option<(LoopSource, Option<i64>)> {
    if let Some(global) = source.global() {
        let supported = source.projection.is_empty()
            || matches!(source.projection.as_slice(), [PlaceElem::Slice { .. }])
                && global
                    .ty
                    .collection_arguments(incan_lang::lang::types::collections::CollectionTypeId::List)
                    .is_some();
        return supported.then(|| {
            (
                LoopSource {
                    place: source.clone(),
                    adapter: LoopAdapter::Plain,
                    guards: Vec::new(),
                },
                None,
            )
        });
    }
    let local = source.local_id()?;
    if !source.projection.is_empty() {
        return None;
    }
    let body = module
        .bodies
        .iter()
        .find(|body| body.canonical == builder.body_identity)?;
    if body.locals.get(local.index())?.name.is_some() {
        return None;
    }
    let mut reads = 0;
    let mut writes = 0;
    let _: Result<(), ()> = visit_frame_statements(&block.stmts, &mut |statement| {
        statement.kind.visit_storage_accesses(|access| match access {
            StorageAccess::Operand(Operand::Place(read), _) if read.place.local_id() == Some(local) => reads += 1,
            StorageAccess::Destination(place) if place.local_id() == Some(local) => writes += 1,
            _ => {}
        });
        Ok(())
    });
    if reads != 1 || writes != 1 {
        return None;
    }
    // A header adapter must be adjacent; moving it across source work would change observation order.
    let statement = block.stmts.get(before.checked_sub(1)?)?;
    let (selected, adapter) = header_source(statement, local)?;
    if selected.global().is_none() {
        return None;
    }
    let (mut selected, _) = original_source(module, builder, block, before, selected)?;
    selected.adapter = adapter;
    Some((selected, Some(builder.plan_local(local))))
}

/// Resolve an immediate builtin producer without admitting list-only views for text or packed-byte carriers.
fn header_source(statement: &Statement, local: LocalId) -> Option<(&SourcePlace, LoopAdapter)> {
    let mut adapter = LoopAdapter::Plain;
    let selected = match &statement.kind {
        StatementKind::Assign {
            place,
            rvalue: Rvalue::Use(Operand::Place(read)),
        } if place.local_id() == Some(local) && place.projection.is_empty() => &read.place,
        StatementKind::Call {
            destination: Some(place),
            callee: Callee::Function(CallableTarget::Named(target)),
            args,
            ..
        } if place.local_id() == Some(local) && place.projection.is_empty() => {
            adapter = match target.builtin? {
                BuiltinFnId::Enumerate if args.len() == 1 => LoopAdapter::Enumerate,
                BuiltinFnId::Zip if args.len() == 2 => {
                    let Operand::Place(right) = args.get(1)?.as_one()? else {
                        return None;
                    };
                    if right.place.global().is_none() || !right.place.projection.is_empty() {
                        return None;
                    }
                    LoopAdapter::Zip(right.place.clone())
                }
                BuiltinFnId::Sorted if args.len() == 1 => LoopAdapter::Sorted,
                _ => return None,
            };
            let Operand::Place(read) = args.first()?.as_one()? else {
                return None;
            };
            if !read.place.projection.is_empty() {
                return None;
            }
            let list = incan_lang::lang::types::collections::CollectionTypeId::List;
            read.place.global()?.ty.collection_arguments(list)?;
            if let LoopAdapter::Zip(right) = &adapter {
                right.global()?.ty.collection_arguments(list)?;
            }
            // Custom comparisons can run source code; only the checked builtin Ord carriers use this view.
            if matches!(adapter, LoopAdapter::Sorted)
                && !read
                    .place
                    .global()?
                    .ty
                    .collection_arguments(incan_lang::lang::types::collections::CollectionTypeId::List)?
                    .first()
                    .is_some_and(|ty| {
                        matches!(
                            ty,
                            IncanType::Primitive(
                                incan_semantics_core::IncanPrimitiveType::Str
                                    | incan_semantics_core::IncanPrimitiveType::Int
                                    | incan_semantics_core::IncanPrimitiveType::Bool
                            )
                        )
                    })
            {
                return None;
            }
            &read.place
        }
        StatementKind::Call {
            destination: Some(place),
            callee: Callee::Method(target),
            args,
            ..
        } if place.local_id() == Some(local)
            && place.projection.is_empty()
            && (target.is_builtin_list_iter()
                || target.builtin_dict() == Some(incan_lang::lang::surface::dict_methods::DictMethodId::Keys)) =>
        {
            let Operand::Place(read) = args.first()?.as_one()? else {
                return None;
            };
            &read.place
        }
        _ => return None,
    };
    Some((selected, adapter))
}

/// Replace only a producer whose sole use is the admitted eager loop; its value is represented by that loop's view.
pub(crate) fn elides(builder: &Builder, statement: &Statement) -> bool {
    let place = match &statement.kind {
        StatementKind::Assign { place, .. } => Some(place),
        StatementKind::Call { destination, .. } => destination.as_ref(),
        _ => None,
    };
    place
        .and_then(SourcePlace::local_id)
        .is_some_and(|local| builder.static_loop_elided.contains(&builder.plan_local(local)))
}

/// Initialize an admitted loop's exact view before ordinary assignment lowering could snapshot its source.
pub(crate) fn initialize(builder: &mut Builder, target: &SourcePlace, span: &SourceSpan) -> Result<bool, String> {
    let Some(local) = target.local_id() else {
        return Ok(false);
    };
    if !target.projection.is_empty() {
        return Ok(false);
    }
    let slot = builder.plan_local(local);
    if !builder.static_loop_candidates.contains_key(&slot) {
        return Ok(false);
    }
    let Some(root) = lend_source(builder, slot, span)? else {
        return Ok(false);
    };
    builder.locals[usize::try_from(slot).map_err(|_| "invalid static loop slot")?].ty =
        crate::frame::place_type(&builder.locals, &root);
    let destination = incan_mir_plan_native::place(slot, span);
    let owns_view = crate::static_loop_adapters::owns_view(&crate::frame::place_type(&builder.locals, &root));
    if owns_view {
        crate::frame::forget_owned(builder, root.local);
    }
    // Transfer the fresh carrier once: a view without Drop is not necessarily Copy.
    builder.emit(assign(
        destination.clone(),
        RvalueKind::Use(read_place(root, true, span)),
        span,
    ));
    if owns_view {
        builder.owned.push(slot);
        builder.static_loop_owners.push((slot, slot));
    }
    let source = Operand::place(target.clone(), OwnershipFact::Borrow, false);
    crate::list_iteration::initialize_list_iterator(builder, &destination, &source, span)?;
    Ok(true)
}

/// Keep read-only item slots and their normalized enumerate/zip bindings as references. Those bindings move the
/// polled temporary into the source name; the transfer itself does not demand an owned element.
fn lend_read_only_items(
    builder: &mut Builder,
    frame: &Body,
    block: &Block,
    iterator: incan_semantics_core::body_ir::LocalId,
) -> Result<(), String> {
    for statement in &block.stmts {
        let StatementKind::IterNext {
            destination,
            iterator: Operand::Place(read),
            ..
        } = &statement.kind
        else {
            continue;
        };
        if read.place.local_id() != Some(iterator) {
            continue;
        }
        let Some(item) = destination.local_id() else { continue };
        let mut aliases = BTreeSet::new();
        if read_only_binding(frame, block, item, &mut aliases) {
            let pair = crate::static_loop_adapters::pair_item(builder, builder.plan_local(iterator))?;
            for item in aliases {
                let slot = builder.plan_local(item);
                let Ok(index) = usize::try_from(slot) else { continue };
                let ty = builder.locals[index].ty.clone();
                if let Some(pair) = &pair {
                    builder.locals[index].ty = pair.clone();
                    continue;
                }
                if crate::explicit_arguments::reference_contract(&ty).is_err()
                    && crate::static_storage::snapshot_owns(&ty)
                    && let Ok(reference) = shared_receiver_type(ty)
                {
                    builder.locals[index].ty = reference;
                }
            }
        }
    }
    Ok(())
}

/// Follow only whole-local transfers to read-only aliases. Mutation, a true owning use, or a projected transfer
/// preserves the existing owned element boundary. Each binding is inspected once in this candidate's alias graph.
fn read_only_binding(
    frame: &Body,
    block: &Block,
    item: incan_semantics_core::body_ir::LocalId,
    aliases: &mut BTreeSet<incan_semantics_core::body_ir::LocalId>,
) -> bool {
    if !local_in_scope(frame, item, block.scope) {
        return false;
    }
    if !aliases.insert(item) {
        return true;
    }
    visit_frame_statements(&block.stmts, &mut |statement| {
        let transfer = match &statement.kind {
            StatementKind::Assign {
                place,
                rvalue: Rvalue::Use(Operand::Place(read)),
            } if read.place.local_id() == Some(item)
                && read.place.projection.is_empty()
                && place.projection.is_empty() =>
            {
                place.local_id()
            }
            _ => None,
        };
        let mut read_only = true;
        statement.kind.visit_storage_accesses(|access| match access {
            StorageAccess::Operand(Operand::Place(read), _)
                if read.place.local_id() == Some(item)
                    && read.fact != OwnershipFact::Borrow
                    && read.fact != OwnershipFact::Copy
                    && transfer.is_none() =>
            {
                read_only = false
            }
            StorageAccess::Destination(place)
                if place.local_id() == Some(item) && !matches!(statement.kind, StatementKind::IterNext { .. }) =>
            {
                // An alias's initializing whole-local transfer is allowed; later writes are not.
                if !matches!(&statement.kind, StatementKind::Assign {
                    place, rvalue: Rvalue::Use(Operand::Place(read)),
                } if place.projection.is_empty() && read.place.projection.is_empty()
                    && read.place.local_id().is_some_and(|source| aliases.contains(&source)))
                {
                    read_only = false;
                }
            }
            _ => {}
        });
        if !read_only || transfer.is_some_and(|alias| !read_only_binding(frame, block, alias, aliases)) {
            return Err(());
        }
        Ok(())
    })
    .is_ok()
}

/// A rewritten native item reference must die inside the loop that owns its guard.
fn local_in_scope(frame: &Body, local: LocalId, scope: ScopeId) -> bool {
    let Some(local) = frame.locals.get(local.index()) else {
        return false;
    };
    let mut current = Some(local.scope);
    while let Some(selected) = current {
        if selected == scope {
            return true;
        }
        current = frame
            .scopes
            .iter()
            .find(|entry| entry.id == selected)
            .and_then(|entry| entry.parent);
    }
    false
}

/// One transient proof follows canonical checked bodies. No effect claim survives this lowering request.
struct LoopProof<'a> {
    module: &'a BodyIrModule,
    visited: BTreeSet<CanonicalSymbolId>,
    /// Each static the proven statements read, once, whatever the number of reads.
    reads: BTreeMap<CanonicalSymbolId, GlobalPlace>,
    frame: &'a Body,
    loop_scope: Option<ScopeId>,
    iterators: &'a BTreeSet<LocalId>,
    initialization_effects: &'a BTreeSet<String>,
}

/// Explicit borrowed outputs cannot outlive this loop's guard. Nested payloads retain that restriction too.
fn contains_reference(ty: &IncanType) -> bool {
    match ty {
        IncanType::Ref(_) | IncanType::RefMut(_) => true,
        IncanType::Tuple(types) | IncanType::Generic { args: types, .. } => types.iter().any(contains_reference),
        _ => false,
    }
}

/// Compiler-owned layouts have no user-defined formatting, hashing, comparison or copy callback.
fn native_value(ty: &IncanType) -> bool {
    match ty {
        IncanType::Primitive(_) | IncanType::Decimal { .. } => true,
        IncanType::Ref(ty) | IncanType::RefMut(ty) => native_value(ty),
        IncanType::Tuple(types) => types.iter().all(native_value),
        IncanType::Generic { base, args } => {
            incan_lang::lang::types::collections::from_str(base).is_some() && args.iter().all(native_value)
        }
        _ => false,
    }
}

impl LoopProof<'_> {
    /// Reject unbounded effects and suspension, including in same-frame matches and every reached source callee.
    fn statements(&mut self, statements: &[Statement]) -> bool {
        visit_frame_statements(statements, &mut |statement| {
            let mut accesses_proven = true;
            let mut read_statics = Vec::new();
            statement.kind.visit_storage_accesses(|access| match access {
                StorageAccess::Destination(place) if place.global().is_some() || self.escapes_loop(place) => accesses_proven = false,
                StorageAccess::Operand(Operand::Place(read), access) => {
                    if let Some(global) = read.place.global() {
                        read_statics.push(global);
                    }
                    if read.place.global().and_then(|global| canonical_module_identity(&global.identity))
                        .is_some_and(|owner| self.initialization_effects.contains(&owner))
                    {
                        accesses_proven = false;
                    }
                    if (access == incan_semantics_core::body_ir::OperandAccess::Write
                        && (read.place.global().is_some() || self.escapes_loop(&read.place)))
                        || (matches!(read.fact, OwnershipFact::Clone | OwnershipFact::Move)
                            && !self.native_place(&read.place) && !self.borrowed_place(&read.place)) {
                        accesses_proven = false;
                    }
                }
                StorageAccess::Unsupported => accesses_proven = false,
                _ => {}
            });
            if !accesses_proven { return Err(()); }
            for global in read_statics {
                self.reads.entry(global.identity.clone()).or_insert_with(|| global.clone());
            }
            match &statement.kind {
                StatementKind::Assign { rvalue: Rvalue::Format(parts), .. } if parts.iter().any(|part| {
                    matches!(part, incan_semantics_core::body_ir::FormatPart::Expr { operand, .. } if !self.native_operand(operand))
                }) => return Err(()),
                StatementKind::Assert { kind: AssertionKind::Raises { .. }, .. } => return Err(()),
                StatementKind::Drop { local } if self.frame.locals.get(local.index()).is_none_or(|local| {
                    !native_value(&local.ty) && !matches!(local.ty, IncanType::Ref(_) | IncanType::RefMut(_))
                        && !local.inferred_loan
                }) => return Err(()),
                StatementKind::Assign { place, .. } if place.global().is_some() => return Err(()),
                StatementKind::Await { .. } | StatementKind::Yield { .. } | StatementKind::Race { .. }
                | StatementKind::UnsafeRegion { .. } | StatementKind::Unsupported { .. } => return Err(()),
                StatementKind::Call { callee, args, destination, .. } => {
                    if destination.as_ref().is_some_and(|place| place.global().is_some())
                        || args.iter().filter_map(|arg| arg.as_one()).any(|arg| {
                            matches!(arg, Operand::Place(read) if read.fact == OwnershipFact::MutBorrow
                                && read.place.global().is_some())
                        })
                        || !self.callee(callee, args.iter().all(|arg| arg.as_one().is_some_and(|operand| self.native_operand(operand))))
                    {
                        return Err(());
                    }
                }
                // A deferred producer can execute unknown effects during a later poll; it cannot carry this loan.
                StatementKind::Assign { rvalue: Rvalue::Generator { .. } | Rvalue::Closure { .. }, .. } => return Err(()),
                _ => {}
            }
            Ok(())
        }).is_ok()
    }

    /// Unknown nominal values may invoke source callbacks at native formatting or copy boundaries.
    fn native_operand(&self, operand: &Operand) -> bool {
        match operand {
            Operand::Constant(_) => true,
            Operand::Place(read) => self.native_place(&read.place),
        }
    }

    /// Inspect a root's checked type without allocating another place or copying its projections.
    fn native_place(&self, place: &SourcePlace) -> bool {
        place
            .global()
            .map(|global| &global.ty)
            .or_else(|| {
                place
                    .local_id()
                    .and_then(|local| self.frame.locals.get(local.index()).map(|local| &local.ty))
            })
            .is_some_and(native_value)
    }

    /// Moving a checked loan transfers only its reference, so it cannot invoke an unknown native destructor.
    fn borrowed_place(&self, place: &SourcePlace) -> bool {
        place
            .local_id()
            .and_then(|local| self.frame.locals.get(local.index()))
            .is_some_and(|local| local.inferred_loan || matches!(local.ty, IncanType::Ref(_) | IncanType::RefMut(_)))
    }

    /// Do not replace a snapshot when a borrowed alias is written into storage surviving the loop. Scalar and
    /// owned outputs keep their ordinary copying boundary, while aliases scoped inside the loop stay under its guard.
    fn escapes_loop(&self, place: &SourcePlace) -> bool {
        let Some(scope) = self.loop_scope else { return false };
        let Some(local) = place.local_id() else { return false };
        if self.iterators.contains(&local) {
            return false;
        }
        let Some(declaration) = self.frame.locals.get(local.index()) else {
            return true;
        };
        contains_reference(&declaration.ty) && !local_in_scope(self.frame, local, scope)
    }

    /// Only compiler-owned operations or a unique checked source body prove an effect boundary. Unavailable
    /// imported/native/dynamic callees retain the source snapshot rather than guessing from their spelling.
    fn callee(&mut self, callee: &Callee, native_inputs: bool) -> bool {
        let identity = match callee {
            Callee::Helper(_) => return native_inputs,
            Callee::TypeMetadata(_) => return true,
            Callee::Function(CallableTarget::Named(target)) => {
                if let Some(builtin) = target.builtin {
                    return matches!(builtin, BuiltinFnId::Len | BuiltinFnId::Range | BuiltinFnId::IsInstance)
                        || native_inputs;
                }
                target.canonical.as_ref()
            }
            Callee::Method(target) => {
                if target.has_builtin_selection() {
                    return native_inputs;
                }
                target.canonical.as_ref()
            }
            _ => return false,
        };
        let Some(identity) = identity else { return false };
        if canonical_module_identity(identity).is_some_and(|owner| self.initialization_effects.contains(&owner)) {
            return false;
        }
        let mut bodies = self
            .module
            .bodies
            .iter()
            .filter(|body| body.canonical.as_ref() == Some(identity));
        let Some(body) = bodies.next() else { return false };
        if bodies.next().is_some()
            || body.returned_view.is_some()
            || contains_reference(&body.return_type)
            || body.params.iter().any(|parameter| {
                parameter.input_access == incan_semantics_core::IncanInputAccess::Owned && !native_value(&parameter.ty)
            })
        {
            return false;
        }
        // A callee whose statements this unit no longer holds may change anything the loop reads.
        let Some(statements) = held_statements(body) else {
            return false;
        };
        if !self.visited.insert(identity.clone()) {
            return true;
        }
        let enclosing = std::mem::replace(&mut self.frame, body);
        let enclosing_scope = self.loop_scope.take();
        let proven = self.statements(statements);
        self.frame = enclosing;
        self.loop_scope = enclosing_scope;
        proven
    }
}

/// Acquire the admitted iterator's guards and lend its whole payload. Each guard joins the frame's ordinary owner
/// ledger before any poll or source body code, so return and unwind already release it.
pub(crate) fn lend_source(builder: &mut Builder, iterator: i64, span: &SourceSpan) -> Result<Option<Place>, String> {
    let Some(source) = builder.static_loop_candidates.get(&iterator) else {
        return Ok(None);
    };
    let source = LoopSource {
        place: source.place.clone(),
        adapter: source.adapter.clone(),
        guards: source.guards.clone(),
    };
    let left = source.place.global().ok_or("static loop source has no cell")?;
    let right = match &source.adapter {
        LoopAdapter::Zip(right) => Some(right.global().ok_or("static zip has no second cell")?),
        _ => None,
    };
    // A source's first read may run its module initializer, which must not run under another guard.
    for root in std::iter::once(left).chain(right) {
        let declaration = &builder.program.statics[static_slot(&builder.program.statics, root)?];
        if is_computed_static(declaration) {
            let owner = static_owner(declaration);
            initialize_module_statics(builder, &owner, span)?;
        }
    }
    let (mut payload, mut paired) = (None, None);
    for global in &source.guards {
        let guard = acquire_guard(builder, iterator, global, span)?;
        if global.identity == left.identity {
            payload = Some(guard_payload(builder, guard.clone(), global, span)?);
        }
        if right.is_some_and(|right| right.identity == global.identity) {
            paired = Some(guard_payload(builder, guard, global, span)?);
        }
    }
    let payload = payload.ok_or("static loop lost its source guard")?;
    if matches!(source.adapter, LoopAdapter::Plain) {
        if source.place.projection.is_empty() {
            return Ok(Some(payload));
        }
        return crate::static_loop_slices::select(builder, &source.place, payload, span).map(Some);
    }
    crate::static_loop_adapters::select(builder, &source, payload, paired, span).map(Some)
}

/// The guards a proven loop takes at its entry: its sources and every static its body reads, each once, in the one
/// global lock order. A read of a static without a lock takes no guard. `None` keeps the loop's snapshot.
fn loop_guards(
    statics: &[StaticDeclaration],
    source: &LoopSource,
    mut reads: BTreeMap<CanonicalSymbolId, GlobalPlace>,
) -> Option<Vec<GlobalPlace>> {
    for root in std::iter::once(&source.place).chain(match &source.adapter {
        LoopAdapter::Zip(right) => Some(right),
        _ => None,
    }) {
        let global = root.global()?;
        reads.entry(global.identity.clone()).or_insert_with(|| global.clone());
    }
    let mut guards = Vec::with_capacity(reads.len());
    for global in reads.into_values() {
        if !has_native_static_cell(&statics[static_slot(statics, &global).ok()?]) {
            continue;
        }
        guards.push((crate::static_native_calls::lock_order(&global.identity)?, global));
    }
    guards.sort_by(|left, right| left.0.cmp(&right.0));
    Some(guards.into_iter().map(|(_, global)| global).collect())
}

/// Own one actual static lock in the frame's owner ledger. A same-thread enclosing loan of this storage is shared.
fn acquire_guard(
    builder: &mut Builder,
    iterator: i64,
    global: &GlobalPlace,
    span: &SourceSpan,
) -> Result<Place, String> {
    let slot = static_slot(&builder.program.statics, global)?;
    let declaration = &builder.program.statics[slot];
    if !has_native_static_cell(declaration) {
        return Err("static loop source has no native cell".into());
    }
    let path = if let Some(accessors) = linked_static(declaration) {
        let guard = accessors
            .guarded
            .as_ref()
            .ok_or("static loop lost its producer guard")?;
        linked_static_item(declaration, &static_loan_accessor(&guard.with_ref))
            .ok_or("static loop lost its producer identity")?
    } else {
        format!(
            "crate::{}",
            static_loan_accessor(&static_initializer_name(
                declaration,
                &builder.program.decorated_bindings
            ))
        )
    };
    let root = static_carrier(builder, global)?;
    let guard_type = PlanType::Applied("incan_native_runtime::StaticReadGuard".into(), vec![root]);
    let guard = temporary(builder, guard_type.clone(), span);
    let acquisition = ExternalFunction {
        path,
        type_arguments: Vec::new(),
        parameters: Vec::new(),
        return_type: guard_type,
        span: span.clone(),
    };
    builder
        .claim_declared(acquisition, span)?
        .emit_unowned(builder, Vec::new(), guard.clone(), span)?;
    builder.owned.push(guard.local);
    builder.static_loop_owners.push((iterator, guard.local));
    Ok(guard)
}

/// Lend the whole payload a held guard protects, bounded by that guard.
fn guard_payload(
    builder: &mut Builder,
    guard: Place,
    global: &GlobalPlace,
    span: &SourceSpan,
) -> Result<Place, String> {
    let root = static_carrier(builder, global)?;
    let guard_type = PlanType::Applied("incan_native_runtime::StaticReadGuard".into(), vec![root.clone()]);
    let guard_ref_type = PlanType::ScalarRef(vec![guard_type]);
    let guard_ref = temporary(builder, guard_ref_type.clone(), span);
    builder.emit(assign(guard_ref.clone(), RvalueKind::Borrow(guard), span));
    let reference = shared_receiver_type(root.clone())?;
    let payload = temporary(builder, reference.clone(), span);
    let accessor = ExternalFunction {
        path: "incan_native_runtime::static_guard_value".into(),
        type_arguments: vec![root],
        parameters: vec![guard_ref_type],
        return_type: reference,
        span: span.clone(),
    };
    builder.claim_declared(accessor, span)?.emit_unowned(
        builder,
        vec![read_place(guard_ref, false, span)],
        payload.clone(),
        span,
    )?;
    Ok(payload)
}

/// Release a loop's guard at the common exhaustion/break continuation; continue leaves that owner live.
pub(crate) fn release(builder: &mut Builder, iterator: i64, span: &SourceSpan) {
    while let Some(position) = builder
        .static_loop_owners
        .iter()
        .rposition(|(local, _)| *local == iterator)
    {
        let (_, owner) = builder.static_loop_owners.remove(position);
        drop_owned(builder, owner, span);
    }
}

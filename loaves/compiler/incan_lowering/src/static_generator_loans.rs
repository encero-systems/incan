//! Transfer the existing static-loop loan into a checked local generator's source cursor.

use crate::collections::{collection_arguments, leaf_type};
use crate::frame::{Builder, read_place, temporary};
use crate::layout_types::{collection_leaf, shared_receiver_type};
use crate::lists::list_element;
use crate::static_loop_loans::{LoopAdapter, LoopSource, acquire_guard};
use crate::static_native_calls::lock_order;
use crate::static_storage::{snapshot_owns, static_carrier};
use incan_mir_plan_native::{ExternalFunction, Function, Operand, Place, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    Block, BodyIrModule, GeneratorBody, Operand as SourceOperand, Rvalue, StatementKind,
};

/// Build a lazy source only for a canonical whole static whose lifetime the source checker admitted. Its guard
/// moves into the cursor, so terminals, exhaustion, early drop and unwind use ordinary generator cleanup.
pub(crate) fn source(
    builder: &mut Builder,
    source: &SourceOperand,
    reader: i64,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    let SourceOperand::Place(read) = source else {
        return Ok(None);
    };
    let selected = match read.place.global() {
        Some(_) => LoopSource {
            place: read.place.clone(),
            adapter: LoopAdapter::Plain,
            guards: Vec::new(),
        },
        None => {
            let Some(selected) = read
                .place
                .local_id()
                .and_then(|local| builder.static_loop_candidates.get(&builder.plan_local(local)))
            else {
                return Ok(None);
            };
            LoopSource {
                place: selected.place.clone(),
                adapter: selected.adapter.clone(),
                guards: Vec::new(),
            }
        }
    };
    selected_source(builder, &selected, reader, span).map(Some)
}

/// Transfer one authenticated immediate source view into the same retained cursor ABI.
fn selected_source(
    builder: &mut Builder,
    selected: &LoopSource,
    reader: i64,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let SourceLayout {
        family,
        arguments,
        element,
        bounds,
    } = SourceLayout::select(builder, &selected, span)?;
    let second = if let LoopAdapter::Zip(right) = &selected.adapter {
        Some(right)
    } else {
        None
    };
    let result = PlanType::Generator(collection_leaf(&element)?, 0);
    let left = selected.place.global().ok_or("static generator loan lost its source")?;
    let right = second
        .map(|right| right.global().ok_or("static generator zip lost its second source"))
        .transpose()?;
    // Take both guards in the one global lock order every static guard follows; the cursor receives them by role.
    let swapped = right.is_some_and(|right| lock_order(&right.identity) < lock_order(&left.identity));
    let mut roots = std::iter::once(left).chain(right).collect::<Vec<_>>();
    if swapped {
        roots.reverse();
    }
    let mut acquired = roots
        .into_iter()
        .map(|global| acquire_guard(builder, reader, global, span))
        .collect::<Result<Vec<_>, _>>()?;
    if swapped {
        acquired.reverse();
    }
    let parameters = acquired
        .iter()
        .map(|guard| crate::frame::place_type(&builder.locals, guard))
        .collect::<Vec<_>>();
    let guards = acquired.iter().map(|guard| guard.local).collect::<Vec<_>>();
    let operands = acquired
        .into_iter()
        .map(|guard| read_place(guard, true, span))
        .collect::<Vec<_>>();
    let suffix = if lent_item(&element) || family == "text" {
        "items"
    } else {
        "copied"
    };
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path: format!("incan_native_runtime::static_{family}_{suffix}"),
        type_arguments: arguments,
        parameters: parameters
            .into_iter()
            .chain(if family == "slice" {
                vec![
                    PlanType::Bool,
                    PlanType::Int,
                    PlanType::Bool,
                    PlanType::Int,
                    PlanType::Bool,
                    PlanType::Int,
                ]
            } else {
                Vec::new()
            })
            .collect(),
        return_type: result.clone(),
        span: span.clone(),
    };
    let output = temporary(builder, result, span);
    // SAFETY: the loop ownership proof refuses or copies every lent item that would outlive this retained cursor.
    builder.claim_declared(declaration, span)?.emit_result(
        builder,
        operands.into_iter().chain(bounds).collect(),
        output.clone(),
        span,
    )?;
    for guard in guards {
        crate::frame::forget_owned(builder, guard);
        builder.static_loop_owners.retain(|(_, owner)| *owner != guard);
    }
    builder.owned.push(output.local);
    builder.static_loop_owners.push((output.local, output.local));
    Ok(read_place(output, true, span))
}

/// A lazy builtin zip over two whole static lists retains their existing guards. An eager zip loop still uses its
/// own immediate-view selection, which elides this producer before it reaches builtin lowering.
pub(crate) fn zip_source(
    builder: &mut Builder,
    arguments: &[incan_semantics_core::body_ir::ArgumentElement],
    output: &Place,
    span: &SourceSpan,
) -> Result<bool, String> {
    let [left, right] = arguments else { return Ok(false) };
    let (Some(SourceOperand::Place(left)), Some(SourceOperand::Place(right))) = (left.as_one(), right.as_one()) else {
        return Ok(false);
    };
    if left.place.global().is_none() || right.place.global().is_none() {
        return Ok(false);
    }
    let source = LoopSource {
        place: left.place.clone(),
        adapter: LoopAdapter::Zip(right.place.clone()),
        guards: Vec::new(),
    };
    assign_lent(builder, output, span, |builder| {
        selected_source(builder, &source, output.local, span).map(Some)
    })
}

/// Overwrite a destination with a lent static cursor. Whatever the destination still owns, an earlier cursor and its
/// guard included, is dropped first, before the new guard is taken, through the same `drop_owned` an owning overwrite
/// uses, and its static-loan marker goes with it. Reports whether `lend` selected a cursor; without one the destination
/// is left to the owning route.
pub(crate) fn assign_lent(
    builder: &mut Builder,
    output: &Place,
    span: &SourceSpan,
    lend: impl FnOnce(&mut Builder) -> Result<Option<Operand>, String>,
) -> Result<bool, String> {
    crate::frame::drop_owned(builder, output.local, span);
    builder.static_loop_owners.retain(|(local, _)| *local != output.local);
    let Some(value) = lend(builder)? else {
        return Ok(false);
    };
    builder.locals[crate::plan_indices::table_position(output.local)].ty = crate::frame::value_type(builder, &value)?;
    retain_result(builder, &value, output);
    crate::frame::track_rvalue_moves(builder, &incan_mir_plan_native::RvalueKind::Use(value.clone()));
    builder.emit(incan_mir_plan_native::assign(
        output.clone(),
        incan_mir_plan_native::RvalueKind::Use(value),
        span,
    ));
    builder.owned.push(output.local);
    Ok(true)
}

/// The exact lazy source ABI, derived once from the same checked static and view selection as an eager loop.
struct SourceLayout {
    family: &'static str,
    arguments: Vec<PlanType>,
    element: PlanType,
    bounds: Vec<Operand>,
}

impl SourceLayout {
    /// Select only native carrier metadata and normalized view operands; no collection payload is copied.
    fn select(builder: &mut Builder, selected: &LoopSource, span: &SourceSpan) -> Result<Self, String> {
        let global = selected.place.global().ok_or("static generator loan lost its source")?;
        let ty = static_carrier(builder, global)?;
        let (mut family, mut arguments, mut item) = match &ty {
            PlanType::List(leaf, depth) => ("list", vec![list_element(leaf, *depth)], list_element(leaf, *depth)),
            PlanType::Dict(key, _) => ("dict", collection_arguments(&ty), leaf_type(key)),
            PlanType::Set(leaf) => ("set", collection_arguments(&ty), leaf_type(leaf)),
            PlanType::String => ("text", Vec::new(), PlanType::String),
            _ => return Err("checked static generator source has no collection carrier".into()),
        };
        if matches!(selected.adapter, LoopAdapter::Values) {
            let PlanType::Dict(_, value) = &ty else {
                return Err("static values source is not a dictionary".into());
            };
            family = "values";
            item = leaf_type(value);
        }
        let mut bounds = Vec::new();
        if let [projection @ incan_semantics_core::body_ir::PlaceElem::Slice { .. }] =
            selected.place.projection.as_slice()
        {
            family = "slice";
            bounds = crate::list_values::sequence_slice_bounds(builder, projection, span)?;
        } else if !selected.place.projection.is_empty() {
            return Err("checked static generator source requires a whole collection or list slice".into());
        }
        let lent = family != "text" && snapshot_owns(&item);
        let mut element = if lent {
            shared_receiver_type(item.clone())?
        } else {
            item.clone()
        };
        match &selected.adapter {
            LoopAdapter::Enumerate => {
                family = "enumerate";
                element = PlanType::Tuple(vec![
                    incan_mir_plan_native::TupleElement::Int,
                    crate::tuples::tuple_element(
                        &shared_receiver_type(item)?,
                        &incan_semantics_core::IncanType::Unknown,
                    )?,
                ]);
            }
            LoopAdapter::Sorted => family = "sorted",
            LoopAdapter::Zip(right) => {
                family = "zip";
                let ty = static_carrier(builder, right.global().ok_or("static zip lost its second source")?)?;
                let PlanType::List(leaf, depth) = ty else {
                    return Err("static zip requires list storage".into());
                };
                let right_item = list_element(&leaf, depth);
                arguments.push(right_item.clone());
                element = PlanType::Tuple(vec![
                    crate::tuples::tuple_element(
                        &shared_receiver_type(item)?,
                        &incan_semantics_core::IncanType::Unknown,
                    )?,
                    crate::tuples::tuple_element(
                        &shared_receiver_type(right_item)?,
                        &incan_semantics_core::IncanType::Unknown,
                    )?,
                ]);
            }
            _ => {}
        }
        Ok(Self {
            family,
            arguments,
            element,
            bounds,
        })
    }
}

/// Extend the same immediate-source selection and producer elision used by eager static loops. Only a compiler
/// temporary used once by this generator is replaced; authored snapshots keep their normal owning behavior.
pub(crate) fn prepare(module: &BodyIrModule, builder: &mut Builder, block: &Block) -> Result<(), String> {
    for (index, statement) in block.stmts.iter().enumerate() {
        let source = match &statement.kind {
            StatementKind::Assign {
                rvalue: Rvalue::Generator { source, .. },
                ..
            } => Some(source),
            StatementKind::Assign {
                place,
                rvalue: Rvalue::Use(source),
                ..
            } if builder
                .step_clauses
                .iter()
                .any(|(iterator, _, _)| place.local_id().is_some_and(|local| i64::from(local.0) == *iterator)) =>
            {
                Some(source)
            }
            StatementKind::Call {
                callee: incan_semantics_core::body_ir::Callee::Method(target),
                args,
                ..
            } if target.is_builtin_list_iter() => args.first().and_then(|arg| arg.as_one()),
            _ => None,
        };
        let Some(SourceOperand::Place(read)) = source else {
            continue;
        };
        let Some(local) = read.place.local_id() else { continue };
        let selected = crate::static_loop_loans::original_source(module, builder, block, index, &read.place)
            .or_else(|| values_source(module, builder, block, index, local));
        if let Some((source, elided)) = selected {
            builder.static_loop_candidates.insert(builder.plan_local(local), source);
            builder.static_loop_elided.extend(elided);
        }
    }
    Ok(())
}

/// A selected dictionary values cursor uses the dictionary's own guard rather than constructing an eager list.
fn values_source(
    module: &BodyIrModule,
    builder: &Builder,
    block: &Block,
    before: usize,
    local: incan_semantics_core::body_ir::LocalId,
) -> Option<(LoopSource, Option<i64>)> {
    use incan_lang::lang::surface::dict_methods::DictMethodId;
    use incan_semantics_core::body_ir::{Callee, StorageAccess};
    let frame = module
        .bodies
        .iter()
        .find(|frame| frame.canonical == builder.body_identity)?;
    if frame.locals.get(local.index())?.name.is_some() {
        return None;
    }
    let statement = block.stmts.get(before.checked_sub(1)?)?;
    let StatementKind::Call {
        destination: Some(destination),
        callee: Callee::Method(target),
        args,
        ..
    } = &statement.kind
    else {
        return None;
    };
    if destination.local_id() != Some(local) || target.builtin_dict() != Some(DictMethodId::Values) {
        return None;
    }
    let SourceOperand::Place(read) = args.first()?.as_one()? else {
        return None;
    };
    read.place.global()?;
    let mut uses = 0;
    let _: Result<(), std::convert::Infallible> =
        crate::frame_storage_inputs::visit_frame_statements(&block.stmts, &mut |statement| {
            statement.kind.visit_storage_accesses(|access| {
                if matches!(access, StorageAccess::Operand(SourceOperand::Place(read), _)
                    if read.place.local_id() == Some(local))
                {
                    uses += 1
                }
            });
            Ok(())
        });
    (uses == 1).then(|| {
        (
            LoopSource {
                place: read.place.clone(),
                adapter: LoopAdapter::Values,
                guards: Vec::new(),
            },
            Some(builder.plan_local(local)),
        )
    })
}

/// Preserve the source's native item loan when the lifted step binds it. Source types remain unchanged; this is
/// the same native storage selection used for read-only items of an eager static loop.
pub(crate) fn bind_item(builder: &mut Builder, binding: i64, source: &Operand) -> Result<(), String> {
    let ty = crate::frame::value_type(builder, source)?;
    let Some((leaf, depth)) = crate::generators::generator_shape(&ty) else {
        return Ok(());
    };
    let item = crate::generators::generator_element(&leaf, depth);
    if lent_item(&item) {
        let slot = crate::plan_indices::table_position(binding + 1 + builder.local_offset);
        builder.locals[slot].ty = item;
    }
    Ok(())
}

/// Forward an already lent item without invoking the source value's ordinary owning-copy operation. Only the
/// exact loan representation selected for this step's output can take this boundary.
pub(crate) fn yield_operand(
    builder: &mut Builder,
    value: &SourceOperand,
    element: &PlanType,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    if !lent_item(element) {
        return Ok(None);
    }
    let SourceOperand::Place(read) = value else {
        return Ok(None);
    };
    let root = crate::checked_values::scalar_place(builder, &read.place, span)?;
    Ok((crate::frame::place_type(&builder.locals, &root) == *element).then(|| read_place(root, false, span)))
}

/// A generator that forwards its lent item preserves that representation until an actual owning consumer. This
/// does not lend a transform's newly produced result or change the checked source type.
pub(crate) fn yielded_item(
    builder: &mut Builder,
    target: &Place,
    body: &GeneratorBody,
    binding: i64,
    source: &Operand,
) -> Result<(), String> {
    let ty = crate::frame::value_type(builder, source)?;
    let Some((leaf, depth)) = crate::generators::generator_shape(&ty) else {
        return Ok(());
    };
    if !lent_item(&crate::generators::generator_element(&leaf, depth)) {
        return Ok(());
    }
    let mut yields = 0;
    let mut forwards = true;
    let _: Result<(), std::convert::Infallible> =
        crate::frame_storage_inputs::visit_frame_statements(&body.stmts, &mut |statement| {
            if let StatementKind::Yield { value } = &statement.kind {
                yields += 1;
                forwards &= matches!(value, SourceOperand::Place(read) if read.place.projection.is_empty()
                    && read.place.local_id().is_some_and(|local| i64::from(local.0) == binding));
            }
            Ok(())
        });
    if yields > 0 && forwards {
        builder.locals[crate::plan_indices::table_position(target.local)].ty = ty;
    }
    Ok(())
}

/// Carry an internal item loan through whole-local generator transfers and their borrowed loop cursors.
pub(crate) fn propagate(
    builder: &mut Builder,
    target: &Place,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    let Rvalue::Use(SourceOperand::Place(read)) = value else {
        return Ok(());
    };
    if !read.place.projection.is_empty() || read.place.local_id().is_none() {
        return Ok(());
    }
    let source = crate::checked_values::scalar_place(builder, &read.place, span)?;
    let ty = crate::frame::place_type(&builder.locals, &source);
    let retains_static = owns_source(builder, source.local);
    let Some((leaf, depth)) = crate::generators::generator_shape(&ty) else {
        return Ok(());
    };
    let target_type = &mut builder.locals[crate::plan_indices::table_position(target.local)].ty;
    match target_type {
        PlanType::Generator(..) | PlanType::ZipIterator(..) => {
            *target_type = PlanType::Generator(leaf, depth);
            if retains_static {
                builder.static_loop_owners.push((target.local, target.local));
            }
        }
        PlanType::GeneratorMutRef(..) | PlanType::ZipIteratorMutRef(..) => {
            *target_type = PlanType::GeneratorMutRef(leaf, depth);
            if retains_static && read.last_use {
                builder.static_loop_owners.push((target.local, source.local));
            }
        }
        _ => {}
    }
    Ok(())
}

/// A lazy reader owns its guard through its native source cursor, recorded in the existing static-loan ledger.
pub(crate) fn owns_source(builder: &Builder, local: i64) -> bool {
    builder.static_loop_owners.iter().any(|entry| *entry == (local, local))
}

/// The input a predicate that only reads an item of this generator element takes: a static's lent item as it is, the
/// shared loan of an item that owns resources, and nothing for a Copy item, which the predicate reads by value.
pub(crate) fn lent_input(element: &PlanType) -> Option<PlanType> {
    if lent_item(element) {
        return Some(element.clone());
    }
    if !snapshot_owns(element) {
        return None;
    }
    shared_receiver_type(element.clone()).ok()
}

/// A native item can carry one loan directly or independent loans in a normalized enumeration/zip pair.
pub(crate) fn lent_item(ty: &PlanType) -> bool {
    crate::explicit_arguments::reference_contract(ty).is_ok()
        || *ty == PlanType::StrRef
        || matches!(ty, PlanType::Tuple(elements) if elements.iter()
            .any(|element| lent_item(&incan_mir_plan_native::tuple_element_type(element))))
}

/// Keep a deferred step and its constructor on the existing #2426 erased runtime ABI when their inputs retain
/// loans. A stored environment uses the native owned Callable carrier without auto traits, rather than a
/// call-scoped borrowed callback. The checked local reader lifetime owns its loans and grants no source escape. A
/// step's loan of its own environment's list, marked in `loans` by parameter position, is no such input: the call
/// borrows it and keeps nothing.
pub(crate) fn retain_step_lifetimes(function: &mut Function, loans: &[bool]) {
    if function.parameters.iter().enumerate().any(|(index, parameter)| {
        !loans.get(index).copied().unwrap_or(false)
            && (lent_item(&parameter.ty) || crate::closures::borrowed_capture(&parameter.ty))
    }) {
        function.signature_lifetimes =
            vec![vec![incan_mir_plan_native::plan::STATIC_SIGNATURE_LIFETIME.into()]; function.parameters.len() + 1];
        if let PlanType::BorrowingClosure(signature) = &function.return_type {
            function.return_type = PlanType::NativeClosure(signature.clone(), false, false);
            function.locals[0].ty = function.return_type.clone();
        }
    }
}

/// Transfer the retained source marker through an adapter or expression result. The actual owner moves through
/// the normal generator ABI; a final-use loop can then release it on the existing exhaustion/break continuation.
pub(crate) fn retain_result(builder: &mut Builder, source: &Operand, output: &Place) {
    if let incan_mir_plan_native::OperandKind::Move(source) = &source.kind
        && owns_source(builder, source.local)
    {
        builder.static_loop_owners.push((output.local, output.local));
    }
}

/// A later static clause acquires the same source loan when that deferred clause is reached. The source checker
/// retains its dependency through the complete outer reader lifetime; no list snapshot enters the nested step.
pub(crate) fn initialize_clause(
    builder: &mut Builder,
    destination: &incan_semantics_core::body_ir::Place,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<bool, String> {
    let Some(local) = destination.local_id() else {
        return Ok(false);
    };
    if builder.step_element.is_none()
        || !destination.projection.is_empty()
        || !builder
            .step_clauses
            .iter()
            .any(|(_, source, _)| matches!(source, SourceOperand::Place(read) if read.place.local_id() == Some(local)))
    {
        return Ok(false);
    }
    let Rvalue::Use(source) = value else { return Ok(false) };
    let slot = builder.plan_local(local);
    let target = incan_mir_plan_native::place(slot, span);
    assign_lent(builder, &target, span, |builder| {
        self::source(builder, source, slot, span)
    })
}

/// Count-limited and predicate adapters retain their source item's native loan. Mapping keeps its independent
/// checked output; collection terminals materialize owned values at their own boundary.
pub(crate) fn adapter_result(
    builder: &mut Builder,
    method: incan_lang::lang::surface::iterator_methods::IteratorMethodId,
    source: &PlanType,
    argument: Option<&PlanType>,
    output: &Place,
) -> Result<PlanType, String> {
    use incan_lang::lang::surface::iterator_methods::IteratorMethodId;
    let slot = crate::plan_indices::table_position(output.local);
    if matches!(
        method,
        IteratorMethodId::Take
            | IteratorMethodId::Skip
            | IteratorMethodId::Filter
            | IteratorMethodId::TakeWhile
            | IteratorMethodId::SkipWhile
            | IteratorMethodId::Chain
    ) {
        builder.locals[slot].ty = source.clone();
    }
    if let Some((leaf, depth)) = crate::generators::generator_shape(source) {
        let item = crate::generators::generator_element(&leaf, depth);
        let pair = match method {
            IteratorMethodId::Enumerate => Some((PlanType::Int, item)),
            IteratorMethodId::Zip => argument
                .and_then(crate::generators::generator_shape)
                .map(|(leaf, depth)| (item, crate::generators::generator_element(&leaf, depth))),
            _ => None,
        };
        if let Some((left, right)) = pair {
            let components = [left, right]
                .iter()
                .map(|ty| crate::tuples::tuple_element(ty, &incan_semantics_core::IncanType::Unknown))
                .collect::<Result<Vec<_>, _>>()?;
            builder.locals[slot].ty = PlanType::Generator(incan_mir_plan_native::ListLeaf::Tuple(components), 0);
        }
    }
    Ok(builder.locals[slot].ty.clone())
}

/// Apply the existing eager-loop read-only item analysis to a loop polling a generator of lent items. Owning uses
/// retain their original item storage and copy at that explicit boundary.
pub(crate) fn lend_items(module: &BodyIrModule, builder: &mut Builder, block: &Block) -> Result<(), String> {
    let Some(frame) = module
        .bodies
        .iter()
        .find(|frame| frame.canonical == builder.body_identity)
    else {
        return Ok(());
    };
    for statement in &block.stmts {
        let StatementKind::IterNext {
            iterator: SourceOperand::Place(read),
            ..
        } = &statement.kind
        else {
            continue;
        };
        let Some(local) = read.place.local_id() else { continue };
        let ty = &builder.locals[crate::plan_indices::table_position(builder.plan_local(local))].ty;
        if let Some((leaf, depth)) = crate::generators::generator_shape(ty)
            && lent_item(&crate::generators::generator_element(&leaf, depth))
        {
            crate::static_loop_loans::lend_read_only_items(builder, frame, block, local)?;
        }
    }
    Ok(())
}

/// An inferred shared mapper reads the lent scalar or pair directly, without materializing its input binding.
/// A checked owning use still converts that value at its ordinary ownership boundary.
pub(crate) fn callback_storage(actual: &PlanType, declared: &PlanType) -> Option<PlanType> {
    if crate::explicit_arguments::reference_contract(actual)
        .is_ok_and(|(referent, writable)| referent == *declared && !writable)
    {
        return Some(actual.clone());
    }
    let (PlanType::Tuple(from), PlanType::Tuple(to)) = (actual, declared) else {
        return None;
    };
    (lent_item(actual)
        && from.len() == to.len()
        && from.iter().zip(to).all(|(from, to)| {
            let from = incan_mir_plan_native::tuple_element_type(from);
            let to = incan_mir_plan_native::tuple_element_type(to);
            from == to
                || crate::explicit_arguments::reference_contract(&from)
                    .is_ok_and(|(referent, writable)| referent == to && !writable)
        }))
    .then(|| actual.clone())
}

/// A one-use callback with a shared input reads its item where the generator holds it. A mapper over a static's lent
/// items takes that loan directly, including a Callable promoted to a function item; a retained output is copied by
/// the ordinary return boundary. A predicate (`filter`, `take_while`, `skip_while`, `find`) that only reads its item is
/// lent each tested item of any generator, so the adapter keeps the original and copies nothing. A closure binds its
/// lent input by the ordinary rules, so one that keeps it copies it there; a named function is lent its item only when
/// its own input is shared. A callback read anywhere else keeps its owned input and the ordinary copy at the call.
pub(crate) fn lend_callback(
    builder: &mut Builder,
    target: &Place,
    parameters: &[incan_semantics_core::body_ir::CallableParam],
    closure: bool,
) -> Result<(), String> {
    use incan_lang::lang::surface::iterator_methods::IteratorMethodId;
    use incan_semantics_core::body_ir::{Callee, OperandAccess, StorageAccess};
    let [parameter] = parameters else { return Ok(()) };
    if parameter.mutable
        || parameter.native_owned
        || !matches!(
            parameter.input_access,
            incan_semantics_core::IncanInputAccess::Inferred
                | incan_semantics_core::IncanInputAccess::InferredShared
                | incan_semantics_core::IncanInputAccess::Shared
        )
    {
        return Ok(());
    }
    let Some(block) = &builder.checked_block else {
        return Ok(());
    };
    let mut reads = 0;
    let mut item = None;
    let _: Result<(), std::convert::Infallible> =
        crate::frame_storage_inputs::visit_frame_statements(&block.stmts, &mut |statement| {
            statement.kind.visit_storage_accesses(|access| {
                if let StorageAccess::Operand(SourceOperand::Place(read), access) = access
                    && access != OperandAccess::Write
                    && read
                        .place
                        .local_id()
                        .is_some_and(|local| builder.plan_local(local) == target.local)
                {
                    reads += 1;
                }
            });
            if let StatementKind::Call {
                callee: Callee::Method(method),
                args,
                ..
            } = &statement.kind
                && let Some(method) = method.builtin_iterator().or_else(|| method.builtin_generator())
                && let [receiver, callback] = args.as_slice()
                && matches!(callback.as_one(), Some(SourceOperand::Place(read))
                    if read.place.local_id().is_some_and(|local| builder.plan_local(local) == target.local))
                && let Some(SourceOperand::Place(receiver)) = receiver.as_one()
                && let Some(local) = receiver.place.local_id()
                && let Some((leaf, depth)) = crate::generators::generator_shape(
                    &builder.locals[crate::plan_indices::table_position(builder.plan_local(local))].ty,
                )
            {
                let selected = crate::generators::generator_element(&leaf, depth);
                item = match method {
                    IteratorMethodId::Map => lent_item(&selected).then_some(selected),
                    IteratorMethodId::Filter
                    | IteratorMethodId::TakeWhile
                    | IteratorMethodId::SkipWhile
                    | IteratorMethodId::Find
                        if closure || parameter.input_access.is_shared() =>
                    {
                        lent_input(&selected)
                    }
                    _ => None,
                };
            }
            Ok(())
        });
    if reads == 1
        && let Some(item) = item
    {
        let ty = &mut builder.locals[crate::plan_indices::table_position(target.local)].ty;
        if let PlanType::FunctionPointer(signature) | PlanType::Closure(signature) = ty
            && signature.len() == 2
        {
            signature[0] = item;
        }
    }
    Ok(())
}

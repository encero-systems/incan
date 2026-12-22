//! Keep a guarded static's loan alive through an exact native call.

use incan_mir_plan_native::{
    ExternalFunction, Operand, Place, PlanType, RvalueKind, SourceSpan, assign as plan_assign,
};
use std::collections::HashSet;

use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, BodyIrModule, BoundArgument, LocalId, Operand as SourceOperand, OwnershipFact,
    Place as SourcePlace, PlaceElem, PlaceOperand,
};
use incan_semantics_core::stable_identity::StableDeclarationId;
use incan_semantics_core::{CanonicalSymbolId, IncanInputAccess, IncanType};

use crate::call_arguments::{SlotPolicy, call_argument_operand, ordered_slot_operands};
use crate::callable_calls::deliver_callable_result;
use crate::checked_values::scalar_operand;
use crate::computed_statics::has_native_static_cell;
use crate::explicit_arguments::reference_contract;
use crate::frame::{Builder, forget_owned, read_place, temporary, value_type};
use crate::helper_sites::HelperSite;
use crate::plan_indices::plan_index;
use crate::static_observations::StaticObservation;
use crate::static_reach::{callable_literal, statics_reached};
use crate::static_storage::snapshot_owns;

/// The ordinary inputs a static helper receives, and the checked arguments rebased into its frame.
#[derive(Default)]
struct CapturedInputs {
    values: Vec<(PlanType, Operand)>,
    owned: Vec<i64>,
    arguments: Vec<ArgumentElement>,
}

impl CapturedInputs {
    /// Freeze one already evaluated input in a helper parameter. Only real owners enter that helper's drop ledger.
    fn input(&mut self, ty: PlanType, value: Operand) -> Result<SourceOperand, String> {
        let local = self.values.len() + 1;
        let source = LocalId(u32::try_from(local).map_err(|_| "static call exceeds Body IR local range")?);
        let reference = reference_contract(&ty).ok();
        if reference.is_none() && snapshot_owns(&ty) {
            self.owned.push(plan_index(local) + 1);
        }
        let fact = if reference.is_some_and(|(_, mutable)| mutable) {
            OwnershipFact::MutBorrow
        } else {
            OwnershipFact::Move
        };
        self.values.push((ty, value));
        Ok(SourceOperand::place(SourcePlace::from_local(source), fact, true))
    }

    /// Evaluate an index outside the guard and forward it without copying any surrounding collection.
    fn index(
        &mut self,
        builder: &mut Builder,
        source: &SourceOperand,
        span: &SourceSpan,
    ) -> Result<SourceOperand, String> {
        let value = scalar_operand(builder, source, span)?;
        let ty = value_type(builder, &value)?;
        self.input(ty, value)
    }

    /// Rebase just the selected static root; each index is evaluated once before any guard is acquired.
    fn guarded_place(
        &mut self,
        builder: &mut Builder,
        read: &PlaceOperand,
        root: &CanonicalSymbolId,
        span: &SourceSpan,
    ) -> Result<SourceOperand, String> {
        let mut place = if read.place.global().is_some_and(|global| &global.identity == root) {
            SourcePlace::from_local(LocalId(0))
        } else {
            // Retain only the other root's checked identity and carrier metadata, never its runtime payload.
            SourcePlace::from_global(read.place.global().ok_or("invalid static native root")?.clone())
        };
        for step in &read.place.projection {
            place.projection.push(match step {
                PlaceElem::Index(index) => PlaceElem::Index(Box::new(self.index(builder, index, span)?)),
                PlaceElem::Slice { start, end, step } => PlaceElem::Slice {
                    start: start
                        .as_deref()
                        .map(|value| self.index(builder, value, span).map(Box::new))
                        .transpose()?,
                    end: end
                        .as_deref()
                        .map(|value| self.index(builder, value, span).map(Box::new))
                        .transpose()?,
                    step: step
                        .as_deref()
                        .map(|value| self.index(builder, value, span).map(Box::new))
                        .transpose()?,
                },
                other => other.clone(),
            });
        }
        Ok(SourceOperand::place(place, read.fact, read.last_use))
    }
}

/// Whether the exact native invocation needs an exclusive static guard.
pub(crate) fn has_static_loan(arguments: &[ArgumentElement]) -> bool {
    arguments.iter().filter_map(ArgumentElement::as_one).any(|value| {
        matches!(value, SourceOperand::Place(read) if read.fact == OwnershipFact::MutBorrow && read.place.global().is_some())
    })
}

/// Refuse a call that keeps a static exclusively locked while a Callable argument is proven to reach that static.
///
/// A call holds the exclusive guard of each static it lends mutably for as long as it runs, and the callee may call
/// any Callable argument meanwhile. A Callable bound to one checked literal of this frame is followed through every
/// source body it calls: one that names a locked static, or reads a static whose lock comes earlier in the global
/// order, is refused. A Callable whose body is not known here is accepted; the runtime refuses its same-thread
/// relock by name. Any call that lends no static mutably returns after one pass over its arguments.
pub(crate) fn prove_locked_callables(
    module: &BodyIrModule,
    builder: &Builder,
    arguments: &[ArgumentElement],
    receiver: bool,
) -> Result<(), String> {
    let mut locked = Vec::new();
    for value in arguments.iter().filter_map(ArgumentElement::as_one) {
        if let SourceOperand::Place(read) = value
            && read.fact == OwnershipFact::MutBorrow
            && let Some(global) = read.place.global()
        {
            locked.push(&global.identity);
        }
    }
    let Some(name) = locked.first().map(|identity| identity.declaration_name.as_str()) else {
        return Ok(());
    };
    let Some(frame) = builder.body_identity.as_ref().and_then(|identity| {
        module
            .bodies
            .iter()
            .find(|body| body.canonical.as_ref() == Some(identity))
    }) else {
        return Ok(());
    };
    let last = locked.iter().filter_map(|identity| lock_order(identity)).max();
    for (position, value) in arguments.iter().enumerate() {
        let Some(SourceOperand::Place(read)) = value.as_one() else {
            continue;
        };
        let Some(literal) = read.place.local_id().and_then(|local| callable_literal(frame, local)) else {
            continue;
        };
        let reach = statics_reached(module, frame, &literal.stmts, Some(&literal.result));
        let statics = &builder.program.statics;
        let refused = reach.iter().find_map(|(identity, reached)| {
            if locked.contains(&identity) {
                return Some((identity, reached, None));
            }
            let locks = statics
                .iter()
                .find(|declaration| &declaration.canonical == identity)
                .is_some_and(has_native_static_cell);
            (locks && lock_order(identity).is_none_or(|order| Some(order) <= last)).then_some((
                identity,
                reached,
                Some(()),
            ))
        });
        let Some((identity, reached, earlier)) = refused else {
            continue;
        };
        // Name the argument as written: a method's receiver is not one of them.
        let argument = position + usize::from(!receiver);
        let used = if reached.changes { "changes" } else { "reads" };
        let through = reached
            .path
            .iter()
            .map(|callee| format!(" through `{callee}`"))
            .collect::<String>();
        let order = if earlier.is_some() {
            format!(", whose lock is taken before `{name}`'s")
        } else {
            String::new()
        };
        return Err(format!(
            "this call keeps static `{name}` locked for its whole run, and the Callable passed as argument {argument} \
             {used} `{}`{order}{through}; take the value into a local, make the call on the local, and store it back \
             into `{name}`",
            identity.declaration_name
        ));
    }
    Ok(())
}

/// Resolve each root once, initialize outside all guards, then lock by declaration identity to avoid lock inversion.
struct GuardedRoot {
    identity: CanonicalSymbolId,
    order: StableDeclarationId,
    observation: StaticObservation,
}

/// Prepare guard ownership before a native call. The set borrows checked identities; the vector owns only ABI metadata.
fn guarded_roots(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    span: &SourceSpan,
) -> Result<Vec<GuardedRoot>, String> {
    let mut seen = HashSet::new();
    let mut roots = Vec::new();
    for value in arguments.iter().filter_map(ArgumentElement::as_one) {
        let SourceOperand::Place(read) = value else { continue };
        let Some(global) = read.place.global() else { continue };
        if read.fact != OwnershipFact::MutBorrow || !seen.insert(&global.identity) {
            continue;
        }
        let mut observation = StaticObservation::for_mut_root(builder, &read.place, span)?
            .ok_or("invalid checked mutable static without guarded storage")?;
        observation.initialize(builder, span)?;
        roots.push(GuardedRoot {
            identity: global.identity.clone(),
            order: lock_order(&global.identity).ok_or("invalid native static declaration identity")?,
            observation,
        });
    }
    roots.sort_by(|left, right| left.order.cmp(&right.order));
    Ok(roots)
}

/// The one order every guard on a static is taken in, by every thread and in every compilation: a static's
/// declaration identity, which names its owning library and module in every compilation that sees it.
pub(crate) fn lock_order(identity: &CanonicalSymbolId) -> Option<StableDeclarationId> {
    StableDeclarationId::from_canonical(identity, None, None)
}

/// Borrow the parameter slot recorded for this written input, leaving validation to the ordinary slot binder.
fn parameter_slot(binding: &ArgumentBinding, written: usize) -> Result<usize, String> {
    match binding {
        ArgumentBinding::Resolved { arguments, .. } | ArgumentBinding::ResolvedDeclarationOrder { arguments, .. } => {
            arguments
                .get(written)
                .map(|bound| bound.slot)
                .ok_or_else(|| "invalid static native argument binding".into())
        }
        ArgumentBinding::UnresolvedPositional => Ok(written),
    }
}

/// Freeze ordinary native arguments and static indices in their retained source order.
fn capture_inputs(
    builder: &mut Builder,
    root: &CanonicalSymbolId,
    binding: &ArgumentBinding,
    arguments: &[ArgumentElement],
    parameters: &[PlanType],
    span: &SourceSpan,
) -> Result<CapturedInputs, String> {
    let mut captured = CapturedInputs::default();
    for (written, argument) in arguments.iter().enumerate() {
        let source = argument.as_one().ok_or("invalid static native spread argument")?;
        let value = if let SourceOperand::Place(read) = source
            && read.fact == OwnershipFact::MutBorrow
            && read.place.global().is_some()
        {
            captured.guarded_place(builder, read, root, span)?
        } else {
            let slot = parameter_slot(binding, written)?;
            let ty = parameters.get(slot).ok_or("invalid static native parameter slot")?;
            let value = builder.at_helper_site(HelperSite::CallInput(slot), |builder| {
                call_argument_operand(builder, source, ty, span, true, IncanInputAccess::Inferred)
            })?;
            captured.input(ty.clone(), value)?
        };
        captured.arguments.push(ArgumentElement::One(value));
    }
    Ok(captured)
}

/// Invoke an exact native function while its checked static inputs remain exclusively guarded.
/// Indices and source defaults are evaluated outside the guards; only the owned call result leaves them.
#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_static_native_call(
    module: &BodyIrModule,
    builder: &mut Builder,
    declaration: &ExternalFunction,
    binding: &ArgumentBinding,
    arguments: &[ArgumentElement],
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let roots = guarded_roots(builder, arguments, span)?;
    emit_guarded_call(
        module,
        builder,
        declaration,
        binding,
        arguments,
        roots.into_iter(),
        output,
        span,
    )
}

/// Forward frozen operands through one helper per distinct root. Every root is resolved once, before recursion.
#[allow(clippy::too_many_arguments)]
fn emit_guarded_call(
    module: &BodyIrModule,
    builder: &mut Builder,
    declaration: &ExternalFunction,
    binding: &ArgumentBinding,
    arguments: &[ArgumentElement],
    mut roots: std::vec::IntoIter<GuardedRoot>,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let Some(root) = roots.next() else {
        let operands = ordered_slot_operands(
            builder,
            binding,
            arguments,
            &declaration.parameters,
            span,
            &SlotPolicy {
                owned: true,
                positional: true,
                ..SlotPolicy::default()
            },
        )?;
        return crate::calls::emit_native_delegation(
            module,
            builder,
            declaration.clone(),
            operands,
            output,
            true,
            span,
        );
    };
    let mut captured = capture_inputs(
        builder,
        &root.identity,
        binding,
        arguments,
        &declaration.parameters,
        span,
    )?;
    let replacement = crate::calls::source_take_replacement(module, builder, declaration, span)?;
    // Only the source-default adapter needs a new small binding record; ordinary calls borrow the existing one.
    let mut selected_binding = std::borrow::Cow::Borrowed(binding);
    let selected = if let Some((selected, value)) = replacement {
        let value = captured.input(selected.return_type.clone(), value)?;
        let written_position = captured.arguments.len();
        captured.arguments.push(ArgumentElement::One(value));
        match selected_binding.to_mut() {
            ArgumentBinding::Resolved { arguments, .. }
            | ArgumentBinding::ResolvedDeclarationOrder { arguments, .. } => {
                arguments.push(BoundArgument {
                    slot: selected.parameters.len() - 1,
                    written_position,
                });
            }
            ArgumentBinding::UnresolvedPositional => {}
        }
        std::borrow::Cow::Owned(selected)
    } else {
        std::borrow::Cow::Borrowed(declaration)
    };
    let result_type = selected.return_type.clone();
    deliver_callable_result(builder, output, result_type.clone(), span, |builder, destination| {
        let value = root
            .observation
            .emit_mut(builder, result_type.clone(), captured.values, span, |frame, _| {
                frame.owned.extend(captured.owned);
                let output = temporary(frame, result_type, span);
                emit_guarded_call(
                    module,
                    frame,
                    &selected,
                    &selected_binding,
                    &captured.arguments,
                    roots,
                    output.clone(),
                    span,
                )?;
                Ok(read_place(output, true, span))
            })?;
        forget_owned(builder, value.local);
        builder.emit(plan_assign(
            destination,
            RvalueKind::Use(read_place(value, true, span)),
            span,
        ));
        Ok(())
    })
}

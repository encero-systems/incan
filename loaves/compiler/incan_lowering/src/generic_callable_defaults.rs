//! Specialize calls that omit arguments of a statically retained generic function item.

use std::collections::BTreeSet;

use incan_lang::lang::callables;
use incan_mir_plan_native::{CallableDefaultSourceRecord, PlanType};
use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, Body, BodyIrModule, CallableParamDefault, CallableTarget, Callee, LocalId,
    NamedCallableTarget, Operand, OwnershipFact, Rvalue, Statement, StatementKind,
};
use incan_semantics_core::semantic_digest::semantic_digest;
use incan_semantics_core::stable_identity::StableDeclarationId;
use incan_semantics_core::{CanonicalSymbolId, IncanType};

use crate::compiler_record_adapters::{checked_type, native_checked_type};
use crate::frame::Builder;
use crate::function_items::ItemDefaultSource;
use crate::generic_callables::argument_storage;
use crate::instance_products::template_position;
use crate::method_calls::is_std_primitives_method;
use crate::plan_indices::plan_index;
use crate::plan_product_inputs::signed_template;
use crate::program_context::ProgramContext;

/// Default authority for one generic parameter. Its portable identity excludes source positions.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct GenericCallableDefault {
    pub(crate) slot: usize,
    supplier: String,
    source: ItemDefaultSource,
    omitted: Vec<usize>,
    witness: String,
}

/// Locate the exact declaration of an item before testing demand, retaining no authority for ordinary calls.
pub(crate) fn named_default_suppliers(
    module: &BodyIrModule,
    builder: &Builder,
    template: &Body,
    arguments: &[ArgumentElement],
    binding: &ArgumentBinding,
) -> Result<Vec<GenericCallableDefault>, String> {
    let Some(bindings) = binding.slot_arguments() else {
        return Ok(Vec::new());
    };
    let mut defaults = Vec::new();
    for (argument, bound) in arguments.iter().zip(bindings) {
        let Some(parameter) = template.params.get(bound.slot) else {
            continue;
        };
        if !matches!(parameter.ty, IncanType::TypeVar(_)) {
            continue;
        }
        let Some(PlanType::FunctionItem(item, signature)) = argument_storage(builder, argument) else {
            continue;
        };
        let Some(source) = builder.item_defaults.get(&item) else {
            continue;
        };
        let Some(input_count) = signature.len().checked_sub(1) else {
            continue;
        };
        let mut omitted = BTreeSet::new();
        if !scan_calls(&template.block.stmts, parameter.local, input_count, &mut omitted) || omitted.is_empty() {
            continue;
        }
        let omitted: Vec<_> = omitted.into_iter().collect();
        let (supplier, witness) = supplier_witness(module, source, &omitted)?;
        defaults.push(GenericCallableDefault {
            slot: bound.slot,
            supplier,
            source: source.clone(),
            omitted,
            witness,
        });
    }
    defaults.sort_by_key(|binding| binding.slot);
    Ok(defaults)
}

/// Find omissions made directly through this parameter. A write or mutable escape makes its initial item identity
/// insufficient to specialize later calls.
fn scan_calls(statements: &[Statement], local: LocalId, input_count: usize, omitted: &mut BTreeSet<usize>) -> bool {
    statements.iter().all(|statement| match &statement.kind {
        StatementKind::Call {
            destination,
            callee,
            args,
            ..
        } => {
            if destination.as_ref().and_then(|place| place.local_id()) == Some(local) {
                return false;
            }
            if let Some((binding, offset)) = selected_call(callee, args, local) {
                if let Some(slots) = omitted_slots(binding, input_count) {
                    omitted.extend(slots);
                    return !args[offset..].iter().any(|arg| mutable_argument(arg, local));
                }
            }
            !args.iter().any(|arg| mutable_argument(arg, local))
        }
        StatementKind::Assign { place, rvalue } => {
            place.local_id() != Some(local)
                && match rvalue {
                    Rvalue::Use(operand) => !mutable_read(operand, local),
                    Rvalue::Closure { captured_operands, .. } => {
                        !captured_operands.iter().any(|capture| mutable_read(capture, local))
                    }
                    Rvalue::Match { arms, .. } => arms.iter().all(|arm| {
                        scan_calls(&arm.guard_stmts, local, input_count, omitted)
                            && scan_calls(&arm.body_stmts, local, input_count, omitted)
                    }),
                    Rvalue::Aggregate(_, arguments) => !arguments.iter().any(|arg| mutable_argument(arg, local)),
                    _ => true,
                }
        }
        StatementKind::If {
            then_block, else_block, ..
        } => {
            scan_calls(&then_block.stmts, local, input_count, omitted)
                && else_block
                    .as_ref()
                    .is_none_or(|block| scan_calls(&block.stmts, local, input_count, omitted))
        }
        StatementKind::Loop { body } | StatementKind::UnsafeRegion { body, .. } => {
            scan_calls(&body.stmts, local, input_count, omitted)
        }
        StatementKind::TryPropagate { destination, .. } | StatementKind::IterNext { destination, .. } => {
            destination.local_id() != Some(local)
        }
        StatementKind::Await { .. } | StatementKind::Race { .. } | StatementKind::Yield { .. } => false,
        _ => true,
    })
}

/// Recognize a checked standard Callable invocation of this exact place, including a retained local target.
fn selected_call<'a>(
    callee: &'a Callee,
    arguments: &'a [ArgumentElement],
    local: LocalId,
) -> Option<(&'a ArgumentBinding, usize)> {
    match callee {
        Callee::Method(target) if is_std_primitives_method(target, "traits", "callable", callables::METHOD_NAME) => {
            let Some(Operand::Place(read)) = arguments.first().and_then(ArgumentElement::as_one) else {
                return None;
            };
            (read.place.projection.is_empty() && read.place.local_id() == Some(local)).then_some((&target.binding, 1))
        }
        Callee::Function(CallableTarget::Local(target)) => (target.operand.place.projection.is_empty()
            && target.operand.place.local_id() == Some(local))
        .then_some((&target.binding, 0)),
        _ => None,
    }
}

/// Refuse to treat a mutable argument as an immutable record of the frame's initial callable.
fn mutable_argument(argument: &ArgumentElement, local: LocalId) -> bool {
    match argument {
        ArgumentElement::One(operand) | ArgumentElement::Named { operand, .. } => mutable_read(operand, local),
        ArgumentElement::Spread(_) => false,
    }
}

/// Only an exclusive use can change a function item stored in this source parameter.
fn mutable_read(operand: &Operand, local: LocalId) -> bool {
    matches!(operand, Operand::Place(read) if read.fact == OwnershipFact::MutBorrow && read.place.local_id() == Some(local))
}

/// A checked argument binding carries its omissions; a wider supplied declaration adds its trailing optional slots.
fn omitted_slots(binding: &ArgumentBinding, input_count: usize) -> Option<Vec<usize>> {
    let (arguments, defaulted) = match binding {
        ArgumentBinding::Resolved {
            arguments,
            defaulted_slots,
        }
        | ArgumentBinding::ResolvedDeclarationOrder {
            arguments,
            defaulted_slots,
        } => (arguments, defaulted_slots),
        ArgumentBinding::UnresolvedPositional => return None,
    };
    let required_count = arguments.len() + defaulted.len();
    if input_count < required_count {
        return None;
    }
    let mut omitted = defaulted.clone();
    omitted.extend(required_count..input_count);
    Some(omitted)
}

/// Reuse the supplier's own checked default computations, with source coordinates excluded from the identity.
fn supplier_witness(
    module: &BodyIrModule,
    source: &ItemDefaultSource,
    omitted: &[usize],
) -> Result<(String, String), String> {
    let (supplier, defaults): (String, Vec<&CallableParamDefault>) = if let Some(item) = &source.provider_item {
        let declaration = module
            .loaf_callables
            .iter()
            .find(|callable| callable.canonical == source.declaration && &callable.item == item)
            .ok_or("missing checked provider callable default source")?;
        let stable = declaration
            .declaration_frame()
            .and_then(signed_template)
            .or_else(|| StableDeclarationId::from_canonical(&declaration.canonical, None, None))
            .ok_or("provider callable default source has no stable declaration")?;
        let slots = omitted
            .iter()
            .map(|&slot| {
                declaration
                    .declaration_frame()
                    .and_then(|frame| frame.params.get(slot).map(|param| &param.default))
                    .or_else(|| declaration.parameter_defaults.get(slot))
                    .ok_or("invalid provider callable default slot")
            })
            .collect::<Result<_, _>>()?;
        (stable.render_compact(), slots)
    } else {
        let body = module
            .bodies
            .iter()
            .find(|body| body.canonical.as_ref() == Some(&source.declaration))
            .ok_or("missing checked callable default declaration")?;
        let stable = signed_template(body).ok_or("callable default source has no stable declaration")?;
        let defaults = omitted
            .iter()
            .map(|&slot| {
                body.params
                    .get(slot)
                    .map(|param| &param.default)
                    .ok_or("invalid callable default slot")
            })
            .collect::<Result<_, _>>()?;
        (stable.render_compact(), defaults)
    };
    if defaults
        .iter()
        .any(|default| matches!(default, CallableParamDefault::Required))
    {
        return Err("generic callable source cannot omit a required parameter".into());
    }
    let witness = semantic_digest(&defaults).map_err(|error| error.to_string())?;
    Ok((supplier, witness))
}

/// Serialize only stable inputs of the generic request, excluding current source positions.
pub(crate) fn encode_supplier(binding: &GenericCallableDefault) -> CallableDefaultSourceRecord {
    CallableDefaultSourceRecord {
        slot: plan_index(binding.slot),
        supplier: binding.supplier.clone(),
        supplier_type_arguments: binding
            .source
            .arguments
            .iter()
            .map(|ty| checked_type(ty, "", ""))
            .collect(),
        omitted: binding.omitted.iter().copied().map(plan_index).collect(),
        witness: binding.witness.clone(),
        provider_item: binding.source.provider_item.clone(),
    }
}

/// Authenticate a recorded default supplier against this request's checked declaration, format and computations.
pub(crate) fn restore_supplier(
    module: &BodyIrModule,
    program: Option<&ProgramContext>,
    record: CallableDefaultSourceRecord,
) -> Option<GenericCallableDefault> {
    let declaration = match &record.provider_item {
        Some(item) => {
            let callable = module.loaf_callables.iter().find(|callable| &callable.item == item)?;
            callable.canonical.clone()
        }
        None => module.bodies[template_position(module, program, &record.supplier)?]
            .canonical
            .clone()?,
    };
    let source = ItemDefaultSource {
        declaration,
        arguments: record
            .supplier_type_arguments
            .iter()
            .map(native_checked_type)
            .collect::<Result<_, _>>()
            .ok()?,
        provider_item: record.provider_item,
    };
    let omitted: Vec<usize> = record
        .omitted
        .into_iter()
        .map(usize::try_from)
        .collect::<Result<_, _>>()
        .ok()?;
    if omitted.is_empty() || omitted.windows(2).any(|pair| pair[0] >= pair[1]) {
        return None;
    }
    let (supplier, witness) = supplier_witness(module, &source, &omitted).ok()?;
    (supplier == record.supplier && witness == record.witness).then_some(GenericCallableDefault {
        slot: usize::try_from(record.slot).ok()?,
        supplier,
        source,
        omitted,
        witness,
    })
}

/// Uniquely name a specialized frame without making offset changes rename its native symbol.
pub(crate) fn name_default_instance(body: &mut Body, sources: &[GenericCallableDefault]) -> Result<(), String> {
    if !sources.is_empty() {
        let names = sources
            .iter()
            .map(|source| {
                (
                    source.slot,
                    &source.supplier,
                    &source.source.arguments,
                    &source.source.provider_item,
                    &source.witness,
                )
            })
            .collect::<Vec<_>>();
        let hash = semantic_digest(&names).map_err(|error| error.to_string())?;
        body.name.push_str("__callable_defaults_");
        body.name.push_str(
            hash.strip_prefix("sha256:")
                .ok_or("invalid native default instance digest")?,
        );
    }
    Ok(())
}

/// Bind omitted calls in the closed frame to the original declaration, using the checked argument evaluation.
pub(crate) fn specialize_default_calls(
    module: &BodyIrModule,
    body: &mut Body,
    sources: &[GenericCallableDefault],
) -> Result<(), String> {
    for selected in sources {
        let local = body
            .params
            .get(selected.slot)
            .ok_or("invalid generic callable default parameter")?
            .local;
        let (target, input_count) = default_target(module, &selected.source)?;
        let mut observed = BTreeSet::new();
        if !scan_calls(&body.block.stmts, local, input_count, &mut observed)
            || observed.iter().copied().ne(selected.omitted.iter().copied())
        {
            return Err("closed frame differs from the checked callable default request".into());
        }
        replace_omitted_calls(&mut body.block.stmts, local, &target, input_count);
    }
    Ok(())
}

/// Select the canonical declaration and physical slot count already checked when the function item was read.
fn default_target(module: &BodyIrModule, source: &ItemDefaultSource) -> Result<(NamedCallableTarget, usize), String> {
    let (name, direct_call_id, input_count) = if let Some(item) = &source.provider_item {
        let callable = module
            .loaf_callables
            .iter()
            .find(|callable| callable.canonical == source.declaration && &callable.item == item)
            .ok_or("missing checked provider callable default target")?;
        (
            source.declaration.declaration_name.to_string(),
            None,
            callable
                .declaration_frame()
                .map_or(callable.parameter_defaults.len(), |body| body.params.len()),
        )
    } else {
        let body = module
            .bodies
            .iter()
            .find(|body| body.canonical.as_ref() == Some(&source.declaration))
            .ok_or("missing checked callable default target")?;
        (body.name.clone(), Some(body.direct_call_id.clone()), body.params.len())
    };
    Ok((
        NamedCallableTarget {
            name,
            direct_call_id,
            builtin: None,
            type_args: source.arguments.clone(),
            binding: ArgumentBinding::UnresolvedPositional,
            canonical: Some(source.declaration.clone()),
            receiver_type: None,
            trait_arguments: None,
        },
        input_count,
    ))
}

/// Replace only checked invocations whose declaration defaults are needed. The receiver is a statically known item
/// and the written argument expressions have already been evaluated in their original order.
fn replace_omitted_calls(
    statements: &mut [Statement],
    local: LocalId,
    target: &NamedCallableTarget,
    input_count: usize,
) {
    for statement in statements {
        match &mut statement.kind {
            StatementKind::Call { callee, args, .. } => {
                let Some((binding, offset)) = selected_call(callee, args, local) else {
                    continue;
                };
                let Some(defaulted_slots) = omitted_slots(binding, input_count) else {
                    continue;
                };
                let Some(arguments) = binding.slot_arguments() else {
                    continue;
                };
                if defaulted_slots.is_empty() {
                    continue;
                }
                let mut target = target.clone();
                target.binding = ArgumentBinding::Resolved {
                    arguments: arguments.to_vec(),
                    defaulted_slots,
                };
                args.drain(..offset);
                *callee = Callee::Function(CallableTarget::Named(target));
            }
            StatementKind::If {
                then_block, else_block, ..
            } => {
                replace_omitted_calls(&mut then_block.stmts, local, target, input_count);
                if let Some(block) = else_block {
                    replace_omitted_calls(&mut block.stmts, local, target, input_count);
                }
            }
            StatementKind::Loop { body } | StatementKind::UnsafeRegion { body, .. } => {
                replace_omitted_calls(&mut body.stmts, local, target, input_count);
            }
            StatementKind::Assign {
                rvalue: Rvalue::Match { arms, .. },
                ..
            } => {
                for arm in arms {
                    replace_omitted_calls(&mut arm.guard_stmts, local, target, input_count);
                    replace_omitted_calls(&mut arm.body_stmts, local, target, input_count);
                }
            }
            _ => {}
        }
    }
}

//! Defaulted parameter slots: the representations a call slot may own or borrow.

use incan_mir_plan_native::{Constant, Local, Operand, OperandKind, PlanType, RvalueKind, SourceSpan, assign};
use incan_semantics_core::IncanInputAccess;
use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, Body, BodyIrModule, CallableParamDefault, LoafCallable, NominalDeclaration,
    Operand as SourceOperand,
};

use crate::call_arguments::call_argument_operand;
use crate::collections::is_collection;
use crate::explicit_arguments::{argument_access, parameter_accesses, reference_contract};
use crate::frame::{
    Builder, drop_owned, forget_moved_arguments, lend_invocation_storage, literal, read_place, temporary,
};
use crate::helper_sites::HelperSite;
use crate::layout_types::{native_source_type, stored_field_type};
use crate::list_iteration::list_root_place;
use crate::lists::is_list;
use crate::mutable_parameters::exclusive_referent;
use crate::plan_indices::plan_index;
use crate::statements::lower_statement;

/// Evaluate each omitted field in its declaring frame, transporting the result into the owner's exact storage.
pub fn model_default_arguments(
    module: &BodyIrModule,
    builder: &mut Builder,
    index: usize,
    binding: &ArgumentBinding,
    elements: &[ArgumentElement],
    span: &SourceSpan,
) -> Result<Vec<Operand>, String> {
    let program = builder.program.clone();
    let declaration = &program.nominals[index];
    let mut types = Vec::with_capacity(declaration.field_types.len());
    for (slot, _) in declaration.field_types.iter().enumerate() {
        types.push(stored_field_type(
            builder.constructors(),
            builder.nominals(),
            builder.enums(),
            &builder.unions,
            declaration,
            slot,
            &builder.intrinsics,
        )?);
    }
    let mut operands = written_operands(builder, binding, elements, &types, span, true, &[])?;
    for slot in omitted_slots(binding, types.len())? {
        let body = field_default_frame(program.nominals.as_slice(), declaration, slot)?
            .ok_or_else(|| format!("unsupported Body IR unavailable field default on {}", declaration.name))?;
        operands[slot] = evaluate_default(module, builder, body, slot, &types[slot], span, true)?;
    }
    Ok(operands)
}

/// Find the original declaration that owns a defaulted storage slot. Only the checked parent edge and matching
/// canonical field identity admit a parent frame. The parent slot stays at the same index throughout the chain.
pub(crate) fn field_default_frame<'a>(
    declarations: &'a [NominalDeclaration],
    mut owner: &'a NominalDeclaration,
    slot: usize,
) -> Result<Option<&'a Body>, String> {
    let field = owner
        .field_identities
        .get(slot)
        .ok_or("invalid Body IR field default slot")?;
    while let Some(inheritance) = &owner.class_inheritance {
        let parent = declarations
            .iter()
            .find(|parent| {
                parent.canonical == inheritance.parent
                    && (parent.type_parameter_count == 0 || parent.native_type_arguments == owner.native_type_arguments)
            })
            .ok_or("invalid Body IR parent field default owner")?;
        if parent.field_identities.get(slot) != Some(field) {
            break;
        }
        owner = parent;
    }
    let Some(body) = owner.field_default_body.as_deref() else {
        return Ok(None);
    };
    if body.canonical.as_ref() != Some(&owner.canonical) || body.params.len() != owner.fields.len() {
        return Err("invalid Body IR model default frame".into());
    }
    Ok((!matches!(body.params[slot].default, CallableParamDefault::Required)).then_some(body))
}

/// The declaration frame that owns a call's defaults, the slots its receiver takes, and the passing policy.
pub struct DefaultCall<'a> {
    pub body: &'a Body,
    pub parameter_offset: usize,
    pub owned: bool,
}

/// Fill canonical slots, using a fresh declaration-local frame for each deferred default.
///
/// `types` lists the ordinary slots the binding numbers. A method passes a `parameter_offset` of one: its receiver is
/// bound separately, yet stays the first parameter of the declaration whose defaults are evaluated. With `owned`, a
/// collection slot receives an owned value, as a model construction stores it, instead of a call's borrow.
pub fn default_arguments(
    module: &BodyIrModule,
    builder: &mut Builder,
    binding: &ArgumentBinding,
    elements: &[ArgumentElement],
    types: &[PlanType],
    call: &DefaultCall<'_>,
    span: &SourceSpan,
) -> Result<Vec<Operand>, String> {
    if call.body.params.len() != types.len() + call.parameter_offset {
        return Err("invalid Body IR default parameter frame length".into());
    }
    let accesses = parameter_accesses(&call.body.params, call.parameter_offset)?;
    let mut operands = written_operands(builder, binding, elements, types, span, call.owned, &accesses)?;
    for index in omitted_slots(binding, types.len())? {
        let parameter = index + call.parameter_offset;
        operands[index] = evaluate_default(module, builder, call.body, parameter, &types[index], span, call.owned)?;
    }
    Ok(operands)
}

/// Fill a compiled Loaf call's slots from its declaration-owned defaults, evaluating statements in their own frame.
///
/// Defaults follow the record's parameters, so a method's receiver comes first and a `parameter_offset` of one skips
/// it, as for a source method. A retained declaration frame supplies the same passing policy as a source call;
/// synthetic native records use their owned ABI contract.
#[allow(clippy::too_many_arguments)]
pub fn library_default_arguments(
    module: &BodyIrModule,
    builder: &mut Builder,
    declaration: &LoafCallable,
    binding: &ArgumentBinding,
    elements: &[ArgumentElement],
    types: &[PlanType],
    span: &SourceSpan,
    parameter_offset: usize,
) -> Result<Vec<Operand>, String> {
    if let Some(frame) = declaration.declaration_frame() {
        if frame.canonical.as_ref() != Some(&declaration.canonical) {
            return Err("invalid Body IR Loaf default frame identity".into());
        }
        let call = DefaultCall {
            body: frame,
            parameter_offset,
            owned: false,
        };
        return default_arguments(module, builder, binding, elements, types, &call, span);
    }
    let defaults = &declaration.parameter_defaults;
    if defaults.len() != types.len() + parameter_offset {
        return Err("unsupported Body IR stdlib call omitting an argument its record has no default for".into());
    }
    let mut operands = written_operands(builder, binding, elements, types, span, true, &[])?;
    for index in omitted_slots(binding, types.len())? {
        operands[index] = builder.at_helper_site(HelperSite::Default(index + parameter_offset), |builder| {
            library_default(builder, &defaults[index + parameter_offset], &types[index], span)
        })?;
    }
    Ok(operands)
}

/// Place already evaluated arguments by their retained slots, enforcing retained declaration order and leaving omitted
/// slots as unit placeholders.
fn written_operands(
    builder: &mut Builder,
    binding: &ArgumentBinding,
    elements: &[ArgumentElement],
    types: &[PlanType],
    span: &SourceSpan,
    owned: bool,
    accesses: &[IncanInputAccess],
) -> Result<Vec<Operand>, String> {
    let (bindings, defaults) = match binding {
        ArgumentBinding::Resolved {
            arguments,
            defaulted_slots,
        } => (arguments, defaulted_slots),
        ArgumentBinding::ResolvedDeclarationOrder {
            arguments,
            defaulted_slots,
        } => {
            for index in 1..arguments.len() {
                if arguments[index].slot <= arguments[index - 1].slot {
                    return Err("unsupported Body IR binding outside declaration order".into());
                }
            }
            (arguments, defaulted_slots)
        }
        _ => return Err("unsupported Body IR unresolved ArgumentBinding".into()),
    };
    if bindings.len() != elements.len() || bindings.len() + defaults.len() != types.len() {
        return Err("unsupported Body IR incomplete ArgumentBinding".into());
    }
    let mut operands: Vec<Operand> = (0..types.len()).map(|_| literal(Constant::Unit, span)).collect();
    let mut occupied: Vec<usize> = Vec::new();
    for (bound, element) in bindings.iter().zip(elements) {
        let slot = bound.slot;
        if slot >= types.len() || occupied.contains(&slot) {
            return Err("invalid Body IR argument slot map".into());
        }
        occupied.push(slot);
        let Some(value) = element.as_one() else {
            return Err("unsupported Body IR spread ArgumentElement".into());
        };
        let access = argument_access(accesses, types.len(), slot)?;
        operands[slot] = builder.at_helper_site(HelperSite::Input(slot), |builder| {
            call_argument_operand(builder, value, &types[slot], span, owned, access)
        })?;
    }
    Ok(operands)
}

/// Retain defaults from either checked evaluation policy, each slot in range and none also written.
fn omitted_slots(binding: &ArgumentBinding, count: usize) -> Result<Vec<usize>, String> {
    let (bindings, defaults) = match binding {
        ArgumentBinding::Resolved {
            arguments,
            defaulted_slots,
        }
        | ArgumentBinding::ResolvedDeclarationOrder {
            arguments,
            defaulted_slots,
        } => (arguments, defaulted_slots),
        _ => return Err("unsupported Body IR unresolved ArgumentBinding".into()),
    };
    let mut occupied: Vec<usize> = bindings.iter().map(|bound| bound.slot).collect();
    let mut omitted = Vec::with_capacity(defaults.len());
    for slot in defaults {
        if *slot >= count || occupied.contains(slot) {
            return Err("invalid Body IR default slot map".into());
        }
        occupied.push(*slot);
        omitted.push(*slot);
    }
    Ok(omitted)
}

/// Pass a stdlib default, which a crate-call record holds only as a closed constant with no statements to run.
pub(crate) fn library_default(
    builder: &mut Builder,
    default: &CallableParamDefault,
    ty: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    match default {
        CallableParamDefault::Source(computation) => {
            if !computation.stmts.is_empty() {
                return Err("unsupported Body IR stdlib default with statements".into());
            }
            call_argument_operand(builder, &computation.result, ty, span, true, IncanInputAccess::Inferred)
        }
        CallableParamDefault::Unsupported { description, .. } => {
            Err(format!("unsupported Body IR default: {description}"))
        }
        _ => Err("unsupported Body IR unavailable defaulted parameter".into()),
    }
}

/// The slot of a default that does not return: its type is Never, so its call ended the block (#3848).
///
/// As after any statement of type Never, what follows is unreachable: the construction or call that omitted the
/// argument is never completed. What lowering still emits for it goes to a new block that no edge reaches, and the
/// slot is a place of the slot's own type that no reachable code reads.
fn unreachable_slot(builder: &mut Builder, ty: &PlanType, span: &SourceSpan) -> Operand {
    let unreachable = builder.new_block(span);
    builder.select(unreachable);
    read_place(temporary(builder, ty.clone(), span), true, span)
}

/// Isolate default-local identities from caller locals and drop temporary owners after extracting the result.
///
/// With `owned`, the result moves into the slot that stores it. A callable adapter may own the value an inferred
/// shared parameter will borrow. A reference parameter lends fresh default storage through its invocation.
pub fn evaluate_default(
    module: &BodyIrModule,
    builder: &mut Builder,
    body: &Body,
    index: usize,
    ty: &PlanType,
    span: &SourceSpan,
    owned: bool,
) -> Result<Operand, String> {
    builder.at_helper_site(HelperSite::Default(index), |builder| {
        emit_default(module, builder, body, index, ty, span, owned)
    })
}

/// Evaluate the selected default with the checked parameter slot in scope for any generated helpers.
fn emit_default(
    module: &BodyIrModule,
    builder: &mut Builder,
    body: &Body,
    index: usize,
    ty: &PlanType,
    span: &SourceSpan,
    owned: bool,
) -> Result<Operand, String> {
    let access = body.params[index].input_access;
    if matches!(access, IncanInputAccess::Shared | IncanInputAccess::Exclusive) {
        return Err("unsupported Body IR borrowed default requires retained invocation owner".into());
    }
    let recorded = builder.program.recorded.clone();
    let computation = match &body.params[index].default {
        CallableParamDefault::Source(computation) => recorded.source_default(body, index, computation)?,
        CallableParamDefault::Unsupported { description, .. } => {
            return Err(format!("unsupported Body IR default: {description}"));
        }
        _ => return Err("unsupported Body IR unavailable defaulted parameter".into()),
    };
    let incoming = builder.owned.clone();
    let saved = builder.local_offset;
    // Body IR owns these local types; reserve a distinct copy of that frame in the caller.
    let offset = plan_index(builder.locals.len());
    builder.locals.push(Local {
        ty: PlanType::Unit,
        span: span.clone(),
    });
    for local in &body.locals {
        let ty = native_source_type(
            builder.constructors(),
            builder.nominals(),
            builder.enums(),
            &builder.unions,
            &local.ty,
            &builder.intrinsics,
            "",
        )?;
        builder.locals.push(Local { ty, span: span.clone() });
    }
    builder.local_offset = offset;
    // The computation runs for this construction or call, so its statements report that site.
    let anchor = builder.anchor.replace(span.clone());
    for (index, statement) in computation.stmts.iter().enumerate() {
        lower_statement(module, builder, statement, index)?;
        if builder.closed[builder.current] {
            builder.anchor = anchor;
            builder.local_offset = saved;
            builder.owned = incoming;
            return Ok(unreachable_slot(builder, ty, span));
        }
    }
    builder.anchor = anchor;
    let loan = if access == IncanInputAccess::InferredShared {
        Some((reference_contract(ty)?.0, false))
    } else if !owned {
        exclusive_referent(ty).map(|referent| (referent, true))
    } else {
        None
    };
    if let Some((referent, mutable)) = loan {
        let value = call_argument_operand(
            builder,
            &computation.result,
            &referent,
            span,
            false,
            IncanInputAccess::Inferred,
        )?;
        builder.local_offset = saved;
        forget_moved_arguments(builder, std::slice::from_ref(&value));
        let owner = temporary(builder, referent, span);
        builder.emit(assign(owner.clone(), RvalueKind::Use(value), span));
        let reference = temporary(builder, ty.clone(), span);
        let borrow = if mutable {
            RvalueKind::MutBorrow(owner.clone())
        } else {
            RvalueKind::Borrow(owner.clone())
        };
        builder.emit(assign(reference.clone(), borrow, span));
        let argument = read_place(reference, mutable, span);
        lend_invocation_storage(builder, &owner, &argument);
        let retained = builder.owned.clone();
        for temporary in retained.into_iter().rev() {
            if temporary != owner.local && !incoming.contains(&temporary) {
                drop_owned(builder, temporary, span);
            }
        }
        return Ok(argument);
    }
    let before = builder.owned.clone();
    let result = call_argument_operand(builder, &computation.result, ty, span, owned, access)?;
    let mut result_owner = match &result.kind {
        OperandKind::Move(place) => place.local,
        _ => -1,
    };
    if !owned && (is_list(ty) || is_collection(ty)) {
        result_owner = borrowed_default_owner(builder, &computation.result, &before, span)?;
    }
    builder.local_offset = saved;
    let retained = builder.owned.clone();
    for owner in retained.iter().rev() {
        if !incoming.contains(owner) && *owner != result_owner {
            drop_owned(builder, *owner, span);
        }
    }
    Ok(result)
}

/// Find the collection a borrowed default argument refers to.
///
/// The call borrows it, so it stays owned by the caller frame and drops when that scope ends, after the call. A literal
/// default, such as a bytes literal, or a global read is the owner its borrow created after the owners in `before`.
/// Prefer that owner so a global is read exactly once and its borrowed snapshot is retained.
fn borrowed_default_owner(
    builder: &mut Builder,
    value: &SourceOperand,
    before: &[i64],
    span: &SourceSpan,
) -> Result<i64, String> {
    let created: Vec<i64> = builder
        .owned
        .iter()
        .copied()
        .filter(|owner| !before.contains(owner))
        .collect();
    if created.len() == 1 {
        return Ok(created[0]);
    }
    if created.is_empty()
        && let SourceOperand::Place(read) = value
    {
        return Ok(list_root_place(builder, &read.place, span)?.local);
    }
    Err("unsupported Body IR constant collection default".into())
}

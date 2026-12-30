//! Defaulted parameter slots: the representations a call slot may own or borrow.

use incan_mir_plan_native::{Constant, Local, Operand, OperandKind, PlanType, RvalueKind, SourceSpan, assign};
use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, Body, BodyIrModule, CallableParam, CallableParamDefault, DefaultComputation,
    LoafCallable, NominalDeclaration, Operand as SourceOperand,
};
use incan_semantics_core::{IncanInputAccess, IncanType};

use crate::call_arguments::call_argument_operand;
use crate::collections::is_collection;
use crate::declared_content::{DefaultRead, HeldDefaults, Taken};
use crate::default_storage::default_local_count;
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

/// Render the authored expressions of this declaration's default slots from the source already held by the compiler.
/// The same slot facts drive omitted Incan calls; Rust documentation uses their source ranges without evaluating them.
pub fn default_parameter_docs(body: &Body, source: &str) -> Vec<String> {
    body.params
        .iter()
        .filter_map(|parameter| {
            let span = match &parameter.default {
                CallableParamDefault::Source(computation) => computation.span,
                CallableParamDefault::Unsupported { span, .. } => *span,
                _ => return None,
            };
            let expression = source.get(span.start..span.end)?;
            let name = &parameter.name;
            let mut doc = format!("Incan default for `{name}`:\n\n");
            for line in expression.lines() {
                doc.push_str("    ");
                doc.push_str(line);
                doc.push('\n');
            }
            Some(doc)
        })
        .collect()
}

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
    let mut operands = written_operands(builder, binding, elements, &types, span, true, &[], None)?;
    for slot in omitted_slots(binding, types.len())? {
        let body = program
            .take_field_supplier(index, slot)?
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

/// The checked owner and binding of a partial's retained template, independent of the target method's identity.
pub(crate) struct PartialDefault<'a> {
    /// The declaring nominal, including its checked owner specialization.
    pub(crate) owner: &'a NominalDeclaration,
    /// The partial's source binding within that owner.
    pub(crate) binding: &'a str,
    /// The retained preset template from which `DefaultCall::body` was specialized.
    pub(crate) template: &'a Body,
}

/// The selected frame's ownership and optional declaring partial binding, which cannot be inferred from its target.
pub struct DefaultCall<'a> {
    pub body: &'a Body,
    pub parameter_offset: usize,
    pub owned: bool,
    /// Explicit source authority for a method partial; absent for ordinary/default-frame calls.
    pub(crate) partial: Option<PartialDefault<'a>>,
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
    let mut operands = written_operands(
        builder,
        binding,
        elements,
        types,
        span,
        call.owned,
        &accesses,
        Some(call.parameter_offset),
    )?;
    for index in omitted_slots(binding, types.len())? {
        let parameter = index + call.parameter_offset;
        let access = call.body.params[parameter].input_access;
        operands[index] = evaluate_default_from(
            module,
            builder,
            call.body,
            parameter,
            (&types[index], access),
            span,
            call.owned,
            call.partial.as_ref(),
        )?;
    }
    Ok(operands)
}

/// Use the declared open method's existing default computations, with local types closed in the caller's binder scope.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_method_arguments(
    module: &BodyIrModule,
    builder: &mut Builder,
    binding: &ArgumentBinding,
    elements: &[ArgumentElement],
    types: &[PlanType],
    parameters: &[CallableParam],
    declaration: Option<&HeldDefaults>,
    span: &SourceSpan,
    native: impl Fn(&Builder, &IncanType) -> Result<PlanType, String>,
) -> Result<Vec<Operand>, String> {
    let accesses = parameters
        .iter()
        .map(|parameter| parameter.input_access)
        .collect::<Vec<_>>();
    let mut operands = written_operands(builder, binding, elements, types, span, false, &accesses, Some(1))?;
    for index in omitted_slots(binding, types.len())? {
        let parameter = &parameters[index];
        let source = declaration.ok_or("open method declares no default for an omitted argument")?;
        let declaration = source.frame();
        let computation = builder.program.take_held_source(source, index + 1)?;
        operands[index] = evaluate_computation(
            module,
            builder,
            &computation,
            declaration.locals.iter().map(|local| &local.ty),
            &native,
            parameter.input_access,
            &types[index],
            span,
            false,
        )?;
    }
    Ok(operands)
}

/// Read the declaration-owned computation or preserve the precise refusal attached during checking.
pub(crate) fn checked_computation(default: &CallableParamDefault) -> Result<&DefaultComputation, String> {
    match default {
        CallableParamDefault::Source(computation) => Ok(computation),
        CallableParamDefault::Unsupported { description, .. } => {
            Err(format!("unsupported Body IR default: {description}"))
        }
        _ => Err("unsupported Body IR unavailable defaulted parameter".into()),
    }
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
            partial: None,
        };
        return default_arguments(module, builder, binding, elements, types, &call, span);
    }
    let defaults = &declaration.parameter_defaults;
    if defaults.len() != types.len() + parameter_offset {
        return Err("unsupported Body IR stdlib call omitting an argument its record has no default for".into());
    }
    let mut operands = written_operands(
        builder,
        binding,
        elements,
        types,
        span,
        true,
        &[],
        Some(parameter_offset),
    )?;
    for index in omitted_slots(binding, types.len())? {
        operands[index] = builder.at_helper_site(HelperSite::Default(index + parameter_offset), |builder| {
            library_default(
                module,
                builder,
                declaration,
                index + parameter_offset,
                &types[index],
                span,
            )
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
    call_offset: Option<usize>,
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
        let site = call_offset.map_or(HelperSite::Input(slot), |offset| HelperSite::CallInput(slot + offset));
        operands[slot] = builder.at_helper_site(site, |builder| {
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
    module: &BodyIrModule,
    builder: &mut Builder,
    callable: &LoafCallable,
    slot: usize,
    ty: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let default = builder.program.take_constant_default(module, callable, slot)?;
    match *default {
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
    let parameter = body.params.get(index).ok_or("invalid Body IR default parameter slot")?;
    evaluate_default_input(module, builder, body, index, (ty, parameter.input_access), span, owned)
}

/// Open the issued default computation using its already selected parameter ABI and access.
pub(crate) fn evaluate_default_input(
    module: &BodyIrModule,
    builder: &mut Builder,
    body: &Body,
    index: usize,
    (ty, access): (&PlanType, IncanInputAccess),
    span: &SourceSpan,
    owned: bool,
) -> Result<Operand, String> {
    evaluate_default_from(module, builder, body, index, (ty, access), span, owned, None)
}

/// Evaluate the selected source or partial default with its explicit declaring binding before placing its value.
#[allow(clippy::too_many_arguments)]
fn evaluate_default_from(
    module: &BodyIrModule,
    builder: &mut Builder,
    body: &Body,
    index: usize,
    (ty, access): (&PlanType, IncanInputAccess),
    span: &SourceSpan,
    owned: bool,
    partial: Option<&PartialDefault<'_>>,
) -> Result<Operand, String> {
    builder.at_helper_site(HelperSite::Default(index), |builder| {
        // Shared handles let the builder mutate while an inline default stays borrowed.
        let program = builder.program.clone();
        let computation = match partial {
            Some(partial) => {
                program.take_partial_default(module, partial.owner, partial.binding, partial.template, body, index)?
            }
            None => program.take_supplied_default(module, body, index)?,
        };
        evaluate_computation(
            module,
            builder,
            &computation,
            body.locals.iter().map(|local| &local.ty),
            |builder, ty| {
                native_source_type(
                    builder.constructors(),
                    builder.nominals(),
                    builder.enums(),
                    &builder.unions,
                    ty,
                    &builder.intrinsics,
                    "",
                )
            },
            access,
            ty,
            span,
            owned,
        )
    })
}

/// Evaluate one checked default using fresh caller-local storage and the declaration's slot passing policy.
#[allow(clippy::too_many_arguments)]
fn evaluate_computation<'a>(
    module: &BodyIrModule,
    builder: &mut Builder,
    computation: &Taken<DefaultRead<'_>>,
    local_types: impl IntoIterator<Item = &'a IncanType>,
    native: impl Fn(&Builder, &IncanType) -> Result<PlanType, String>,
    access: IncanInputAccess,
    ty: &PlanType,
    span: &SourceSpan,
    owned: bool,
) -> Result<Operand, String> {
    let access = match access {
        IncanInputAccess::InferredShared if owned && reference_contract(ty).is_err() => IncanInputAccess::Inferred,
        access => access,
    };
    if matches!(access, IncanInputAccess::Shared | IncanInputAccess::Exclusive) {
        return Err("unsupported Body IR borrowed default requires retained invocation owner".into());
    }
    let incoming = builder.owned.clone();
    // A default owns only its referenced prefix, never the ordinary supplier body's later locals.
    let offset = plan_index(builder.locals.len());
    builder.locals.push(Local {
        ty: PlanType::Unit,
        span: span.clone(),
    });
    let required = default_local_count(computation);
    let mut checked = Vec::with_capacity(required);
    for local in local_types.into_iter().take(required) {
        let ty = native(builder, local)?;
        builder.locals.push(Local { ty, span: span.clone() });
        checked.push(local.clone());
    }
    let supplied = checked.len();
    if supplied != required {
        return Err(format!(
            "default argument in {} at {}:{}:{} requires {required} checked local slots, but its supplier provides {supplied}; report this compiler error with the default's declaration",
            builder.name, span.file, span.line, span.column,
        ));
    }
    let caller = CallerFrame::enter(builder, offset, checked.into());
    crate::closure_inputs::lay_out_cursors(builder, &computation.stmts, Some(&computation.result))?;
    // The computation runs for this construction or call, so its statements report that site.
    let anchor = builder.anchor.replace(span.clone());
    for (index, group) in crate::assertion_messages::statement_groups(&computation.stmts) {
        lower_statement(module, builder, group, index)?;
        if builder.closed[builder.current] {
            builder.anchor = anchor;
            caller.restore(builder);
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
        caller.restore(builder);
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
    caller.restore(builder);
    let retained = builder.owned.clone();
    for owner in retained.iter().rev() {
        if incoming.contains(owner) || *owner == result_owner {
            continue;
        }
        // A lent result, such as a lending closure over the default's closure object, still reads the storage the
        // computation built: that storage is released after the invocation, not before it.
        if owned {
            drop_owned(builder, *owner, span);
        } else {
            crate::frame::retain_invocation_loan(builder, *owner, &result);
        }
    }
    Ok(result)
}

/// The caller's local frame while a default's computation lowers in its place.
///
/// The computation numbers its own locals from zero, so its local offset and its checked local types move together:
/// every reader of a checked local type, a closure lifted from the computation included, then reads the default's own
/// slot.
struct CallerFrame {
    offset: i64,
    checked_local_types: std::sync::Arc<[IncanType]>,
}

impl CallerFrame {
    /// Install the default's local offset and checked local types, keeping the caller's to restore.
    fn enter(builder: &mut Builder, offset: i64, checked_local_types: std::sync::Arc<[IncanType]>) -> Self {
        Self {
            offset: std::mem::replace(&mut builder.local_offset, offset),
            checked_local_types: std::mem::replace(&mut builder.checked_local_types, checked_local_types),
        }
    }

    /// Put the caller's local offset and checked local types back once the computation's own reads are lowered.
    fn restore(self, builder: &mut Builder) {
        builder.local_offset = self.offset;
        builder.checked_local_types = self.checked_local_types;
    }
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

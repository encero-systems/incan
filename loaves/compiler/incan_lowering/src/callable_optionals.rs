//! Native presence storage for the omittable arguments of an erased callable.

use incan_mir_plan_native::{
    Callee, CalleeKind, Carrier, EnumDeclaration, Function, Operand, Parameter, Place, PlanType, RvalueKind,
    SourceSpan, TerminatorKind, assign, carrier_position, is_carrier_index, place,
};
use incan_semantics_core::body_ir::BodyIrModule;
use incan_semantics_core::{IncanType, OPTIONAL_CALLABLE_INPUT, generic};
use internal_models_native::checked_types::CheckedType;
use sha2::{Digest, Sha256};

use crate::callable_calls::lower_callable_result;
use crate::callable_values::callable_storage;
use crate::closure_constructor::ClosureConstructor;
use crate::closure_lifting::{adopt_lifted, argument_parameters, lifted_frame, synthesize};
use crate::collections::is_owned_collection;
use crate::frame::{
    Builder, forget_owned, read_place, temporary, terminate_call, track_rvalue_moves, variant_payload_place,
};
use crate::function_items::{ItemDefaultSource, ItemDefaults};
use crate::options::{assign_carrier, variant_condition};
use crate::plan_indices::{plan_index, table_position};
use crate::statements::{finish_return, is_nominal_type, is_owned_callable};

/// Construct the presence carrier around one authored callable parameter type. The ordinary Option layout keeps
/// its own distinct checked identity.
pub(crate) fn optional_input(inner: IncanType) -> IncanType {
    generic(OPTIONAL_CALLABLE_INPUT.to_owned(), vec![inner])
}

/// Return the checked Option layout and payload only for a native callable presence slot.
pub(crate) fn optional_slot(builder: &Builder, ty: &PlanType) -> Option<(i64, PlanType)> {
    optional_slot_layout(&builder.intrinsics, ty).map(|(owner, payload)| (owner, payload.clone()))
}

/// Borrow the payload of a checked presence carrier from its declaration, without opening the body.
pub(crate) fn optional_slot_layout<'a>(
    intrinsics: &'a [EnumDeclaration],
    ty: &PlanType,
) -> Option<(i64, &'a PlanType)> {
    let PlanType::Enum(owner, _) = ty else {
        return None;
    };
    if !is_carrier_index(*owner) {
        return None;
    }
    let layout = intrinsics.get(table_position(carrier_position(*owner)))?;
    let Some(CheckedType::Generic(base, _)) = layout.semantic_key.as_ref() else {
        return None;
    };
    if layout.carrier != Carrier::Option || base != OPTIONAL_CALLABLE_INPUT {
        return None;
    }
    let [payload] = layout.variants.get(1)?.fields.as_slice() else {
        return None;
    };
    Some((*owner, payload))
}

/// Store one present or absent argument without touching the implementation's default computation.
pub(crate) fn pack_optional_slot(
    builder: &mut Builder,
    ty: &PlanType,
    owner: i64,
    value: Option<Operand>,
    span: &SourceSpan,
) -> Operand {
    let output = temporary(builder, ty.clone(), span);
    assign_carrier(
        builder,
        output.clone(),
        owner,
        i64::from(value.is_some()),
        value.into_iter().collect(),
        span,
    );
    read_place(output, true, span)
}

/// One concrete named item and one erased signature joined by a capture-free adapter.
#[derive(Clone)]
pub(crate) struct OptionalAdapter {
    item: String,
    source: ItemDefaultSource,
    inputs_and_result: Vec<PlanType>,
    caller_signature: Vec<PlanType>,
    name: String,
    constructor: String,
    span: SourceSpan,
    /// The implementation selected once when the adapter is queued; its header and its body both call it.
    implementation: CalleeKind,
    exclusive: bool,
}

/// A checked erased view's forwarding signature and its exact implementation before either body is lowered.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct OptionalAdapterHeader {
    name: String,
    parameters: Vec<Parameter>,
    result: PlanType,
    implementation: Callee,
}

impl OptionalAdapterHeader {
    /// Name one adapter per native owner, selected implementation, and exact erased signature.
    pub(crate) fn declare(
        owner: &str,
        implementation: CalleeKind,
        item: &str,
        caller_signature: &[PlanType],
        exclusive: bool,
        span: &SourceSpan,
    ) -> Result<(Self, ClosureConstructor), String> {
        let (result, inputs) = caller_signature.split_last().ok_or("erased callable has no result")?;
        let encoded = postcard::to_allocvec(caller_signature).map_err(|why| why.to_string())?;
        let signature = hex::encode(Sha256::digest(encoded));
        let access = if exclusive { "exclusive" } else { "shared" };
        let name = format!(
            "__incan_optional_adapter_{}_{owner}_{item}_{access}_{signature}",
            owner.len()
        );
        let constructor = ClosureConstructor::for_named_item(owner, &name, caller_signature, exclusive, span);
        Ok((
            Self {
                name,
                parameters: argument_parameters(inputs, span),
                result: result.clone(),
                implementation: Callee {
                    kind: implementation,
                    span: span.clone(),
                },
            },
            constructor,
        ))
    }

    /// Lend the exact placement and link dependency of the capture-free adapter.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
            name: &self.name,
            parameters: &self.parameters,
            yield_parameter: None,
            return_type: &self.result,
            span: &self.implementation.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            injected_call: Some(&self.implementation),
            native_effects: crate::NativeFrameEffects::default(),
            rust_items: &[],
            future_callee: None,
        }
    }
}

/// Queue one adapter for this named item and view, and construct its zero-sized environment at the flow site.
pub(crate) fn adapt_named_item(
    builder: &mut Builder,
    item: &str,
    inputs_and_result: &[PlanType],
    caller_signature: &[PlanType],
    exclusive: bool,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    if inputs_and_result == caller_signature {
        return Ok(None);
    }
    let Some(source) = builder.item_defaults.get(item) else {
        return Ok(None);
    };
    let existing = builder.optional_adapters.iter().find(|adapter| {
        adapter.item == item && adapter.caller_signature == caller_signature && adapter.exclusive == exclusive
    });
    let constructor = if let Some(adapter) = existing {
        adapter.constructor.clone()
    } else {
        let implementation = crate::function_items::function_item_callee(builder, item, span).kind;
        let (header, environment) = OptionalAdapterHeader::declare(
            &builder.name,
            implementation.clone(),
            item,
            caller_signature,
            exclusive,
            span,
        )?;
        let constructor = environment.signature().name.to_owned();
        builder.optional_adapters.push(OptionalAdapter {
            item: item.to_owned(),
            source: source.clone(),
            inputs_and_result: inputs_and_result.to_vec(),
            caller_signature: caller_signature.to_vec(),
            name: header.name,
            constructor: constructor.clone(),
            span: span.clone(),
            implementation,
            exclusive,
        });
        synthesize(builder, environment.lower());
        constructor
    };
    let target = temporary(builder, callable_storage(caller_signature, exclusive), span);
    terminate_call(
        builder,
        CalleeKind::Planned(constructor),
        Vec::new(),
        target.clone(),
        span,
    );
    builder.owned.push(target.local);
    Ok(Some(read_place(target, true, span)))
}

/// Resolve checked default frames when the containing native function finishes, after all flow sites have bound.
pub(crate) fn retain_optional_adapters(module: &BodyIrModule, builder: &mut Builder) -> Result<(), String> {
    for adapter in std::mem::take(&mut builder.optional_adapters) {
        let function = lower_optional_adapter(module, builder, &adapter)?;
        synthesize(builder, function);
    }
    Ok(())
}

/// Resolve the implementation defaults in the capture-free adapter, then call that exact implementation.
fn lower_optional_adapter(
    module: &BodyIrModule,
    builder: &mut Builder,
    adapter: &OptionalAdapter,
) -> Result<Function, String> {
    let Some((result, inputs)) = adapter.inputs_and_result.split_last() else {
        return Err("invalid native callable adapter without a result".into());
    };
    let Some((caller_result, caller_inputs)) = adapter.caller_signature.split_last() else {
        return Err("invalid erased callable adapter without a result".into());
    };
    if result != caller_result || caller_inputs.len() > inputs.len() {
        return Err("unsupported native callable adapter between incompatible signatures".into());
    }
    let span = &adapter.span;
    let defaults = ItemDefaults::resolve(module, builder, &adapter.source)?;
    let mut lifted = lifted_frame(builder, &adapter.name, caller_inputs.iter(), result.clone(), span);
    for (index, input) in caller_inputs.iter().enumerate() {
        if owns_argument(input) {
            lifted.owned.push(plan_index(index) + 1);
        }
    }
    let mut operands = Vec::with_capacity(inputs.len());
    for (index, input) in inputs.iter().enumerate() {
        let operand = match caller_inputs.get(index) {
            Some(caller) if caller == input => read_place(place(plan_index(index) + 1, span), true, span),
            Some(caller) => choose_optional_input(module, &mut lifted, &defaults, index, input, caller, span)?,
            None => defaults.evaluate(module, &mut lifted, index, input, span)?,
        };
        operands.push(operand);
    }
    let declaration = crate::function_items::item_declaration(builder, &adapter.item, &adapter.inputs_and_result, span);
    let callee = crate::function_items::item_callee(&mut lifted, &adapter.item, declaration, span)?;
    let output = temporary(&mut lifted, result.clone(), span);
    lower_callable_result(&mut lifted, callee, operands, output.clone(), result.clone(), span)?;
    finish_return(&mut lifted, read_place(output, owns_argument(result), span), span)?;
    retain_optional_adapters(module, &mut lifted)?;
    for nested in std::mem::take(&mut lifted.synthesized) {
        synthesize(builder, nested);
    }
    adopt_lifted(builder, &mut lifted);
    Ok(Function::new(
        adapter.name.clone(),
        argument_parameters(caller_inputs, span),
        result.clone(),
        lifted.locals,
        lifted.blocks,
        span.clone(),
    ))
}

/// Move a present argument or compute its default on the absent branch, then join at one initialized input slot.
fn choose_optional_input(
    module: &BodyIrModule,
    builder: &mut Builder,
    defaults: &ItemDefaults<'_>,
    slot: usize,
    input: &PlanType,
    caller: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let Some((_, payload)) = optional_slot(builder, caller) else {
        return Err("unsupported native callable adapter input representation".into());
    };
    if payload != *input {
        return Err("unsupported native callable adapter with a differently passed optional payload".into());
    }
    let carrier = place(plan_index(slot) + 1, span);
    let target = temporary(builder, input.clone(), span);
    let present = builder.new_block(span);
    let absent = builder.new_block(span);
    let joined = builder.new_block(span);
    let condition = variant_condition(builder, &carrier, 1, span);
    builder.finish(TerminatorKind::SwitchBool(condition, absent, present), span);
    forget_owned(builder, carrier.local);
    let incoming = builder.owned.clone();

    builder.select(present);
    let field = variant_payload_place(&carrier, 1, 0, payload, span)?;
    transfer_input(
        builder,
        &target,
        read_place(field, owns_argument(input), span),
        joined,
        span,
    );

    builder.select(absent);
    builder.owned.clone_from(&incoming);
    let default = defaults.evaluate(module, builder, slot, input, span)?;
    transfer_input(builder, &target, default, joined, span);

    builder.select(joined);
    builder.owned = incoming;
    if owns_argument(input) {
        builder.owned.push(target.local);
    }
    Ok(read_place(target, owns_argument(input), span))
}

/// Transfer the selected value to the join slot without repeating any source computation.
fn transfer_input(builder: &mut Builder, target: &Place, value: Operand, joined: i64, span: &SourceSpan) {
    let operation = RvalueKind::Use(value);
    track_rvalue_moves(builder, &operation);
    builder.emit(assign(target.clone(), operation, span));
    builder.finish(TerminatorKind::Goto(joined), span);
}

/// Decide which native argument and return carriers own resources in the adapter's frame.
fn owns_argument(input: &PlanType) -> bool {
    *input == PlanType::String || is_nominal_type(input) || is_owned_collection(input) || is_owned_callable(input)
}

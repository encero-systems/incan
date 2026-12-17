//! Dispatch checked calls in open frames through the source trait's native slot.

use std::sync::Arc;

use incan_mir_plan_native::{CalleeKind, Operand, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, BodyIrModule, MethodTarget, NamedCallableTarget, Operand as SourceOperand,
    Place as SourcePlace,
};
use incan_semantics_core::{IncanInputAccess, IncanType};

use crate::call_arguments::{SlotPolicy, call_argument_operand, ordered_slot_operands};
use crate::callable_calls::{checked_type_arguments, emit_open_checked_call};
use crate::closures::signature_input;
use crate::frame::Builder;
use crate::layout_types::{mutable_receiver_type, native_source_type, shared_receiver_type};
use crate::open_source_traits::NativeSourceSlot;
use crate::plan_indices::table_position;
use crate::slice_inputs::read_only_list_slot;
use crate::traits::instantiate_type;

/// A checked source trait associated function can use the current frame's native Self binder.
pub(crate) fn associated(
    builder: &mut Builder,
    target: &NamedCallableTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<bool, String> {
    let Some(slot) = target
        .canonical
        .as_ref()
        .and_then(|identity| builder.constructors().open_trait_slots.get(identity))
        .cloned()
    else {
        return Ok(false);
    };
    let Some(receiver) = &target.receiver_type else {
        return Err("open associated trait call has no checked Self type".into());
    };
    let terms = checked_type_arguments(builder, std::slice::from_ref(receiver))?;
    let receiver = &terms[0];
    let owner = native_type(builder, receiver)?;
    if !owner.uses_open_parameter() {
        return Ok(false);
    }
    let invocation = Invocation {
        slot,
        receiver,
        owner,
        receiver_value: None,
        binding: &target.binding,
        trait_args: target.trait_arguments.as_deref().unwrap_or_default(),
    };
    invocation.lower(builder, arguments, destination, span)?;
    Ok(true)
}

/// A checked bound member carries its selected trait slot independently from the receiver's native layout.
pub(crate) fn method(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<bool, String> {
    if crate::stored_traits::lower_method(module, builder, target, arguments, destination, span)? {
        return Ok(true);
    }
    let Some(slot) = target
        .canonical
        .as_ref()
        .and_then(|identity| builder.constructors().open_trait_slots.get(identity))
        .cloned()
    else {
        return Ok(false);
    };
    let Some(SourceOperand::Place(read)) = arguments.first().and_then(ArgumentElement::as_one) else {
        return Err("open trait receiver requires a checked place".into());
    };
    let Some(local) = read.place.local_id().filter(|_| read.place.projection.is_empty()) else {
        return Err("open trait receiver requires a checked direct binding".into());
    };
    let ty = builder
        .checked_local_types
        .get(local.index())
        .ok_or("open trait receiver has no checked type")?
        .clone();
    let receiver = match &ty {
        IncanType::Ref(inner) | IncanType::RefMut(inner) => inner,
        _ => &ty,
    };
    let storage = &builder.locals[table_position(builder.plan_local(local))].ty;
    let owner = match storage {
        PlanType::ScalarRef(types) | PlanType::ScalarMutRef(types) if types.len() == 1 => types[0].clone(),
        storage => storage.clone(),
    };
    if !owner.uses_open_parameter() {
        return Ok(false);
    }
    let invocation = Invocation {
        slot,
        receiver,
        owner,
        receiver_value: arguments[0].as_one(),
        binding: &target.binding,
        trait_args: target.trait_arguments.as_deref().unwrap_or_default(),
    };
    invocation.lower(builder, arguments, destination, span)?;
    Ok(true)
}

/// The immutable checked signature and receiver information for one open dispatch.
struct Invocation<'a> {
    slot: Arc<NativeSourceSlot>,
    receiver: &'a IncanType,
    owner: PlanType,
    receiver_value: Option<&'a SourceOperand>,
    binding: &'a ArgumentBinding,
    trait_args: &'a [IncanType],
}

impl Invocation<'_> {
    /// Apply checked generic arguments before materializing the receiver and ordinary arguments.
    fn lower(
        self,
        builder: &mut Builder,
        arguments: &[ArgumentElement],
        destination: &Option<SourcePlace>,
        span: &SourceSpan,
    ) -> Result<(), String> {
        let retained = checked_type_arguments(builder, self.trait_args)?;
        let bindings = self.slot.arguments(&retained)?;
        let types = self
            .slot
            .inputs
            .iter()
            .map(|parameter| {
                let ty = instantiate_type(&parameter.ty, self.receiver, &bindings);
                let ty = native_type(builder, &ty)?;
                let storage = signature_input(ty, parameter.is_mut, parameter.native_owned, parameter.input_access)?;
                Ok(if parameter.is_mut || parameter.native_owned {
                    storage
                } else {
                    read_only_list_slot(storage)
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let result = native_type(builder, &instantiate_type(&self.slot.output, self.receiver, &bindings))?;
        let mut type_arguments = vec![self.owner.clone()];
        type_arguments.extend(
            retained
                .iter()
                .map(|ty| native_type(builder, ty))
                .collect::<Result<Vec<_>, _>>()?,
        );
        let mut operands: Vec<Operand> = Vec::new();
        if let (Some(value), Some(mutable)) = (self.receiver_value, self.slot.receiver) {
            let receiver = if mutable {
                mutable_receiver_type(self.owner)?
            } else {
                shared_receiver_type(self.owner)?
            };
            operands.push(call_argument_operand(
                builder,
                value,
                &receiver,
                span,
                false,
                IncanInputAccess::Inferred,
            )?);
        } else if self.receiver_value.is_some() || self.slot.receiver.is_some() {
            return Err("open trait slot's receiver differs from the checked call".into());
        }
        let policy = SlotPolicy {
            offset: operands.len(),
            positional: true,
            accesses: self.slot.inputs.iter().map(|input| input.input_access).collect(),
            ..SlotPolicy::default()
        };
        operands.extend(ordered_slot_operands(
            builder,
            self.binding,
            arguments,
            &types,
            span,
            &policy,
        )?);
        emit_open_checked_call(
            builder,
            CalleeKind::Instantiated(self.slot.path.clone(), type_arguments),
            operands,
            destination,
            result,
            span,
        )
    }
}

/// Select a native type in the same binder and carrier scope as the open frame.
pub(crate) fn native_type(builder: &Builder, ty: &IncanType) -> Result<PlanType, String> {
    native_source_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &builder.unions,
        ty,
        &builder.intrinsics,
        &builder.file,
    )
}

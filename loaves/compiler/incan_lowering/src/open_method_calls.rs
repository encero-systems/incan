//! Calls between open inherent methods use source signatures before ordinary specialization removes their bodies.

use incan_mir_plan_native::{CalleeKind, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    ArgumentElement, Body, BodyIrModule, CallableParam, CallableParamDefault, MethodTarget, Operand as SourceOperand,
    Place as SourcePlace,
};
use incan_semantics_core::{CanonicalSymbolId, IncanCallableParamKind, IncanInputAccess, IncanType, generic};

use crate::call_arguments::{SlotPolicy, call_argument_operand, has_defaulted_slots, ordered_slot_operands};
use crate::callable_calls::{checked_type_arguments, emit_open_checked_call};
use crate::closures::signature_input;
use crate::frame::Builder;
use crate::layout_types::{mutable_receiver_type, shared_receiver_type};
use crate::open_callables::{OpenDeclaration, OpenMethod};
use crate::open_trait_calls::native_type;
use crate::sequence_builtins::argument_type;
use crate::slice_inputs::read_only_list_slot;
use crate::traits::instantiate_type;
use crate::type_parameters::substitute;

/// Small checked signature view retained while its defining source body is still available.
#[derive(Debug)]
pub(crate) struct Header {
    names: Vec<String>,
    owner_binders: usize,
    mutable: bool,
    ordinary: Vec<CallableParam>,
    result: IncanType,
    /// The declaration that evaluates the defaults, for a method that has any.
    defaults: Option<crate::declared_content::HeldDefaults>,
    admitted: bool,
}

impl Header {
    /// Retain the checked receiver and declared arguments once for every reader of this method.
    pub(crate) fn checked(body: &Body, declaration: &OpenDeclaration, method: &OpenMethod) -> Self {
        let receiver = body
            .params
            .first()
            .and_then(|parameter| body.locals.get(parameter.local.index()))
            .and_then(|local| crate::classes::receiver_mode(&local.origin));
        let ordinary = body.params.get(1..).unwrap_or_default();
        let admitted = receiver.is_some()
            && !body.is_async
            && !body.is_generator()
            && body.returned_view.is_none()
            && ordinary
                .iter()
                .all(|parameter| parameter.kind == IncanCallableParamKind::Normal);
        let defaults = ordinary
            .iter()
            .any(|slot| !matches!(slot.default, CallableParamDefault::Required))
            .then(|| crate::declared_content::HeldDefaults::new(body));
        Self {
            names: declaration
                .parameters
                .iter()
                .map(|parameter| parameter.name.clone())
                .collect(),
            owner_binders: method.binders,
            mutable: receiver.unwrap_or_default(),
            ordinary: ordinary.to_vec(),
            result: body.return_type.clone(),
            defaults,
            admitted,
        }
    }

    /// Apply checked semantic arguments before selecting the native result and argument storage.
    fn close(&self, receiver: &IncanType, arguments: &[IncanType], ty: &IncanType) -> Result<IncanType, String> {
        substitute(&instantiate_type(ty, receiver, &[]), &self.names, arguments)
    }
}

/// Invoke the defining inherent declaration with the receiver's native owner binders before its method binders.
#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_open_method_call(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    identity: &CanonicalSymbolId,
    path: String,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let header = builder
        .constructors()
        .open_method_headers
        .get(identity)
        .cloned()
        .ok_or("open method has no unique checked signature")?;
    if !header.admitted {
        return Err("open method requires an ordinary checked signature without returned views".into());
    }
    let reference = argument_type(builder, arguments, 0, span)?;
    let owner = match &reference {
        PlanType::ScalarRef(types) | PlanType::ScalarMutRef(types) if types.len() == 1 => &types[0],
        _ => &reference,
    };
    let PlanType::Applied(native_name, native_owner) = owner else {
        return Err("open method requires its applied native receiver".into());
    };
    let value = arguments[0].as_one().ok_or("open method requires a checked receiver")?;
    let (receiver, mut semantic) = checked_receiver(builder, value, native_name, native_owner)?;
    semantic.extend(checked_type_arguments(builder, &target.type_args)?);
    if semantic.len() != header.names.len() || native_owner.len() != header.owner_binders {
        return Err("open method binder arity differs from its checked declaration".into());
    }
    let mut type_arguments = native_owner.clone();
    type_arguments.extend(
        semantic[header.owner_binders..]
            .iter()
            .map(|ty| native_type(builder, ty))
            .collect::<Result<Vec<_>, _>>()?,
    );
    let result = native_type(builder, &header.close(&receiver, &semantic, &header.result)?)?;
    let types = header
        .ordinary
        .iter()
        .map(|parameter| {
            let ty = header.close(&receiver, &semantic, &parameter.ty)?;
            let storage = signature_input(
                native_type(builder, &ty)?,
                parameter.mutable,
                parameter.native_owned,
                parameter.input_access,
            )?;
            Ok(
                if parameter.mutable || parameter.native_owned || parameter.native_vector {
                    storage
                } else {
                    read_only_list_slot(storage)
                },
            )
        })
        .collect::<Result<Vec<_>, String>>()?;
    let reference = if header.mutable {
        mutable_receiver_type(owner.clone())?
    } else {
        shared_receiver_type(owner.clone())?
    };
    let mut operands = vec![call_argument_operand(
        builder,
        value,
        &reference,
        span,
        false,
        IncanInputAccess::Inferred,
    )?];
    let policy = SlotPolicy {
        offset: 1,
        positional: true,
        accesses: header.ordinary.iter().map(|parameter| parameter.input_access).collect(),
        ..SlotPolicy::default()
    };
    let written = if has_defaulted_slots(&target.binding) {
        crate::defaults::open_method_arguments(
            module,
            builder,
            &target.binding,
            &arguments[1..],
            &types,
            &header.ordinary,
            header.defaults.as_ref(),
            span,
            |builder, ty| native_type(builder, &header.close(&receiver, &semantic, ty)?),
        )?
    } else {
        ordered_slot_operands(builder, &target.binding, arguments, &types, span, &policy)?
    };
    operands.extend(written);
    emit_open_checked_call(
        builder,
        CalleeKind::Instantiated(path, type_arguments),
        operands,
        destination,
        result,
        span,
    )
}

/// Read the receiver's checked generic arguments. Open Self already carries the calling frame's own binder slots.
fn checked_receiver(
    builder: &Builder,
    value: &SourceOperand,
    native_name: &str,
    open_binders: &[PlanType],
) -> Result<(IncanType, Vec<IncanType>), String> {
    let SourceOperand::Place(read) = value else {
        return Err("open method receiver requires a place".into());
    };
    let local = read
        .place
        .local_id()
        .filter(|_| read.place.projection.is_empty())
        .ok_or("open method receiver requires a directly checked place")?;
    let checked = builder
        .checked_local_types
        .get(local.index())
        .ok_or("open method receiver has no checked local type")?;
    let checked = match checked {
        IncanType::Ref(inner) | IncanType::RefMut(inner) => inner,
        _ => checked,
    };
    if let IncanType::Generic { args, .. } = checked {
        let arguments = checked_type_arguments(builder, args)?;
        return Ok((checked.clone(), arguments));
    }
    let arguments = open_binders
        .iter()
        .map(|ty| match ty {
            PlanType::Parameter(_, name) => Ok(IncanType::TypeVar(name.clone())),
            _ => Err("open method Self is missing its checked applied type arguments".to_owned()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let head = native_name.strip_prefix("crate::").unwrap_or(native_name);
    Ok((generic(head.to_owned(), arguments.clone()), arguments))
}

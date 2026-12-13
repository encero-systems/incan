//! Calls from filled stored bodies to ordinary checked codec implementations.

use incan_lang::lang::stdlib::stored_value as slots;
use incan_mir_plan_native::{CalleeKind, Operand, Place, PlanType, RvalueKind, SourceSpan, assign};
use incan_semantics_core::body_ir::BodyIrModule;
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind};

use crate::call_arguments::{CallFrame, call_parameter_type};
use crate::callable_calls::lower_callable_result;
use crate::calls::instantiated_external_call;
use crate::classes::{frame_type, function_name};
use crate::closures::return_representation;
use crate::explicit_arguments::reference_contract;
use crate::frame::{Builder, dereferenced_place, place_type, read_place, temporary};
use crate::layout_types::native_source_type;
use crate::method_calls::{nominal_owner, owner_identity, selected_method_body};
use crate::method_refusals::missing_loaf_callable;
use crate::numerics::numeric_carrier;
use crate::options::retain_carrier;
use crate::owner_implementations::{SelectedImplementation, owner_implementation};
use crate::stored_members::primitive_reflection_identity;
use crate::traits::is_lazy_method_body;
use crate::type_parameters::{instantiate, request_instance};

/// A concrete codec receiver, with the exact primitive trait that governs its callbacks.
pub(super) struct StoredDispatch<'a> {
    pub module: &'a BodyIrModule,
    pub receiver: Place,
    pub owner: PlanType,
    pub protocol: &'static str,
    pub error: IncanType,
}

impl<'a> StoredDispatch<'a> {
    /// Retain the codec's nominal owner without consuming or taking an independent copy of the value.
    pub(super) fn new(
        module: &'a BodyIrModule,
        builder: &Builder,
        receiver: Place,
        error: IncanType,
        protocol: &'static str,
    ) -> Result<Self, String> {
        let owner = nominal_owner(module, &place_type(&builder.locals, &receiver))
            .ok_or("stored codec has no checked nominal receiver")?;
        Ok(Self {
            module,
            receiver,
            owner,
            protocol,
            error,
        })
    }

    /// Call the checked slot with the supplied typed field or payloads. Argument places are borrowed in place.
    pub(super) fn call(
        &self,
        builder: &mut Builder,
        member: &str,
        types: &[IncanType],
        arguments: &[Place],
        span: &SourceSpan,
    ) -> Result<Place, String> {
        let implementation = select_stored_callback(self.module, &self.owner, self.protocol, &self.error, member)?;
        if builder
            .program
            .body_indices
            .candidates(&implementation.identity)
            .is_empty()
        {
            return self.call_linked(builder, member, &implementation.identity, arguments, types, span);
        }
        let index = selected_method_body(
            self.module,
            &builder.program,
            &implementation,
            &self.owner,
            &builder.intrinsics,
        )?
        .ok_or_else(|| {
            missing_loaf_callable(&builder.program, &implementation.identity).unwrap_or_else(|| {
                format!("cannot execute method `{member}`: no executable body matches its checked receiver")
            })
        })?;
        let body = &self.module.bodies[index];
        let typed = if body.type_parameters.is_empty() {
            if !types.is_empty() {
                return Err("stored codec slot has no method type parameters".into());
            }
            if is_lazy_method_body(self.module, body) {
                request_instance(&mut builder.instances, body, Vec::new(), Vec::new(), false);
            }
            std::borrow::Cow::Borrowed(body)
        } else {
            let typed = instantiate(body, types, &[])?;
            request_instance(&mut builder.instances, body, types.to_vec(), Vec::new(), false);
            std::borrow::Cow::Owned(typed)
        };
        let receiver = typed.locals.first().ok_or("stored codec slot has no receiver frame")?;
        let native_receiver = frame_type(
            builder.constructors(),
            builder.nominals(),
            builder.enums(),
            receiver,
            &builder.intrinsics,
            "",
        )?;
        let selected = CallFrame {
            signature: &typed,
            template: body,
        };
        let parameters = typed
            .params
            .iter()
            .skip(1)
            .map(|param| call_parameter_type(builder, selected, param))
            .collect::<Result<Vec<_>, _>>()?;
        let operands = self.operands(builder, member, native_receiver, &parameters, arguments, span)?;
        let result = return_representation(&typed, self.result_type(builder, &typed.return_type)?)?;
        let destination = temporary(builder, result.clone(), span);
        let callee = CalleeKind::Planned(function_name(self.module, &typed));
        lower_callable_result(builder, callee, operands, destination.clone(), result, span)?;
        Ok(destination)
    }

    /// Invoke an already compiled ordinary method using the producer's retained parameters and result.
    fn call_linked(
        &self,
        builder: &mut Builder,
        member: &str,
        identity: &CanonicalSymbolId,
        arguments: &[Place],
        types: &[IncanType],
        span: &SourceSpan,
    ) -> Result<Place, String> {
        let delegation = self
            .module
            .loaf_callables
            .iter()
            .find(|callable| &callable.canonical == identity)
            .ok_or_else(|| {
                format!(
                    "stored codec method has no executable body: {}",
                    identity.declaration_name
                )
            })?;
        if !types.is_empty() || !delegation.type_parameters.is_empty() {
            return Err("stored codec generic methods need a checked body".into());
        }
        let (receiver, parameters) = delegation
            .parameters
            .split_first()
            .ok_or("stored codec method has no receiver")?;
        let native_receiver = native_type(builder, receiver)?;
        let parameters = match delegation.declaration_frame() {
            Some(frame) => frame
                .params
                .iter()
                .skip(1)
                .map(|param| call_parameter_type(builder, frame.into(), param))
                .collect::<Result<Vec<_>, _>>()?,
            None => parameters
                .iter()
                .map(|param| native_type(builder, param))
                .collect::<Result<Vec<_>, _>>()?,
        };
        let operands = self.operands(builder, member, native_receiver.clone(), &parameters, arguments, span)?;
        let result = self.result_type(builder, &delegation.return_type)?;
        let destination = temporary(builder, result.clone(), span);
        let mut signature = vec![native_receiver];
        signature.extend(parameters);
        let path = delegation
            .rust_path()
            .ok_or("stored codec method has no compiled item")?;
        instantiated_external_call(
            builder,
            &path,
            Vec::new(),
            signature,
            result,
            operands,
            destination.clone(),
            span,
        )?;
        Ok(destination)
    }

    /// Honor the codec's checked ABI. A by-value metadata slot copies its immutable handles; stored values stay lent.
    fn operands(
        &self,
        builder: &mut Builder,
        member: &str,
        receiver: PlanType,
        parameters: &[PlanType],
        arguments: &[Place],
        span: &SourceSpan,
    ) -> Result<Vec<Operand>, String> {
        if parameters.len() != arguments.len() {
            return Err("stored codec argument arity mismatch".into());
        }
        let mut operands = vec![stored_argument(builder, &self.receiver, &receiver, span)?];
        for (index, (argument, ty)) in arguments.iter().zip(parameters).enumerate() {
            let operand = if index == 0
                && copies_metadata(member)
                && let PlanType::Model(owner, name) = ty
            {
                let reference_type = PlanType::ModelRef(*owner, name.clone());
                let reference = stored_argument(builder, argument, &reference_type, span)?;
                crate::builtin_calls::clone_model_reference(builder, reference, *owner, name, span)
            } else if self.protocol == slots::WALKER
                && let Some(view) = walker_view(builder, member, argument, ty, span)?
            {
                view
            } else {
                stored_argument(builder, argument, ty, span)
                    .map_err(|detail| format!("{}.{member} input {}: {detail}", self.protocol, index + 1))?
            };
            operands.push(operand);
        }
        Ok(operands)
    }

    /// Retain any intrinsic return carrier introduced by this reached codec method.
    pub(super) fn result_type(&self, builder: &mut Builder, ty: &IncanType) -> Result<PlanType, String> {
        retain_carrier(
            &builder.program.constructors,
            self.module,
            &mut builder.intrinsics,
            ty,
            &builder.file,
        )?;
        native_type(builder, ty)
    }
}

/// Identify codec slots that copy their first metadata argument when its checked ABI owns a model.
pub(super) fn copies_metadata(member: &str) -> bool {
    matches!(
        member,
        slots::BEGIN_MODEL | slots::BEGIN_VARIANT | slots::FIELD | slots::MISSING | slots::TAKES_DEFAULT
    )
}

/// Select the exact checked codec adoption before declaring or emitting any of its callback bodies.
pub(super) fn select_stored_callback(
    module: &BodyIrModule,
    receiver: &PlanType,
    protocol: &str,
    error: &IncanType,
    member: &str,
) -> Result<SelectedImplementation, String> {
    let owner = owner_identity(module, receiver)?;
    let arguments = std::slice::from_ref(error);
    let mut slots = module.trait_implementations.iter().filter(|entry| {
        entry.owner == owner
            && entry.method.declaration_name == member
            && entry.slot_arguments.as_slice() == arguments
            && module.trait_declarations.iter().any(|declaration| {
                declaration.kind == SemanticSourceTargetKind::Trait
                    && declaration.declaration_name == protocol
                    && primitive_reflection_identity(declaration)
                    && entry.method.origin == declaration.origin
                    && entry.method.declaration_span.start >= declaration.declaration_span.start
                    && entry.method.declaration_span.end <= declaration.declaration_span.end
            })
    });
    let first = slots
        .next()
        .ok_or_else(|| format!("no checked {protocol}.{member} implementation"))?;
    if slots.any(|other| other.method != first.method) {
        return Err(format!("ambiguous checked {protocol}.{member} implementation"));
    }
    owner_implementation(module, Some(&first.method), Some(member), Some(arguments), receiver)
}

/// Read a checked concrete type from the same layout inventory as ordinary receiver lowering.
pub(super) fn native_type(builder: &Builder, ty: &IncanType) -> Result<PlanType, String> {
    native_source_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &builder.unions,
        ty,
        &builder.intrinsics,
        "",
    )
}

/// Lend owned and baked scalars through the checked Walker view, whose iterator owns only its position.
/// The source place remains live throughout the callback.
fn walker_view(
    builder: &mut Builder,
    member: &str,
    source: &Place,
    expected: &PlanType,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    let source_type = place_type(&builder.locals, source);
    let view_type = reference_contract(expected).map_or_else(|_| expected.clone(), |(referent, _)| referent);
    if !matches!(view_type, PlanType::Model(..)) {
        return Ok(None);
    }
    let (path, type_arguments, slice_type, view) = match member {
        slots::STR => (
            "str::chars",
            Vec::new(),
            PlanType::StrRef,
            walker_text_slice(builder, source, &source_type, span)?,
        ),
        slots::BYTES => (
            "[]::iter",
            vec![PlanType::U8],
            PlanType::SliceRef(vec![PlanType::U8]),
            crate::frozen_list_equality::bytes_view(builder, source.clone(), &source_type, span)?,
        ),
        _ => return Ok(None),
    };
    let view_place = temporary(builder, view_type.clone(), span);
    instantiated_external_call(
        builder,
        path,
        type_arguments,
        vec![slice_type],
        view_type,
        vec![view],
        view_place.clone(),
        span,
    )?;
    stored_argument(builder, &view_place, expected, span).map(Some)
}

/// Lend the same native text slice from an owned string or a baked frozen wrapper without allocating.
fn walker_text_slice(
    builder: &mut Builder,
    source: &Place,
    source_type: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    match source_type {
        PlanType::String | PlanType::StringRef => {
            let reference = stored_argument(builder, source, &PlanType::StringRef, span)?;
            Ok(crate::operand_borrows::string_reference_slice(builder, reference, span))
        }
        PlanType::StrRef => Ok(read_place(source.clone(), false, span)),
        PlanType::FrozenStr => {
            let reference_type = PlanType::ScalarRef(vec![PlanType::FrozenStr]);
            let reference = stored_argument(builder, source, &reference_type, span)?;
            let view = temporary(builder, PlanType::StrRef, span);
            instantiated_external_call(
                builder,
                "incan_std_primitives::frozen::FrozenStr::as_str",
                Vec::new(),
                vec![reference_type],
                PlanType::StrRef,
                vec![reference],
                view.clone(),
                span,
            )?;
            Ok(read_place(view, false, span))
        }
        _ => Err("invalid stored text view carrier".into()),
    }
}

/// Fill a selected input by reborrowing its place or reading a copyable scalar or immutable handle.
pub(super) fn stored_argument(
    builder: &mut Builder,
    source: &Place,
    expected: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let actual = place_type(&builder.locals, source);
    if let PlanType::SliceRef(elements) = expected {
        let (view, element) = crate::slice_inputs::shared_list_view(builder, source.clone(), span)?;
        if elements.as_slice() != [element] {
            return Err("stored codec slice element type mismatch".into());
        }
        return Ok(view);
    }
    if let Ok((referent, exclusive)) = reference_contract(expected) {
        let source = if actual == referent {
            source.clone()
        } else {
            let (held, writable) = reference_contract(&actual)?;
            if held != referent || (exclusive && !writable) {
                return Err("stored codec input reborrow type or access mismatch".into());
            }
            dereferenced_place(source, referent, span)?
        };
        let reference = temporary(builder, expected.clone(), span);
        let expression = if exclusive {
            RvalueKind::MutBorrow(source)
        } else {
            RvalueKind::Borrow(source)
        };
        builder.emit(assign(reference.clone(), expression, span));
        return Ok(read_place(reference, exclusive, span));
    }
    let source = if let Ok((held, _)) = reference_contract(&actual) {
        if held != *expected {
            return Err("stored codec scalar referent mismatch".into());
        }
        dereferenced_place(source, held, span)?
    } else {
        source.clone()
    };
    if place_type(&builder.locals, &source) != *expected {
        return Err("stored codec input type mismatch".into());
    }
    if numeric_carrier(expected)
        || matches!(
            expected,
            PlanType::Bool
                | PlanType::Unit
                | PlanType::FrozenStr
                | PlanType::FrozenBytes
                | PlanType::FrozenCollection(..)
        )
    {
        return Ok(read_place(source, false, span));
    }
    if source.projection == incan_mir_plan_native::Projection::Whole && builder.owned.contains(&source.local) {
        return Ok(read_place(source, true, span));
    }
    Err(format!("stored codec input would copy a field of type {expected:?}"))
}

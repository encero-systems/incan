//! Calls from filled stored bodies to ordinary checked codec implementations.

use incan_lang::lang::stdlib::stored_value as slots;
use incan_mir_plan_native::{CalleeKind, ExternalFunction, Operand, Place, PlanType, RvalueKind, SourceSpan, assign};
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
use crate::stored_model::StoredCallback;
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

    /// Fill one generated callback with its exact selected slot, type arguments, and operand loans.
    pub(super) fn call_selected(
        &self,
        builder: &mut Builder,
        callback: &StoredCallback<'_>,
        arguments: &[Place],
        span: &SourceSpan,
    ) -> Result<Place, String> {
        let member = callback.member;
        let types = callback.arguments;
        let target = select_stored_callback(
            self.module,
            &builder.program,
            &builder.intrinsics,
            &self.owner,
            self.protocol,
            &self.error,
            member,
            types,
        )?;
        let index = match target {
            StoredCallbackTarget::Checked(index) => index,
            StoredCallbackTarget::Linked(identity) => {
                return self.call_linked(builder, member, &identity, arguments, types, span);
            }
        };
        let body = &self.module.bodies[index];
        let typed = if body.type_parameters.is_empty() {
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
            let source = place_type(&builder.locals, argument);
            let operand = match StoredInput::select(self.protocol, member, index, Some(&source), ty) {
                StoredInput::MetadataCopy(owner, name) => {
                    let reference_type = PlanType::ModelRef(owner, name.to_owned());
                    let reference = stored_argument(builder, argument, &reference_type, span)?;
                    crate::builtin_calls::clone_model_reference(builder, reference, owner, name, span)
                }
                StoredInput::WalkerView(view) => walker_view(builder, view, argument, &source, ty, span)?,
                StoredInput::Slice | StoredInput::Direct => stored_argument(builder, argument, ty, span)
                    .map_err(|detail| format!("{}.{member} input {}: {detail}", self.protocol, index + 1))?,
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

/// The same checked parameter decision supplies the native declaration and the emitted argument.
pub(super) enum StoredInput<'a> {
    MetadataCopy(i64, &'a str),
    WalkerView(WalkerView),
    Slice,
    Direct,
}

impl<'a> StoredInput<'a> {
    /// Select ABI adaptations once from the protocol role and the parameter's exact native storage.
    pub(super) fn select(
        protocol: &str,
        member: &str,
        index: usize,
        source: Option<&PlanType>,
        expected: &'a PlanType,
    ) -> Self {
        if index == 0
            && matches!(
                member,
                slots::BEGIN_MODEL | slots::BEGIN_VARIANT | slots::FIELD | slots::MISSING | slots::TAKES_DEFAULT
            )
            && let PlanType::Model(owner, name) = expected
        {
            return Self::MetadataCopy(*owner, name);
        }
        if protocol == slots::WALKER
            && source.is_some()
            && matches!(
                reference_contract(expected)
                    .ok()
                    .map_or_else(|| expected.clone(), |(referent, _)| referent),
                PlanType::Model(..)
            )
        {
            match member {
                slots::STR => return Self::WalkerView(WalkerView::Text),
                slots::BYTES => return Self::WalkerView(WalkerView::Bytes),
                _ => {}
            }
        }
        if matches!(expected, PlanType::SliceRef(_)) {
            return Self::Slice;
        }
        Self::Direct
    }
}

/// A checked Walker scalar may borrow a text or byte iterator over its stored carrier.
#[derive(Clone, Copy)]
pub(super) enum WalkerView {
    Text,
    Bytes,
}

impl WalkerView {
    /// Select the iterator ABI from the exact declared Walker parameter, including a borrowed iterator parameter.
    pub(super) fn iteration(self, expected: &PlanType, span: &SourceSpan) -> ExternalFunction {
        let return_type = reference_contract(expected)
            .ok()
            .map_or_else(|| expected.clone(), |(referent, _)| referent);
        let (path, type_arguments, slice) = match self {
            Self::Text => ("str::chars", Vec::new(), PlanType::StrRef),
            Self::Bytes => ("[]::iter", vec![PlanType::U8], PlanType::SliceRef(vec![PlanType::U8])),
        };
        ExternalFunction {
            path: path.into(),
            type_arguments,
            parameters: vec![slice],
            return_type,
            span: span.clone(),
        }
    }

    /// Declare the view used to lend live or baked scalar storage to the iterator.
    pub(super) fn slice(self, source: &PlanType, span: &SourceSpan) -> Result<Option<ExternalFunction>, String> {
        match (self, source) {
            (Self::Text, PlanType::String | PlanType::StringRef) => {
                Ok(Some(crate::operand_borrows::string_slice_declaration(span)))
            }
            (Self::Text, PlanType::StrRef) => Ok(None),
            (Self::Text, PlanType::FrozenStr) => Ok(Some(frozen_text_view_declaration(span))),
            (Self::Bytes, PlanType::FrozenBytes) => {
                Ok(Some(crate::frozen_list_equality::frozen_bytes_view_declaration(span)))
            }
            (Self::Bytes, ty) if crate::lists::list_shape(ty) == Some((incan_mir_plan_native::ListLeaf::U8, 1)) => {
                let reference = PlanType::ListRef(incan_mir_plan_native::ListLeaf::U8, 1);
                crate::operand_borrows::list_slice_declaration(reference, &[PlanType::U8], false, span).map(Some)
            }
            _ => Err("invalid stored scalar view carrier".into()),
        }
    }
}

/// The exact executable request a generated callback is permitted to make.
pub(super) enum StoredCallbackTarget {
    Checked(usize),
    Linked(CanonicalSymbolId),
}

/// Select the same checked callback executable before admitting a request or emitting a call.
pub(super) fn select_stored_callback(
    module: &BodyIrModule,
    program: &crate::program_context::ProgramContext,
    intrinsics: &[incan_mir_plan_native::EnumDeclaration],
    receiver: &PlanType,
    protocol: &str,
    error: &IncanType,
    member: &str,
    types: &[IncanType],
) -> Result<StoredCallbackTarget, String> {
    let implementation = stored_adoption(module, receiver, protocol, error, member)?;
    if program.body_indices.candidates(&implementation.identity).is_empty() {
        if !types.is_empty() {
            return Err("stored codec generic methods need a checked body".into());
        }
        return Ok(StoredCallbackTarget::Linked(implementation.identity));
    }
    let position = selected_method_body(module, program, &implementation, receiver, intrinsics)?.ok_or_else(|| {
        missing_loaf_callable(program, &implementation.identity).unwrap_or_else(|| {
            format!("cannot execute method `{member}`: no executable body matches its checked receiver")
        })
    })?;
    if module.bodies[position].type_parameters.len() != types.len() {
        return Err(format!("stored callback `{member}` has a different checked type arity"));
    }
    Ok(StoredCallbackTarget::Checked(position))
}

/// Find the exact adopted trait slot and preserve the original implementation identity.
fn stored_adoption(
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
    selected: WalkerView,
    source: &Place,
    source_type: &PlanType,
    expected: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let declaration = selected.iteration(expected, span);
    let slice = match selected {
        WalkerView::Text => walker_text_slice(builder, source, source_type, span)?,
        WalkerView::Bytes => crate::frozen_list_equality::bytes_view(builder, source.clone(), source_type, span)?,
    };
    let view = temporary(builder, declaration.return_type.clone(), span);
    crate::calls::emit_instantiated_external(builder, declaration, vec![slice], view.clone())?;
    stored_argument(builder, &view, expected, span)
}

/// Lend the same native text slice from an owned string or a baked frozen wrapper without allocating.
fn walker_text_slice(
    builder: &mut Builder,
    source: &Place,
    source_type: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let Some(declaration) = WalkerView::Text.slice(source_type, span)? else {
        return Ok(read_place(source.clone(), false, span));
    };
    let reference = stored_argument(builder, source, &declaration.parameters[0], span)?;
    if *source_type == PlanType::FrozenStr {
        let view = temporary(builder, declaration.return_type.clone(), span);
        crate::calls::emit_instantiated_external(builder, declaration, vec![reference], view.clone())?;
        Ok(read_place(view, false, span))
    } else {
        Ok(crate::operand_borrows::string_reference_slice(builder, reference, span))
    }
}

/// Select the immutable native String slice ABI in both declaration and lowering.
fn frozen_text_view_declaration(span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        path: "incan_std_primitives::frozen::FrozenStr::as_str".into(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::ScalarRef(vec![PlanType::FrozenStr])],
        return_type: PlanType::StrRef,
        span: span.clone(),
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

//! Source-owned raw newtype string conversion roots, with Incan parsing, composition and error propagation.

use std::sync::Arc;

use incan_mir_plan_native::operation_recipe::OperandAccess;
use incan_mir_plan_native::{
    CalleeKind, EnumDeclaration, ExternalFunction, Function, Parameter, PlanType, RvalueKind, SourceSpan,
    TerminatorKind, assign as plan_assign, place as plan_place, source_span as plan_span,
};
use incan_semantics_core::body_ir::{BodyIrModule, NamedCallableTarget, NominalDeclaration, StringConversionContract};
use incan_semantics_core::{IncanPrimitiveType, IncanType, generic};
use internal_models_native::namespace_nominal_records::NativeCallFacts;
use internal_models_native::namespace_operation_sites::{OperationAddress, OperationInput};

use crate::frame::{Builder, drop_all_owned, forget_owned, read_place, temporary, terminate_call, track_rvalue_moves};
use crate::function_frames::FrameSelection;
use crate::layout_types::native_source_type;
use crate::native_type_identity::ConstructorIndex;
use crate::options::{propagate_result, result_layout, retain_carrier};
use crate::plan_indices::plan_index;
use crate::string_conversion_contracts::{conversion_name, conversion_trait};
use crate::string_input::{owned_string_frame, string_ingress_signature};
use crate::type_parameters::substitute;

/// Visit selected raw chain declarations from `start`, leaving a continuation's unchanged roots intact.
pub(crate) fn visit_string_conversions(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    file: &str,
    intrinsics: &mut Vec<EnumDeclaration>,
    start: usize,
    unions: &[IncanType],
    mut accept: impl FnMut(StringConversionRoot, &[EnumDeclaration]) -> Result<(), String>,
) -> Result<(), String> {
    if conversion_trait(module)?.is_empty() {
        return Ok(());
    }
    for index in start..module.nominal_declarations.len() {
        let declaration = &module.nominal_declarations[index];
        let name = conversion_name(module, declaration)?;
        if name.is_empty() {
            continue;
        }
        let field = underlying_field(declaration)?;
        let text = IncanType::Primitive(IncanPrimitiveType::Str);
        let output = generic(
            "Result".into(),
            vec![IncanType::Named(declaration.name.clone()), text.clone()],
        );
        retain_carrier(constructors, module, intrinsics, &output, file)?;
        let input_result = generic("Result".into(), vec![field.clone(), text]);
        retain_carrier(constructors, module, intrinsics, &input_result, file)?;
        let nominals = &module.nominal_declarations;
        let enums = &module.enum_declarations;
        let result = native_source_type(constructors, nominals, enums, unions, &output, intrinsics, "")?;
        let underlying_result =
            native_source_type(constructors, nominals, enums, unions, &input_result, intrinsics, "")?;
        let span = plan_span(file, 1, 1);
        let conversion = StringConversionRoot::declare(
            constructors,
            module,
            index,
            name,
            (result, underlying_result),
            intrinsics,
            span,
            unions,
        )?;
        accept(conversion, intrinsics)?;
    }
    Ok(())
}

/// The newtype's single underlying field type.
fn underlying_field(declaration: &NominalDeclaration) -> Result<&IncanType, String> {
    declaration
        .field_types
        .first()
        .ok_or_else(|| "invalid Body IR automatic string conversion newtype without a field".to_string())
}

/// A stored conversion root selected by one checked newtype, with its input ABI and callee already resolved.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct StringConversionRoot {
    name: String,
    span: SourceSpan,
    parameter: Parameter,
    result: PlanType,
    underlying_result: PlanType,
    underlying: PlanType,
    owner: PlanType,
    index: i64,
    callee: Option<CalleeKind>,
    runtime: Vec<ExternalFunction>,
}

impl StringConversionRoot {
    /// Select the leaf parser or nested newtype converter using the already checked declaration and carrier tables.
    #[allow(clippy::too_many_arguments)]
    fn declare(
        constructors: &ConstructorIndex,
        module: &BodyIrModule,
        index: usize,
        name: String,
        (result, underlying_result): (PlanType, PlanType),
        intrinsics: &[EnumDeclaration],
        span: SourceSpan,
        unions: &[IncanType],
    ) -> Result<Self, String> {
        let declaration = &module.nominal_declarations[index];
        let underlying = native_source_type(
            constructors,
            &module.nominal_declarations,
            &module.enum_declarations,
            unions,
            underlying_field(declaration)?,
            intrinsics,
            "",
        )?;
        let (callee, runtime) = if underlying == PlanType::String {
            (None, Vec::new())
        } else {
            let (callee, runtime) = underlying_conversion(module, declaration, &underlying_result, &span)?;
            (Some(callee), runtime.into_iter().collect())
        };
        let index = plan_index(index);
        Ok(Self {
            name,
            parameter: Parameter {
                name: "value".into(),
                ty: PlanType::String,
                span: span.clone(),
            },
            span,
            result,
            underlying_result,
            underlying,
            owner: PlanType::Model(index, declaration.name.clone()),
            index,
            callee,
            runtime,
        })
    }

    /// Lend the owned text input and its checked Result output independently of the executable.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        string_ingress_signature(&self.name, &self.parameter, &self.result)
    }

    /// Lend the selected leaf parser, when conversion requires an external call.
    pub(crate) fn externals(&self) -> &[ExternalFunction] {
        &self.runtime
    }

    /// Convert once, propagate Err unchanged and wrap only the successful underlying value.
    pub(crate) fn lower(
        self,
        constructors: &Arc<ConstructorIndex>,
        module: &BodyIrModule,
        intrinsics: &[EnumDeclaration],
    ) -> Result<(Function, Vec<ExternalFunction>), String> {
        let Self {
            name,
            span,
            parameter,
            result,
            underlying_result,
            underlying,
            owner,
            index,
            callee,
            runtime,
        } = self;
        let span = &span;
        let mut builder = owned_string_frame(constructors.clone(), module, &name, result.clone(), intrinsics, span);
        builder.native_claims = Some(crate::operation_cursor::OperationCursor::from_header(&runtime)?);
        let payload = temporary(&mut builder, underlying, span);
        if let Some(callee) = callee {
            let parsed = temporary(&mut builder, underlying_result, span);
            let text = vec![read_place(plan_place(1, span), true, span)];
            match runtime.first() {
                // The leaf parser is the call the header issued; a named edge calls its validated local root.
                Some(parser) => builder.claim_declared(parser.clone(), span)?.emit_unowned(
                    &mut builder,
                    text,
                    parsed.clone(),
                    span,
                )?,
                None => terminate_call(&mut builder, callee, text, parsed.clone(), span),
            }
            builder.owned.push(parsed.local);
            propagate_result(&mut builder, parsed, payload.clone(), span)?;
        } else {
            builder.emit(plan_assign(
                payload.clone(),
                RvalueKind::Use(read_place(plan_place(1, span), true, span)),
                span,
            ));
            forget_owned(&mut builder, 1);
            builder.owned.push(payload.local);
        }
        let wrapped = temporary(&mut builder, owner, span);
        let construction = RvalueKind::Model(index, vec![read_place(payload, true, span)]);
        track_rvalue_moves(&mut builder, &construction);
        builder.emit(plan_assign(wrapped.clone(), construction, span));
        builder.owned.push(wrapped.local);
        let (result_owner, _) = result_layout(&builder, &result)?;
        let success = RvalueKind::Enum(result_owner, 0, vec![read_place(wrapped, true, span)]);
        track_rvalue_moves(&mut builder, &success);
        builder.emit(plan_assign(plan_place(0, span), success, span));
        drop_all_owned(&mut builder, span);
        builder.finish(TerminatorKind::Return, span);
        let function = Function::new(
            name,
            vec![parameter],
            result,
            builder.locals,
            builder.blocks,
            span.clone(),
        );
        Ok((function, builder.externals))
    }
}

/// A primitive leaf calls the authored Incan parser; a named edge calls only its previously validated local root.
fn underlying_conversion(
    module: &BodyIrModule,
    owner: &NominalDeclaration,
    result: &PlanType,
    span: &SourceSpan,
) -> Result<(CalleeKind, Option<ExternalFunction>), String> {
    match underlying_field(owner)? {
        IncanType::Primitive(IncanPrimitiveType::Int) => {
            let external = integer_conversion(result, span);
            Ok((CalleeKind::External(external.path.clone()), Some(external)))
        }
        IncanType::Named(name) => {
            if let Some(identity) = owner.named_type_identities.get(name) {
                for declaration in &module.nominal_declarations {
                    // The foreign map exposes a borrowed identity; compare owned identity values.
                    if declaration.canonical == *identity {
                        let root = conversion_name(module, declaration)?;
                        if !root.is_empty() {
                            return Ok((CalleeKind::Planned(root), None));
                        }
                    }
                }
            }
            Err("unsupported Body IR automatic string conversion underlying selection".into())
        }
        _ => Err("unsupported Body IR automatic string conversion primitive".into()),
    }
}

/// Describe the same checked integer parser from a direct invocation or a raw newtype chain.
fn integer_conversion(result: &PlanType, span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        path: "incan_native_runtime::parse_newtype_int".into(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::String],
        return_type: result.clone(),
        span: span.clone(),
    }
}

/// Recover the exact consumer-authenticated conversion method.
fn selected_conversion(
    module: &BodyIrModule,
    target: &incan_semantics_core::CanonicalSymbolId,
) -> Result<bool, String> {
    Ok(
        matches!(&module.string_conversion_contract, StringConversionContract::Selected(selection)
        if selection.method_identity == *target)
            && !conversion_trait(module)?.is_empty(),
    )
}

/// Declare the selected parser or planned newtype root once the checked receiver is closed, and close the call's
/// recipe at its checked address with that same target.
#[allow(clippy::too_many_arguments)]
pub(crate) fn declare_string_conversion(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    receiver: &IncanType,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<incan_mir_plan_native::Callee>,
    recipe: Option<(&mut crate::operation_recipes::OperationClosure, OperationAddress)>,
) -> Result<bool, String> {
    if !selected_conversion(frame.module, &call.target)? {
        return Ok(false);
    }
    let closed = substitute(
        &crate::frame_call_types::owner_scoped_type(frame, receiver),
        &frame.body.type_parameters,
        frame.type_arguments,
    )?;
    let result = native_source_type(
        &frame.program.constructors,
        &frame.program.nominals,
        &frame.program.enums,
        frame.unions,
        &conversion_result(closed.clone()),
        intrinsics,
        frame.file,
    )?;
    let (kind, external) = conversion_callee(frame.module, &closed, &result, span)?;
    for input in &call.operands {
        crate::frame_native_operands::declare_retained_operand(
            frame,
            input,
            &PlanType::String,
            intrinsics,
            span,
            externals,
            effects,
        )?;
    }
    if let Some((operations, address)) = recipe {
        let input = (std::slice::from_ref(&PlanType::String), OperandAccess::OwnedInput);
        match (&kind, &external) {
            (_, Some(external)) => operations.declared_call(address, external, OperandAccess::OwnedInput),
            (CalleeKind::Planned(root), None) => {
                operations.planned_root_call(address, root.clone(), input, result.clone(), span)
            }
            _ => return Err("checked string conversion has no declared target".into()),
        }
    }
    if let Some(external) = external {
        externals.push(external);
    } else {
        effects.push(incan_mir_plan_native::Callee {
            kind,
            span: span.clone(),
        });
    }
    Ok(true)
}

/// Form the standard conversion's owned success or text error carrier.
fn conversion_result(receiver: IncanType) -> IncanType {
    generic(
        "Result".into(),
        vec![receiver, IncanType::Primitive(IncanPrimitiveType::Str)],
    )
}

/// Dispatch only the actual selected Package trait slot at its checked closed receiver, never a method spelling. The
/// target is the one declaration preparation closed at this call; only a frame without an issued table selects it.
pub fn string_conversion_callee(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &NamedCallableTarget,
    span: &SourceSpan,
) -> Result<Option<(CalleeKind, PlanType)>, String> {
    let Some(identity) = target.canonical.as_ref() else {
        return Ok(None);
    };
    if !selected_conversion(module, identity)? {
        return Ok(None);
    }
    if !target.type_args.is_empty() {
        return Err("unsupported Body IR string conversion method type arguments".into());
    }
    if target.direct_call_id.is_some() {
        return Err("unsupported Body IR string conversion local trait slot".into());
    }
    let Some(receiver) = &target.receiver_type else {
        return Err("unsupported Body IR string conversion without checked receiver".into());
    };
    if builder.operation_cursor.is_some() {
        let claim = builder.require_operation(OperationInput::Callee)?;
        let (callee, result) = crate::calls::declared_call::closed_signature(&claim)?;
        let (callee, result) = (callee.clone(), result.clone());
        if matches!(callee, CalleeKind::Planned(_)) {
            return Ok(Some((callee, result)));
        }
        return Ok(Some((claim.call(span)?.callee(builder), result)));
    }
    let closed = substitute(receiver, &builder.type_parameters, &builder.type_arguments)?;
    let output = conversion_result(closed.clone());
    let result = native_source_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &builder.unions,
        &output,
        &builder.intrinsics,
        "",
    )?;
    let (kind, external) = conversion_callee(module, &closed, &result, span)?;
    let kind = match external {
        Some(external) => builder.claim_declared(external, span)?.callee(builder),
        None => kind,
    };
    Ok(Some((kind, result)))
}

/// Select the raw chain entry or primitive parser using the closed receiver and its retained result ABI.
fn conversion_callee(
    module: &BodyIrModule,
    closed: &IncanType,
    result: &PlanType,
    span: &SourceSpan,
) -> Result<(CalleeKind, Option<ExternalFunction>), String> {
    match closed {
        IncanType::Primitive(IncanPrimitiveType::Int) => {
            let external = integer_conversion(result, span);
            Ok((CalleeKind::External(external.path.clone()), Some(external)))
        }
        IncanType::Named(name) => {
            for declaration in &module.nominal_declarations {
                if declaration.name == *name || declaration.carrier_name() == *name {
                    let root = conversion_name(module, declaration)?;
                    if !root.is_empty() {
                        return Ok((CalleeKind::Planned(root), None));
                    }
                }
            }
            Err("unsupported Body IR automatic string conversion underlying selection".into())
        }
        _ => Err("unsupported Body IR string conversion receiver profile".into()),
    }
}

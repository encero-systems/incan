//! Checked serde reconstruction rooted in exact source hook bodies and authored Incan error mapping.

use std::sync::Arc;

use incan_lang::lang::types::collections::{CollectionTypeId, from_str as collection_type};
use incan_mir_plan_native::{
    CalleeKind, Carrier, EnumDeclaration, ExternalFunction, Function, Parameter, PlanType, SourceSpan, TerminatorKind,
    carrier_position, is_carrier_index, place as plan_place, source_span as plan_span,
};
use incan_semantics_core::body_ir::{Body, BodyIrModule};
use incan_semantics_core::{IncanPrimitiveType, IncanType, SemanticSourceTargetKind, generic};

use crate::callable_calls::lower_callable_result;
use crate::checked_json_contracts::{checked_deserialize_name, checked_owner_arguments, selected_deserialize_hook};
use crate::classes::function_name;
use crate::decls::library_item;
use crate::frame::{drop_all_owned, forget_owned, read_place, temporary, terminate_call};
use crate::layout_types::native_source_type;
use crate::native_type_identity::ConstructorIndex;
use crate::nominal_instances::NominalInstance;
use crate::operation_cursor::OperationCursor;
use crate::options::{retain_body_carriers, retain_carrier};
use crate::plan_indices::{plan_index, table_position};
use crate::string_input::{owned_string_frame, string_ingress_signature};
use crate::type_parameters::{Instance, request_instance};

/// A checked deserialization root with the exact source hook and runtime conversion ABI already resolved.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct CheckedIngress {
    name: String,
    parameter: Parameter,
    hook: String,
    runtime: ExternalFunction,
}

/// Visit checked ingress declarations from `start`, leaving the earlier continuation prefix intact.
#[allow(clippy::too_many_arguments)]
pub(crate) fn visit_checked_deserialize(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    instances: &[NominalInstance],
    file: &str,
    intrinsics: &mut Vec<EnumDeclaration>,
    start: usize,
    recorded: &crate::RecordedLayouts,
    unions: &[IncanType],
    pending: &mut Vec<Instance>,
    mut accept: impl FnMut(CheckedIngress, &[EnumDeclaration]) -> Result<(), String>,
) -> Result<(), String> {
    for owner_index in start..module.nominal_declarations.len() {
        let declaration = &module.nominal_declarations[owner_index];
        if declaration.canonical.kind != SemanticSourceTargetKind::Newtype || !library_item(declaration).is_empty() {
            continue;
        }
        let name = checked_deserialize_name(declaration)?;
        if name.is_empty() {
            continue;
        }
        let arguments = checked_owner_arguments(declaration, instances)?;
        let (hook, selected) = selected_deserialize_hook(module, declaration, &arguments, recorded)?;
        retain_body_carriers(constructors, module, intrinsics, &selected, file, recorded)?;
        let owner = PlanType::Model(plan_index(owner_index), declaration.name.to_string());
        let success = checked_success(&selected)?;
        let output = generic(
            "Result".into(),
            vec![success, IncanType::Primitive(IncanPrimitiveType::Str)],
        );
        retain_carrier(constructors, module, intrinsics, &output, file)?;
        let nominals = &module.nominal_declarations;
        let enums = &module.enum_declarations;
        let hook_result = native_source_type(
            constructors,
            nominals,
            enums,
            unions,
            &selected.return_type,
            intrinsics,
            "",
        )?;
        let result = native_source_type(constructors, nominals, enums, unions, &output, intrinsics, "")?;
        let span = plan_span(file, 1, 1);
        let ingress = CheckedIngress::declare(
            name,
            function_name(module, &selected),
            owner,
            hook_result,
            result,
            span,
            intrinsics,
        )?;
        accept(ingress, intrinsics)?;
        if !hook.type_parameters.is_empty() {
            request_instance(pending, hook, arguments, Vec::new(), false);
        }
    }
    Ok(())
}

/// Read the already validated standard Result success without reconstructing a nominal identity by spelling.
fn checked_success(hook: &Body) -> Result<IncanType, String> {
    if let IncanType::Generic { base, args } = &hook.return_type
        && collection_type(base) == Some(CollectionTypeId::Result)
        && args.len() == 2
    {
        return Ok(args[0].clone());
    }
    Err("unsupported Body IR checked Deserialize hook Result".into())
}

impl CheckedIngress {
    /// Validate the two result carriers before admitting a callable or an external dependency.
    fn declare(
        name: String,
        hook: String,
        owner: PlanType,
        hook_result: PlanType,
        result: PlanType,
        span: SourceSpan,
        intrinsics: &[EnumDeclaration],
    ) -> Result<Self, String> {
        let checked_layout = checked_result_layout(intrinsics, &hook_result)?;
        let output_layout = checked_result_layout(intrinsics, &result)?;
        if checked_layout.variants[0].fields.as_slice() != std::slice::from_ref(&owner)
            || output_layout.variants[0].fields.as_slice() != std::slice::from_ref(&owner)
            || output_layout.variants[1].fields != [PlanType::String]
        {
            return Err("unsupported Body IR checked Deserialize Result owner disagreement".into());
        }
        if checked_layout.variants[1].fields != [PlanType::ValidationError] {
            return Err("unsupported Body IR checked Deserialize error carrier".into());
        }
        let parameter = Parameter {
            name: "value".into(),
            ty: PlanType::String,
            span: span.clone(),
        };
        let runtime = ExternalFunction {
            path: "incan_native_runtime::checked_json_result".to_owned(),
            type_arguments: vec![owner, PlanType::ValidationError],
            parameters: vec![hook_result],
            return_type: result,
            span,
        };
        Ok(Self {
            name,
            parameter,
            hook,
            runtime,
        })
    }

    /// Lend the owned text input and its checked Result output independently of the executable.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        string_ingress_signature(&self.name, &self.parameter, &self.runtime.return_type)
    }

    /// Lend the exact runtime conversion declared for the selected source hook.
    pub(crate) fn external(&self) -> &ExternalFunction {
        &self.runtime
    }

    /// Invoke the validated source hook once, then return its displayed error through the owned Result.
    pub(crate) fn lower(
        self,
        constructors: &Arc<ConstructorIndex>,
        module: &BodyIrModule,
        intrinsics: &[EnumDeclaration],
    ) -> Result<(Function, Vec<ExternalFunction>), String> {
        let Self {
            name,
            parameter,
            hook,
            runtime,
        } = self;
        let span = &runtime.span;
        let result = &runtime.return_type;
        let mut builder = owned_string_frame(constructors.clone(), module, &name, result.clone(), intrinsics, span);
        builder.native_claims = Some(OperationCursor::from_header(std::slice::from_ref(&runtime))?);
        let checked = temporary(&mut builder, runtime.parameters[0].clone(), span);
        terminate_call(
            &mut builder,
            CalleeKind::Planned(hook),
            vec![read_place(plan_place(1, span), true, span)],
            checked.clone(),
            span,
        );
        builder.owned.push(checked.local);
        builder.claim_declared(runtime.clone(), span)?.emit_result(
            &mut builder,
            vec![read_place(checked, true, span)],
            plan_place(0, span),
            span,
        )?;
        forget_owned(&mut builder, 0);
        drop_all_owned(&mut builder, span);
        builder.finish(TerminatorKind::Return, span);
        let function = Function::new(
            name,
            vec![parameter],
            result.clone(),
            builder.locals,
            builder.blocks,
            span.clone(),
        );
        Ok((function, builder.externals))
    }
}

/// Borrow the exact retained Result layout before reading a checked ingress payload.
fn checked_result_layout<'a>(intrinsics: &'a [EnumDeclaration], ty: &PlanType) -> Result<&'a EnumDeclaration, String> {
    let PlanType::Enum(owner, name) = ty else {
        return Err("unsupported Body IR checked Deserialize Result carrier".into());
    };
    if !is_carrier_index(*owner) || carrier_position(*owner) >= plan_index(intrinsics.len()) {
        return Err("unsupported Body IR checked Deserialize Result index".into());
    }
    let declaration = &intrinsics[table_position(carrier_position(*owner))];
    if declaration.name != *name {
        return Err("unsupported Body IR checked Deserialize Result name".into());
    }
    if declaration.carrier != Carrier::Result {
        return Err("unsupported Body IR TryPropagate outside Result".into());
    }
    if declaration.variants.len() != 2 {
        return Err("unsupported Body IR checked Deserialize Result variants".into());
    }
    if declaration.variants[0].fields.len() != 1 || declaration.variants[1].fields.len() != 1 {
        return Err("unsupported Body IR checked Deserialize Result payloads".into());
    }
    Ok(declaration)
}

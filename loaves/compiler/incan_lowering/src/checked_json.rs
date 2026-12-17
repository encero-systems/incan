//! Checked serde reconstruction through the selected source hook's typed Result.

use std::sync::Arc;

use incan_mir_plan_native::{
    CalleeKind, EnumDeclaration, Function, Parameter, PlanType, SourceSpan, TerminatorKind, carrier_position,
    is_carrier_index, place as plan_place, source_span as plan_span,
};
use incan_semantics_core::body_ir::{Body, BodyIrModule};
use incan_semantics_core::{IncanType, SemanticSourceTargetKind};

use crate::checked_json_contracts::{checked_deserialize_name, checked_owner_arguments, selected_deserialize_hook};
use crate::classes::function_name;
use crate::decls::library_item;
use crate::frame::{Builder, drop_all_owned, read_place, terminate_call};
use crate::layout_types::native_source_type;
use crate::native_type_identity::ConstructorIndex;
use crate::nominal_instances::NominalInstance;
use crate::options::{result_layout, retain_body_carriers};
use crate::plan_indices::{plan_index, table_position};
use crate::string_input::owned_string_frame;
use crate::type_parameters::{Instance, merge_instance_requests, request_instance};

/// The selected source hook and the checked owner and result carriers one ingress function joins.
struct CheckedIngress<'a> {
    hook: &'a Body,
    selected: &'a Body,
    arguments: Vec<IncanType>,
    name: String,
    owner: PlanType,
    result: PlanType,
}

/// Close checked ingress roots from `start`, so a resumed plan visits only newly resolved declarations.
pub fn lower_checked_deserialize(
    constructors: &Arc<ConstructorIndex>,
    module: &BodyIrModule,
    instances: &[NominalInstance],
    file: &str,
    intrinsics: &mut Vec<EnumDeclaration>,
    start: usize,
    recorded: &crate::RecordedLayouts,
    unions: &[IncanType],
) -> Result<(Vec<Function>, Vec<Instance>), String> {
    let mut functions = Vec::new();
    let mut pending: Vec<Instance> = Vec::new();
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
        let result = native_source_type(
            constructors,
            &module.nominal_declarations,
            &module.enum_declarations,
            unions,
            &selected.return_type,
            intrinsics,
            "",
        )?;
        let span = plan_span(file, 1, 1);
        let ingress = CheckedIngress {
            hook: &hook,
            selected: &selected,
            arguments,
            name,
            owner,
            result,
        };
        let (function, scheduled) = checked_json_function(constructors.clone(), module, ingress, intrinsics, &span)?;
        functions.push(function);
        merge_instance_requests(&mut pending, &scheduled);
    }
    Ok((functions, pending))
}

/// Invoke the selected source hook once and move its original success or failure into the return place.
fn checked_json_function(
    constructors: Arc<ConstructorIndex>,
    module: &BodyIrModule,
    ingress: CheckedIngress<'_>,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
) -> Result<(Function, Vec<Instance>), String> {
    let CheckedIngress {
        hook,
        selected,
        arguments,
        name,
        owner,
        result,
    } = ingress;
    let mut builder = owned_string_frame(constructors, module, &name, result.clone(), intrinsics, span);
    let checked_layout = checked_result_layout(&builder, &result)?;
    if checked_layout.variants[0].fields != [owner] || checked_layout.variants[1].fields != [PlanType::ValidationError]
    {
        return Err("unsupported Body IR checked Deserialize Result owner or error carrier disagreement".into());
    }
    terminate_call(
        &mut builder,
        CalleeKind::Planned(function_name(module, selected)),
        vec![read_place(plan_place(1, span), true, span)],
        plan_place(0, span),
        span,
    );
    drop_all_owned(&mut builder, span);
    builder.finish(TerminatorKind::Return, span);
    let function = Function::new(
        name,
        vec![Parameter {
            name: "value".into(),
            ty: PlanType::String,
            span: span.clone(),
        }],
        result,
        builder.locals,
        builder.blocks,
        span.clone(),
    );
    let mut pending: Vec<Instance> = Vec::new();
    if !hook.type_parameters.is_empty() {
        request_instance(&mut pending, hook, arguments, Vec::new(), false);
    }
    Ok((function, pending))
}

/// Check bounds and the full standard Result shape before reading checked ingress payloads.
fn checked_result_layout(builder: &Builder, ty: &PlanType) -> Result<EnumDeclaration, String> {
    let PlanType::Enum(owner, name) = ty else {
        return Err("unsupported Body IR checked Deserialize Result carrier".into());
    };
    if !is_carrier_index(*owner) || carrier_position(*owner) >= plan_index(builder.intrinsics.len()) {
        return Err("unsupported Body IR checked Deserialize Result index".into());
    }
    if builder.intrinsics[table_position(carrier_position(*owner))].name != *name {
        return Err("unsupported Body IR checked Deserialize Result name".into());
    }
    // A Result carrier lays out Ok then Err; its variant spellings are presentation only.
    let (_, declaration) = result_layout(builder, ty)?;
    if declaration.variants.len() != 2 {
        return Err("unsupported Body IR checked Deserialize Result variants".into());
    }
    if declaration.variants[0].fields.len() != 1 || declaration.variants[1].fields.len() != 1 {
        return Err("unsupported Body IR checked Deserialize Result payloads".into());
    }
    Ok(declaration)
}

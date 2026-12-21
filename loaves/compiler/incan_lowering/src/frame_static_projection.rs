//! Close a checked static field receiver and declare its call-under-guard forwarder.

use incan_mir_plan_native::{EnumDeclaration, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{PlaceElem, StaticDeclaration};
use internal_models_native::namespace_nominal_records::{StaticMethodFacts, StaticReceiverProjection};

use crate::call_arguments::declare_call_parameter_type;
use crate::classes::frame_type;
use crate::closures::return_representation;
use crate::computed_statics::declared_static_guard;
use crate::frame_static_methods::{StaticMethodCallee, StaticMethodDeclaration};
use crate::function_frames::FrameSelection;
use crate::helper_sites::HelperSite;
use crate::layout_types::{native_source_type, shared_receiver_type};
use crate::method_calls::{nominal_owner, selected_method_body};
use crate::models::{PlaceTables, field_path};
use crate::owner_implementations::owner_implementation;
use crate::static_projection_forwarder::StaticProjectionForwarder;

/// Declare the same closed field, method ABI and checked lexical helper as ordinary native lowering.
pub(crate) fn declare(
    frame: &FrameSelection<'_>,
    call: &StaticMethodFacts,
    projection: &StaticReceiverProjection,
    storage: &StaticDeclaration,
    slot: usize,
    root: PlanType,
    native_owner: &str,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
) -> Result<Option<StaticMethodDeclaration>, String> {
    let tables = PlaceTables {
        constructors: &frame.program.constructors,
        declarations: &frame.program.nominals,
        enums: &frame.program.enums,
        unions: frame.unions,
        intrinsics,
    };
    let fields = projection
        .fields
        .iter()
        .map(|field| PlaceElem::field(field.name.clone(), Some(field.identity.clone())))
        .collect::<Vec<_>>();
    let path = field_path(tables, root.clone(), &fields, fields.len())?;
    let owner = path.last().and_then(|field| nominal_owner(frame.module, &field.ty));
    let Some(owner) = owner else { return Ok(None) };
    let selected = owner_implementation(frame.module, Some(&call.target), Some(&call.member), None, &owner)?;
    let Some(position) = selected_method_body(frame.module, frame.program, &selected, &owner, intrinsics)? else {
        return Ok(None);
    };
    let method = &frame.module.bodies[position];
    if !method.type_parameters.is_empty() || selected.adoption.is_some() || method.is_async {
        return Ok(None);
    }
    let declared_receiver = frame_type(
        &frame.program.constructors,
        &frame.program.nominals,
        &frame.program.enums,
        &method.locals[0],
        intrinsics,
        frame.file,
    )?;
    if declared_receiver != shared_receiver_type(owner)? {
        return Ok(None);
    }
    let result = native_source_type(
        &frame.program.constructors,
        &frame.program.nominals,
        &frame.program.enums,
        frame.unions,
        &method.return_type,
        intrinsics,
        frame.file,
    )?;
    let result = return_representation(method, result)?;
    if !crate::types::static_method_result_type(&result) {
        return Ok(None);
    }
    let arguments = method
        .params
        .iter()
        .skip(1)
        .map(|parameter| {
            declare_call_parameter_type(
                frame.program,
                method.into(),
                parameter,
                frame.unions,
                intrinsics,
                frame.file,
            )
        })
        .collect::<Result<_, _>>()?;
    let lexical_site = HelperSite::closure_suffix(&projection.branches, projection.statement);
    let name = StaticProjectionForwarder::name(native_owner, storage, &frame.program.decorated_bindings, &lexical_site);
    let guard = declared_static_guard(storage, slot, name.clone(), false)?;
    let helper = StaticProjectionForwarder::new(name, shared_receiver_type(root)?, arguments, result, span);
    Ok(Some(StaticMethodDeclaration {
        guard,
        callee: StaticMethodCallee::Source {
            position,
            helper: Some(helper),
        },
    }))
}

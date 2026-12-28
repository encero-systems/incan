//! Governed async runtime bodies behind boxing shims: the coroutine step of the Incan `runtime_calls` module.

use incan_mir_plan_native::{Callee, CalleeKind, EnumDeclaration, ExternalFunction, FunctionSlot, PlanType};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::BodyIrModule;

use crate::async_::evaluator_name;
use crate::function_frames::frame_parameter_type_for_frame;
use crate::layout_types::native_source_type;
use crate::native_type_identity::ConstructorIndex;
use crate::program_context::ProgramContext;
use crate::runtime_arguments::{RuntimeTypes, runtime_argument};
use crate::runtime_calls::{RuntimeRedirects, runtime_owned_slots};
use crate::type_parameters::{Instance, instantiate_declaration, request_instance};

/// Select governed async bodies behind boxing shims.
///
/// 1. Close their retained arguments. 2. Verify captures and queue the source coroutine.
///
/// Future constructors hold their callee outside ordinary terminators. Their exact capture ABI must agree with the
/// source coroutine; no ordinary return adapter may turn its deferred execution into an eager call. A callee whose
/// declaration this attempt has not loaded keeps its unbound selection, and a runtime async function with no governed
/// body keeps its native callee.
pub fn retain_runtime_future_instances(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    program: &ProgramContext,
    functions: &mut [FunctionSlot],
    instances: &mut Vec<Instance>,
    intrinsics: &[EnumDeclaration],
    unions: &[IncanType],
    redirects: &RuntimeRedirects,
) -> Result<(), String> {
    for function in functions.iter_mut() {
        let Some(callee) = &function.future_callee else {
            continue;
        };
        let CalleeKind::Instantiated(path, types) = &callee.kind else {
            continue;
        };
        if !path.starts_with("incan_native_runtime::") || redirects.deferred.contains_key(path) {
            continue;
        }
        // A runtime that publishes no governed coroutine, as the Rust runtime does, keeps its native async function as
        // the boxing shim's callee.
        let Some(body) = program.runtime.body(module, &program.body_indices, path)? else {
            continue;
        };
        if !body.is_async || body.type_parameters.len() != types.len() {
            return Err(format!("unsupported governed runtime future declaration for {path}"));
        }
        let (path, types, span) = (path.clone(), types.clone(), callee.span.clone());
        // 1. Close the retained source declaration's arguments.
        let mut arguments = Vec::with_capacity(types.len());
        for argument in &types {
            let typed = RuntimeTypes {
                module,
                intrinsics,
                unions,
            };
            arguments.push(runtime_argument(&typed, argument)?);
        }
        let external = ExternalFunction {
            loan_contract: Default::default(),
            path: path.clone(),
            type_arguments: types,
            parameters: function
                .parameters
                .iter()
                .map(|parameter| parameter.ty.clone())
                .collect(),
            return_type: function.return_type.clone(),
            span: span.clone(),
        };
        let owned = runtime_owned_slots(body, &external)?;
        let closed = instantiate_declaration(body, &arguments, &owned)?;
        // 2. Verify the coroutine's exact captures and output before selecting its deferred evaluator.
        let generator = !closed.params.is_empty() && program.recorded.is_generator(body)?;
        for (slot, parameter) in closed.params.iter().enumerate() {
            let expected = frame_parameter_type_for_frame(
                constructors,
                &module.nominal_declarations,
                &module.enum_declarations,
                &closed,
                parameter,
                intrinsics,
                &span.file,
                (generator, &body.block),
            )?;
            if external.parameters.get(slot) != Some(&expected) {
                return Err(format!("unsupported governed runtime future capture ABI for {path}"));
            }
        }
        let output = native_source_type(
            constructors,
            &module.nominal_declarations,
            &module.enum_declarations,
            unions,
            &closed.return_type,
            intrinsics,
            "",
        )?;
        if function.return_type != PlanType::Future(vec![output]) {
            return Err(format!("unsupported governed runtime future output ABI for {path}"));
        }
        let symbol = evaluator_name(module, &closed);
        if function.name.starts_with(&format!("__incan_future_ctor_{symbol}_")) {
            return Err(format!(
                "unsupported governed runtime body reenters {path}; its primitive must use Rust interop"
            ));
        }
        function.make_mut().future_callee = Some(Callee {
            kind: CalleeKind::Planned(symbol),
            span,
        });
        request_instance(instances, body, arguments, owned, false);
    }
    Ok(())
}

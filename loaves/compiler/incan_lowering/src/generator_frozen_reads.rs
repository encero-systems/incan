//! Per-item reads from a flat-map expansion's static frozen backing.

use incan_mir_plan_native::{Function, Local, Operand, PlanType, SourceSpan, place};

use crate::closure_lifting::{adopt_lifted, argument_parameters, synthesize};
use crate::collections::is_owned_collection;
use crate::frame::{Builder, read_place};
use crate::list_iteration::own_frozen_read;
use crate::statements::{finish_return, is_nominal_type, is_owned_callable};
use crate::string_input::{SyntheticFrame, synthetic_builder};

/// Reuse the ordinary frozen read conversion as a noncapturing pointer, evaluated only for a polled element. No
/// enclosing locals are copied into this synthetic frame and no closure environment is allocated.
pub(crate) fn reader(builder: &mut Builder, pointer: &PlanType, span: &SourceSpan) -> Result<Operand, String> {
    let PlanType::FunctionPointer(signature) = pointer else {
        return Err("invalid frozen expansion read callback".into());
    };
    let [stored, result] = signature.as_slice() else {
        return Err("invalid frozen expansion read signature".into());
    };
    let name = format!(
        "__incan_frozen_expansion_{}{}",
        builder.name,
        builder.helper_site_suffix()
    );
    let owns = *stored == PlanType::String
        || is_nominal_type(stored)
        || is_owned_collection(stored)
        || is_owned_callable(stored);
    let frame = SyntheticFrame {
        locals: vec![
            Local {
                ty: result.clone(),
                span: span.clone(),
            },
            Local {
                ty: stored.clone(),
                span: span.clone(),
            },
        ],
        parameter_count: 1,
        file: builder.file.clone(),
        module_identity: builder.module_identity.clone(),
        unions: std::mem::take(&mut builder.unions),
        intrinsics: std::mem::take(&mut builder.intrinsics),
        name: name.clone(),
        owned: if owns { vec![1] } else { Vec::new() },
    };
    let mut reading = synthetic_builder(builder.program.clone(), frame);
    reading.new_block(span);
    let value = own_frozen_read(&mut reading, place(1, span), span)?;
    finish_return(&mut reading, read_place(value, true, span), span)?;
    builder.unions = std::mem::take(&mut reading.unions);
    adopt_lifted(builder, &mut reading);
    let function = Function::new(
        name.clone(),
        argument_parameters(std::slice::from_ref(stored), span),
        result.clone(),
        reading.locals,
        reading.blocks,
        span.clone(),
    );
    synthesize(builder, function);
    Ok(crate::generator_expressions::step_pointer(
        builder,
        &name,
        signature.clone(),
        span,
    ))
}

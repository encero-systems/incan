//! Preserve contextual numeric conversions at iterator callback boundaries.

use crate::builtin_calls::coerce_numeric_operand;
use crate::closure_lifting::{adopt_lifted, argument_parameters, synthesize};
use crate::closures::{callable_signature, closure_constructor};
use crate::frame::{Builder, read_place, temporary, terminate_call, value_type};
use crate::numerics::numeric_carrier;
use crate::plan_indices::plan_index;
use crate::statements::{finish_return, owns_resources};
use crate::string_input::{SyntheticFrame, synthetic_builder};
use incan_mir_plan_native::{
    CalleeKind, Function, Local, Operand, Place, PlanType, Projection, SourceSpan, TerminatorKind, place,
};

/// Keep an exact callback unchanged. A numeric conversion gets one forwarding item, and only a held callback needs an
/// environment; each invocation borrows that environment rather than cloning it.
pub(crate) fn normalize(
    builder: &mut Builder,
    value: Operand,
    wanted: &[PlanType],
    span: &SourceSpan,
) -> Result<Operand, String> {
    let source = value_type(builder, &value)?;
    let actual = callable_signature(&source)?;
    if actual == wanted {
        return Ok(value);
    }
    if let Some(adapted) = crate::callable_presence_adapters::adapt(builder, value.clone(), wanted, false, span)? {
        return Ok(adapted);
    }
    if actual.len() != wanted.len()
        || !actual
            .iter()
            .zip(wanted)
            .all(|(from, to)| from == to || numeric_carrier(from) && numeric_carrier(to))
    {
        return Err("unsupported Body IR iterator callback conversion outside numeric inputs and outputs".into());
    }
    let name = format!(
        "__incan_iterator_callback_{}{}",
        builder.name,
        builder.helper_site_suffix()
    );
    let item = match &source {
        PlanType::FunctionItem(item, _) => Some(item.as_str()),
        _ => None,
    };
    let function = forwarder(builder, &name, &source, item, &actual, wanted, span)?;
    synthesize(builder, function);
    if item.is_some() {
        return Ok(crate::generator_expressions::step_pointer(
            builder,
            &name,
            wanted.to_vec(),
            span,
        ));
    }
    let constructor = closure_constructor(
        &format!("{name}_new"),
        &name,
        std::slice::from_ref(&source),
        wanted,
        false,
        span,
        false,
        false,
        false,
    );
    let output = temporary(builder, constructor.return_type.clone(), span);
    let callee = constructor.name.clone();
    synthesize(builder, constructor);
    terminate_call(builder, CalleeKind::Planned(callee), vec![value], output.clone(), span);
    builder.owned.push(output.local);
    Ok(read_place(output, true, span))
}

/// Build the ordinary call and numeric boundary operations without copying enclosing locals or immutable inventories.
fn forwarder(
    builder: &mut Builder,
    name: &str,
    source: &PlanType,
    item: Option<&str>,
    actual: &[PlanType],
    wanted: &[PlanType],
    span: &SourceSpan,
) -> Result<Function, String> {
    // ---- Signature and owned inputs ----
    let (result, inputs) = wanted.split_last().ok_or("iterator callback has no result")?;
    let (actual_result, actual_inputs) = actual.split_last().ok_or("iterator callback has no original result")?;
    let borrowed = matches!(source, PlanType::Closure(_));
    let capture = if borrowed {
        PlanType::ScalarRef(vec![source.clone()])
    } else {
        source.clone()
    };
    let arguments: Vec<_> = item
        .is_none()
        .then_some(capture)
        .into_iter()
        .chain(inputs.iter().cloned())
        .collect();
    let mut locals = vec![Local {
        ty: result.clone(),
        span: span.clone(),
    }];
    locals.extend(arguments.iter().cloned().map(|ty| Local { ty, span: span.clone() }));
    let offset = usize::from(item.is_none());
    let owned = inputs
        .iter()
        .enumerate()
        .filter(|(_, ty)| owns_resources(ty))
        .map(|(index, _)| plan_index(index + offset + 1))
        .collect();
    let declaration = item.and_then(|name| crate::function_items::item_declaration(builder, name, actual, span));
    let frame = SyntheticFrame {
        locals,
        parameter_count: plan_index(arguments.len()),
        file: builder.file.clone(),
        module_identity: builder.module_identity.clone(),
        unions: std::mem::take(&mut builder.unions),
        intrinsics: std::mem::take(&mut builder.intrinsics),
        name: name.to_owned(),
        owned,
    };
    let mut forwarding = synthetic_builder(builder.program.clone(), frame);
    forwarding.new_block(span);
    // ---- One ordinary call with explicit numeric conversions ----
    let mut operands = Vec::with_capacity(inputs.len());
    for (index, (input, required)) in inputs.iter().zip(actual_inputs).enumerate() {
        let value = read_place(place(plan_index(index + offset + 1), span), owns_resources(input), span);
        operands.push(coerce_numeric_operand(&mut forwarding, value, required, span)?);
    }
    let output = temporary(&mut forwarding, actual_result.clone(), span);
    if let Some(item) = item {
        let callee = crate::function_items::item_callee(&mut forwarding, item, declaration, span)?;
        terminate_call(&mut forwarding, callee, operands, output.clone(), span);
    } else if matches!(source, PlanType::FunctionPointer(_)) {
        terminate_call(
            &mut forwarding,
            CalleeKind::Value(read_place(place(1, span), false, span)),
            operands,
            output.clone(),
            span,
        );
    } else {
        let callable = if borrowed {
            Place {
                local: 1,
                projection: Projection::Deref(source.clone()),
                span: span.clone(),
            }
        } else {
            place(1, span)
        };
        crate::callable_values::call_closure(&mut forwarding, callable, actual, operands, output.clone(), span)?;
    }
    if *actual_result == PlanType::Never {
        forwarding.finish(TerminatorKind::Unreachable, span);
    } else {
        finish_return(
            &mut forwarding,
            read_place(output, owns_resources(actual_result), span),
            span,
        )?;
    }
    // ---- Return and restore the shared layout inventories ----
    builder.unions = std::mem::take(&mut forwarding.unions);
    adopt_lifted(builder, &mut forwarding);
    Ok(Function::new(
        name.to_owned(),
        argument_parameters(&arguments, span),
        result.clone(),
        forwarding.locals,
        forwarding.blocks,
        span.clone(),
    ))
}

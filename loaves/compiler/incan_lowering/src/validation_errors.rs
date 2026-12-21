//! Plan construction and borrowed observation of the checked builtin validation error carrier.

use incan_mir_plan_native::{CalleeKind, Operand, Place, PlanType, RvalueKind, SourceSpan, assign as plan_assign};
use incan_semantics_core::body_ir::{ArgumentElement, Place as SourcePlace};

use internal_models_native::namespace_operation_sites::OperationInput;

use crate::builtin_calls::fixed_arguments;
use crate::callable_calls::lower_callable_result;
use crate::calls::declared_call::emit_claimed_external;
use crate::checked_values::scalar_place;
use crate::frame::{Builder, place_type, read_place, temporary};
use crate::frame_runtime::FrameRuntimeCall;
use crate::sequence_builtins::argument_type;

/// Use checked owned String arguments and the runtime constructor declared at this operation, retaining normal and
/// unwind ownership. A frame lowered without an issued table keeps the fixed constructor.
pub fn lower_validation_error(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    coded: bool,
    span: &SourceSpan,
) -> Result<(), String> {
    let count = if coded { 2 } else { 1 };
    if arguments.len() != count {
        return Err("invalid Body IR validation error constructor arity".into());
    }
    for index in 0..count {
        if argument_type(builder, arguments, index, span)? != PlanType::String {
            return Err("unsupported Body IR validation error constructor input".into());
        }
    }
    let Some(place) = destination else {
        return Err("unsupported Body IR validation error constructor without destination".into());
    };
    let output = scalar_place(builder, place, span)?;
    if place_type(&builder.locals, &output) != PlanType::ValidationError {
        return Err("unsupported Body IR validation error constructor destination".into());
    }
    if builder.operation_cursor.is_some() {
        let claim = builder.require_operation(OperationInput::Primary)?;
        let operands = fixed_arguments(builder, arguments, span)?;
        return emit_claimed_external(builder, &claim, operands, output, span);
    }
    let runtime = FrameRuntimeCall::ValidationError { coded };
    let operands = fixed_arguments(builder, arguments, span)?;
    builder.externals.push(runtime.declare(span));
    lower_callable_result(
        builder,
        CalleeKind::External(runtime.path().into()),
        operands,
        output,
        PlanType::ValidationError,
        span,
    )
}

/// Borrow an owned native validation error or preserve its existing shared reference without cloning its payload.
pub fn validation_error_reference(builder: &mut Builder, source: Place, span: &SourceSpan) -> Result<Operand, String> {
    let reference = match place_type(&builder.locals, &source) {
        PlanType::ValidationError => {
            let reference = temporary(builder, PlanType::ValidationErrorRef, span);
            builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(source), span));
            reference
        }
        PlanType::ValidationErrorRef => source,
        _ => return Err("unsupported Body IR validation error display source".into()),
    };
    Ok(read_place(reference, false, span))
}

/// Borrow dependency-owned Display without consuming either a local error or an active Result payload.
pub fn display_validation_error(builder: &mut Builder, source: Place, span: &SourceSpan) -> Result<Place, String> {
    let reference = validation_error_reference(builder, source, span)?;
    let output = temporary(builder, PlanType::String, span);
    FrameRuntimeCall::FormatValidationError.emit(builder, vec![reference], output.clone(), span)?;
    Ok(output)
}

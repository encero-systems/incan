//! Execute retained numeric-newtype item projections and post-exhaustion hook-result extraction.

use incan_mir_plan_native::{BinaryOp, ExternalFunction, PlanType, RvalueKind, SourceSpan, assign as plan_assign};
use incan_semantics_core::body_ir::{ArgumentElement, Place as SourcePlace};

use crate::builtin_calls::fixed_arguments;
use crate::checked_values::scalar_place;
use crate::frame::{Builder, place_type};
use crate::sequence_builtins::argument_type;

pub(crate) const ADD_NEWTYPE_SUM: &str = "incan_native_runtime::add_newtype_sum";

/// Declare the overflow-checking integer addition used by a checked newtype sum.
pub(crate) fn int_sum_declaration(span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        loan_contract: Default::default(),
        path: ADD_NEWTYPE_SUM.into(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::Int, PlanType::Int],
        return_type: PlanType::Int,
        span: span.clone(),
    }
}

/// Add already projected integer or float payloads through the selected primitive operation.
pub fn lower_newtype_sum_add(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 2 {
        return Err("unsupported Body IR NewtypeSumAdd arity".into());
    }
    let Some(place) = destination else {
        return Err("unsupported Body IR newtype sum addition without a destination".into());
    };
    let output = scalar_place(builder, place, span)?;
    let numeric = place_type(&builder.locals, &output);
    for index in 0..2 {
        if argument_type(builder, arguments, index, span)? != numeric {
            return Err("unsupported Body IR newtype sum addition operand".into());
        }
    }
    let operands = fixed_arguments(builder, arguments, span)?;
    match numeric {
        PlanType::Int => {
            builder
                .claim_declared(int_sum_declaration(span), span)?
                .emit(builder, operands, output, span)?;
            Ok(())
        }
        PlanType::Float => {
            let mut operands = operands.into_iter();
            let (Some(left), Some(right)) = (operands.next(), operands.next()) else {
                return Err("unsupported Body IR NewtypeSumAdd arity".into());
            };
            builder.emit(plan_assign(
                output,
                RvalueKind::Binary(BinaryOp::Add, left, right),
                span,
            ));
            Ok(())
        }
        _ => Err("unsupported Body IR newtype sum accumulator type".into()),
    }
}

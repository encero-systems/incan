//! Lower checked condition and carrier-pattern assertions through the legacy assertion runtime contracts.

use incan_lang::errors::ErrorKind;
use incan_lang::lang::errors::as_str as runtime_error_name;
use incan_mir_plan_native::{Carrier, ExternalFunction, PlanType, SourceSpan, TerminatorKind, assign as plan_assign};
use incan_semantics_core::body_ir::{AssertionKind, Constant as SourceConstant, Operand as SourceOperand, Pattern};
use internal_models_native::namespace_operation_sites::OperationInput;

use crate::checked_values::{scalar_operand, scalar_place};
use crate::closures::function_assignment;
use crate::formatting::display_at_input_with;
use crate::frame::{Builder, place_type, read_place, temporary, value_type};
use crate::frame_runtime::FrameRuntimeCall;
use crate::matches::bind_enum_payload;
use crate::options::{carrier_layout, intrinsic_pattern, intrinsic_variant, variant_condition};
use crate::patterns::has_refutable_payload;
use crate::text_plan::owned_literal;

/// Each checked carrier discriminator selects a default failure and its explicit-message counterpart.
const PATTERN_FAILURES: &[(Carrier, i64, [&str; 2])] = &[
    (
        Carrier::Option,
        0,
        [
            "incan_native_runtime::unexpected_some",
            "incan_native_runtime::unexpected_some_with",
        ],
    ),
    (
        Carrier::Option,
        1,
        [
            "incan_native_runtime::missing_some",
            "incan_native_runtime::missing_some_with",
        ],
    ),
    (
        Carrier::Result,
        0,
        [
            "incan_native_runtime::missing_ok",
            "incan_native_runtime::missing_ok_with",
        ],
    ),
    (
        Carrier::Result,
        1,
        [
            "incan_native_runtime::missing_err",
            "incan_native_runtime::missing_err_with",
        ],
    ),
];

const ASSERT_RAISES_DEFERRED: &str = "incan_native_runtime::assert_raises_deferred";

/// Select the failure ABI and whether the assertion materializes owned text before it calls that ABI.
pub(crate) fn checked_failure_runtime(
    kind: &AssertionKind,
    message: Option<&SourceOperand>,
) -> Option<(&'static str, bool)> {
    let with_message = match message {
        None => false,
        Some(SourceOperand::Constant(SourceConstant::Str(_))) => true,
        Some(_) => return None,
    };
    match kind {
        AssertionKind::Pattern {
            scrutinee: SourceOperand::Place(_),
            pattern,
        } if !has_refutable_payload(pattern) => {
            let (carrier, slot, _) = intrinsic_variant(pattern)?;
            let path = pattern_failure(&carrier, slot, with_message)?;
            Some((path, with_message))
        }
        AssertionKind::Raises { .. } => Some((ASSERT_RAISES_DEFERRED, true)),
        _ => None,
    }
}

/// Declare one exact assertion failure ABI shared by preparation and native emission.
pub(crate) fn assertion_runtime_declaration(path: &str, span: &SourceSpan) -> Option<ExternalFunction> {
    let parameters = if path == ASSERT_RAISES_DEFERRED {
        vec![
            PlanType::FunctionPointer(vec![PlanType::Unit]),
            PlanType::String,
            PlanType::String,
        ]
    } else {
        let (_, _, paths) = PATTERN_FAILURES.iter().find(|(_, _, paths)| paths.contains(&path))?;
        if paths[0] == path {
            Vec::new()
        } else {
            vec![PlanType::String]
        }
    };
    Some(ExternalFunction {
        path: path.into(),
        type_arguments: Vec::new(),
        parameters,
        return_type: PlanType::Unit,
        span: span.clone(),
    })
}

/// Branch before materializing failure text, or invoke a retained unit callable inside the unwind boundary.
pub fn lower_assertion(
    builder: &mut Builder,
    kind: &AssertionKind,
    message: Option<&SourceOperand>,
    span: &SourceSpan,
) -> Result<(), String> {
    let operand = match kind {
        AssertionKind::Condition { cond } => {
            builder.at_scalar_input(OperationInput::WrittenArgument(0), cond, |builder| {
                scalar_operand(builder, cond, span)
            })?
        }
        AssertionKind::Pattern { scrutinee, pattern } => {
            return lower_pattern_assertion(builder, scrutinee, pattern, message, span);
        }
        AssertionKind::Raises { call, expected_error } => {
            return lower_raises_assertion(builder, call, *expected_error, message, span);
        }
    };
    // Body IR's lazy-message failure block ends in `assert false`; it has no success edge or owner merge.
    if let AssertionKind::Condition {
        cond: SourceOperand::Constant(SourceConstant::Bool(flag)),
    } = kind
    {
        if *flag {
            return Ok(());
        }
        return lower_failure(builder, message, span);
    }
    let failed = builder.new_block(span);
    let passed = builder.new_block(span);
    let incoming = builder.owned.clone();
    builder.finish(TerminatorKind::SwitchBool(operand, failed, passed), span);
    builder.select(failed);
    lower_failure(builder, message, span)?;
    builder.select(passed);
    builder.owned = incoming;
    Ok(())
}

/// Transfer the failure payload to the unwinding runtime and close the unreachable normal continuation.
fn lower_failure(builder: &mut Builder, message: Option<&SourceOperand>, span: &SourceSpan) -> Result<(), String> {
    let reserve = |builder: &mut Builder| {
        temporary(builder, PlanType::String, span);
    };
    let text = match message {
        Some(value) => display_at_input_with(builder, value, OperationInput::WrittenArgument(1), span, reserve)?,
        None => {
            reserve(builder);
            owned_literal(builder, "", span)?
        }
    };
    let destination = temporary(builder, PlanType::Unit, span);
    FrameRuntimeCall::AssertFailure.emit(builder, vec![read_place(text, true, span)], destination, span)?;
    builder.finish(TerminatorKind::Unreachable, span);
    Ok(())
}

/// Test one `Some`, `None`, `Ok` or `Err` carrier pattern as legacy's inlined std.testing helper does.
///
/// Legacy evaluates an explicit message only on the failing path, while Body IR evaluates it before the assertion, so
/// only a literal message, which has no effects to reorder, is admitted. A mismatch fails through the same std.testing
/// helper; a match binds the payload for later statements.
fn lower_pattern_assertion(
    builder: &mut Builder,
    scrutinee: &SourceOperand,
    pattern: &Pattern,
    message: Option<&SourceOperand>,
    span: &SourceSpan,
) -> Result<(), String> {
    let SourceOperand::Place(read) = scrutinee else {
        return Err("unsupported Body IR nonplace pattern Assert scrutinee".into());
    };
    let source = scalar_place(builder, &read.place, span)?;
    let text = match message {
        Some(SourceOperand::Constant(SourceConstant::Str(value))) => Some(value.clone()),
        Some(_) => return Err("unsupported Body IR computed pattern Assert message".into()),
        None => None,
    };
    let (_, declaration) = carrier_layout(builder, &place_type(&builder.locals, &source))?;
    // A literal or nested payload would need its own tests; the assertion compares only the variant.
    if has_refutable_payload(pattern) {
        return Err("unsupported Body IR nested pattern Assert".into());
    }
    let slot = intrinsic_pattern(&declaration, pattern)?;
    if slot < 0 {
        return Err("unsupported Body IR wildcard pattern Assert".into());
    }
    let condition = variant_condition(builder, &source, slot, span);
    let failed = builder.new_block(span);
    let passed = builder.new_block(span);
    let incoming = builder.owned.clone();
    builder.finish(TerminatorKind::SwitchBool(condition, failed, passed), span);
    builder.select(failed);
    let path = pattern_failure(&declaration.carrier, slot, text.is_some())
        .ok_or("unsupported Body IR carrier assertion failure")?;
    let failure = assertion_runtime_declaration(path, span).ok_or("missing Body IR carrier assertion ABI")?;
    let destination = temporary(builder, PlanType::Unit, span);
    let mut arguments = Vec::new();
    if let Some(text) = text {
        arguments.push(read_place(owned_literal(builder, &text, span)?, true, span));
    }
    builder
        .claim_declared(failure, span)?
        .emit(builder, arguments, destination, span)?;
    builder.finish(TerminatorKind::Unreachable, span);
    builder.select(passed);
    builder.owned = incoming;
    bind_enum_payload(builder, &source, slot, pattern, span)
}

/// Select the failure for the exact checked carrier discriminator and message shape.
fn pattern_failure(carrier: &Carrier, slot: i64, with_message: bool) -> Option<&'static str> {
    PATTERN_FAILURES
        .iter()
        .find(|(candidate, variant, _)| candidate == carrier && *variant == slot)
        .map(|(_, _, paths)| paths[usize::from(with_message)])
}

/// Reify a checked zero-argument unit function and retain only effect-free literal messages.
fn lower_raises_assertion(
    builder: &mut Builder,
    call: &SourceOperand,
    expected: ErrorKind,
    message: Option<&SourceOperand>,
    span: &SourceSpan,
) -> Result<(), String> {
    let text = match message {
        Some(SourceOperand::Constant(SourceConstant::Str(value))) => value.clone(),
        Some(_) => return Err("unsupported Body IR computed raises Assert message".into()),
        None => String::new(),
    };
    let operand = scalar_operand(builder, call, span)?;
    let pointer_type = PlanType::FunctionPointer(vec![PlanType::Unit]);
    let source_type = value_type(builder, &operand)?;
    match &source_type {
        PlanType::FunctionItem(_, signature) | PlanType::FunctionPointer(signature) => {
            if *signature != [PlanType::Unit] {
                return Err("unsupported Body IR raises Assert callable outside zero-argument unit functions".into());
            }
        }
        _ => return Err("unsupported Body IR raises Assert without a deferred function".into()),
    }
    let context = format!("raises Assert callable in {}", builder.name);
    let (ty, operation) = function_assignment(&pointer_type, &source_type, operand, true, &context)?;
    let pointer = temporary(builder, ty, span);
    builder.emit(plan_assign(pointer.clone(), operation, span));
    let error_name = owned_literal(builder, runtime_error_name(expected), span)?;
    let failure_message = owned_literal(builder, &text, span)?;
    let destination = temporary(builder, PlanType::Unit, span);
    let failure =
        assertion_runtime_declaration(ASSERT_RAISES_DEFERRED, span).ok_or("missing Body IR deferred assertion ABI")?;
    builder
        .claim_declared(failure, span)?
        .emit(
            builder,
            vec![
                read_place(pointer, false, span),
                read_place(error_name, true, span),
                read_place(failure_message, true, span),
            ],
            destination,
            span,
        )?;
    Ok(())
}

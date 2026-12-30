//! Lower checked condition and carrier-pattern assertions through the legacy assertion runtime contracts.

use incan_lang::errors::ErrorKind;
use incan_lang::lang::errors::as_str as runtime_error_name;
use incan_mir_plan_native::{CalleeKind, Carrier, ExternalFunction, Operand, PlanType, SourceSpan, TerminatorKind};
use incan_semantics_core::body_ir::{
    AssertionKind, BodyIrModule, Constant as SourceConstant, Operand as SourceOperand, Pattern,
    Statement as SourceStatement, StatementKind as SourceStatementKind,
};

use crate::checked_values::{scalar_operand, scalar_place};
use crate::closures::callable_signature;
use crate::formatting::display_operand;
use crate::frame::{Builder, place_type, read_place, temporary, value_type};
use crate::frame_runtime::FrameRuntimeCall;
use crate::matches::bind_enum_payload;
use crate::options::{carrier_layout, intrinsic_pattern, variant_condition};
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

/// Declare one exact assertion failure ABI shared by preparation and native emission.
pub(crate) fn assertion_runtime_declaration(path: &str, span: &SourceSpan) -> Option<ExternalFunction> {
    let (_, _, paths) = PATTERN_FAILURES.iter().find(|(_, _, paths)| paths.contains(&path))?;
    let parameters = if paths[0] == path {
        Vec::new()
    } else {
        vec![PlanType::String]
    };
    Some(ExternalFunction {
        loan_contract: Default::default(),
        path: path.into(),
        type_arguments: Vec::new(),
        parameters,
        return_type: PlanType::Unit,
        span: span.clone(),
    })
}

/// Branch before materializing failure text, or invoke the retained checked call inside the unwind boundary.
pub fn lower_assertion(
    builder: &mut Builder,
    kind: &AssertionKind,
    message: Option<&SourceOperand>,
    span: &SourceSpan,
) -> Result<(), String> {
    let operand = match kind {
        AssertionKind::Condition { cond } => scalar_operand(builder, cond, span)?,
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
    temporary(builder, PlanType::String, span);
    let text = match message {
        Some(value) => display_operand(builder, value, span)?,
        None => owned_literal(builder, "", span)?,
    };
    let destination = temporary(builder, PlanType::Unit, span);
    FrameRuntimeCall::AssertFailure.emit(builder, vec![read_place(text, true, span)], destination, span)?;
    builder.finish(TerminatorKind::Unreachable, span);
    Ok(())
}

/// Test one `Some`, `None`, `Ok` or `Err` carrier pattern as legacy's inlined std.testing helper does.
///
/// Body IR already branches around computed pattern messages before this consumer, leaving only a literal override
/// or no override here. A mismatch fails through the standard testing contract; a match binds the payload for later
/// statements.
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

/// Prepare one synchronous zero-input callback without running its body or any argument expression.
fn raises_callback(
    builder: &mut Builder,
    call: &SourceOperand,
    span: &SourceSpan,
) -> Result<(Operand, PlanType), String> {
    let mut block = scalar_operand(builder, call, span)?;
    let mut signature = callable_signature(&value_type(builder, &block)?)?;
    if signature.len() != 1 {
        block = crate::callable_presence_adapters::adapt(builder, block, &[PlanType::Unit], false, span)?
            .ok_or("invalid Body IR raises callable without zero-argument view")?;
        signature = vec![PlanType::Unit];
    }
    let block = assertion_callback_value(builder, block, signature.clone(), span)?;
    let returned = signature
        .pop()
        .ok_or("invalid Body IR raises callable without a result")?;
    Ok((block, returned))
}

/// Invoke the checked expression inside the panic boundary. Helper messages have already followed ordinary
/// argument evaluation; synthetic language-message frames use the separately ordered failure path below.
fn lower_raises_assertion(
    builder: &mut Builder,
    call: &SourceOperand,
    expected: ErrorKind,
    message: Option<&SourceOperand>,
    span: &SourceSpan,
) -> Result<(), String> {
    let (block, returned) = raises_callback(builder, call, span)?;
    let block_type = value_type(builder, &block)?;
    let error = read_place(owned_literal(builder, runtime_error_name(expected), span)?, true, span);
    let message = if let Some(message) = message {
        let value = scalar_operand(builder, message, span)?;
        crate::carrier_operands::element_plan_operand(builder, value, &PlanType::String, span)?
    } else {
        read_place(owned_literal(builder, "", span)?, true, span)
    };
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path: "incan_native_runtime::assert_raises_value".into(),
        type_arguments: vec![block_type.clone(), returned],
        parameters: vec![block_type, PlanType::String, PlanType::String],
        return_type: PlanType::Unit,
        span: span.clone(),
    };
    let destination = temporary(builder, PlanType::Unit, span);
    builder
        .claim_declared(declaration, span)?
        .emit(builder, vec![block, error, message], destination, span)
}

/// Complete the asserted call and release its environment before creating the failure message's loans. Pairing
/// borrows the existing adjacent Body IR statements; it adds no persisted fact or copied frame. The failure branch
/// cannot return, so only the successful branch restores the incoming owner state.
pub(crate) fn lower_deferred_message(
    module: &BodyIrModule,
    builder: &mut Builder,
    assertion: &SourceStatement,
    message_frame: &SourceStatement,
    index: usize,
) -> Result<(), String> {
    let SourceStatementKind::Assert {
        kind: AssertionKind::Raises { call, expected_error },
        message: Some(SourceOperand::Place(message)),
        ..
    } = &assertion.kind
    else {
        return Err("invalid Body IR deferred raises message consumer".into());
    };
    let span = builder
        .anchor
        .clone()
        .unwrap_or_else(|| crate::checked_values::builder_location(builder, &assertion.span));
    let failure = raises_outcome(builder, call, *expected_error, &span)?;
    let matched = crate::options::variant_condition(builder, &failure, 0, &span);
    let failed = builder.new_block(&span);
    let passed = builder.new_block(&span);
    let incoming = builder.owned.clone();
    let failure_local = failure.local;
    // An absent failure means the expected error was raised; the false target runs only on a mismatch.
    builder.finish(TerminatorKind::SwitchBool(matched, failed, passed), &span);
    builder.select(failed);
    let failure_text = crate::frame::variant_payload_place(&failure, 1, 0, PlanType::String, &span)?;
    let message_value = evaluate_message_frame(module, builder, message_frame, message, index, &span)?;
    let finish = ExternalFunction {
        loan_contract: Default::default(),
        path: "incan_native_runtime::finish_raises_failure".into(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::String, PlanType::String],
        return_type: PlanType::Unit,
        span: span.clone(),
    };
    let output = temporary(builder, PlanType::Unit, &span);
    crate::frame::forget_owned(builder, failure.local);
    builder.claim_declared(finish, &span)?.emit(
        builder,
        vec![
            read_place(failure_text, true, &span),
            read_place(message_value, true, &span),
        ],
        output,
        &span,
    )?;
    builder.finish(TerminatorKind::Unreachable, &span);
    builder.select(passed);
    builder.owned = incoming;
    crate::frame::drop_owned(builder, failure_local, &span);
    Ok(())
}

/// Catch one invocation and materialize Some(default failure) only when its category does not match.
fn raises_outcome(
    builder: &mut Builder,
    call: &SourceOperand,
    expected_error: ErrorKind,
    span: &SourceSpan,
) -> Result<incan_mir_plan_native::Place, String> {
    let (block, returned) = raises_callback(builder, call, span)?;
    let block_type = value_type(builder, &block)?;
    let error = read_place(
        owned_literal(builder, runtime_error_name(expected_error), span)?,
        true,
        span,
    );
    let result = crate::layout_types::native_source_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &builder.unions,
        &crate::assertion_messages::failure_type(),
        &builder.intrinsics,
        &builder.file,
    )?;
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path: "incan_native_runtime::raises_failure".into(),
        type_arguments: vec![block_type.clone(), returned],
        parameters: vec![block_type, PlanType::String],
        return_type: result.clone(),
        span: span.clone(),
    };
    let failure = temporary(builder, result, span);
    builder
        .claim_declared(declaration, span)?
        .emit_result(builder, vec![block, error], failure.clone(), span)?;
    Ok(failure)
}

/// Construct and invoke only the failure message's frame, after the asserted callback has released all its captures.
fn evaluate_message_frame(
    module: &BodyIrModule,
    builder: &mut Builder,
    message_frame: &SourceStatement,
    message: &incan_semantics_core::body_ir::PlaceOperand,
    index: usize,
    span: &SourceSpan,
) -> Result<incan_mir_plan_native::Place, String> {
    let SourceStatementKind::Assign { place, rvalue } = &message_frame.kind else {
        return Err("invalid Body IR deferred raises message producer".into());
    };
    builder.at_helper_site(crate::helper_sites::HelperSite::Statement(index - 1), |builder| {
        crate::assignments::lower_assignment(module, builder, place, rvalue, span)
    })?;
    let callable = scalar_place(builder, &message.place, span)?;
    let message_value = temporary(builder, PlanType::String, span);
    match place_type(&builder.locals, &callable) {
        PlanType::ClosureOnce(_) | PlanType::NativeClosureOnce(..) | PlanType::BorrowingClosureOnce(_) => {
            crate::callable_values::call_closure_once(
                builder,
                callable,
                &[PlanType::String],
                Vec::new(),
                message_value.clone(),
                span,
            )?;
        }
        _ => {
            let callback = scalar_operand(builder, &SourceOperand::Place(message.clone()), span)?;
            crate::callable_calls::lower_callable_result(
                builder,
                CalleeKind::Value(callback),
                Vec::new(),
                message_value.clone(),
                PlanType::String,
                span,
            )?;
        }
    }
    Ok(message_value)
}

/// Reify a named item once while preserving a closure object's exact scoped or owning representation.
fn assertion_callback_value(
    builder: &mut Builder,
    value: Operand,
    signature: Vec<PlanType>,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if matches!(value_type(builder, &value)?, PlanType::FunctionItem(..)) {
        crate::generator_adapters::adapter_callable(builder, value, signature, span)
    } else {
        Ok(value)
    }
}

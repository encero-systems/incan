//! Select runtime facades directly from checked executable operations.

use incan_lang::lang::builtins::BuiltinFnId;
use incan_lang::lang::surface::float_methods::FloatMethodId;
use incan_mir_plan_native::PlanType;
use incan_semantics_core::body_ir::{
    ArgumentElement, Body, CallableTarget, Callee as CheckedCallee, Constant, HelperOp, Operand, TypedNumericConstant,
};
use incan_semantics_core::{IncanPrimitiveType, IncanType};
use internal_models_native::namespace_operation_sites::OperationInput;

use crate::frame_runtime::{
    CALLABLE_NAME, FrameRuntimeCall, MAKE_CODED_VALIDATION_ERROR, MAKE_VALIDATION_ERROR, PRINTLN_TEXT, ScalarFormatter,
    VALIDATE_NEWTYPE_CONSTRAINT, VALIDATE_RANGE,
};
use crate::numerics::numeric_type;
use crate::operand_borrows::TextBorrowConversion;
use crate::plan_indices::plan_index;
use crate::strings::CheckedTextHelper;
use crate::text_primitives::{checked_text_primitives, codec_text_start};
use crate::types::primitive_type;

/// Select runtime calls from the checked operation and its scalar formatting inputs in execution order.
pub(crate) fn visit_checked_call_facades(
    body: &Body,
    callee: &CheckedCallee,
    arguments: &[ArgumentElement],
    mut emit: impl FnMut(&'static str, Option<OperationInput>),
) {
    if visit_scalar_builtin(body, callee, arguments, &mut emit) {
        return;
    }
    let mut retain = |path| emit(path, None);
    if let Some(operation) = fixed_builtin_call(callee, arguments) {
        retain(operation.path());
        return;
    }
    if let Some(helper) = CheckedTextHelper::for_call(callee, arguments) {
        for value in arguments
            .iter()
            .take(helper.arity())
            .filter_map(ArgumentElement::as_one)
        {
            visit_text_borrow_facade(body, value, &mut retain);
        }
        retain(helper.path());
        return;
    }
    if crate::frame_text_reads::is_checked_slice(callee, arguments) {
        if let Some(value) = arguments[0].as_one() {
            visit_text_borrow_facade(body, value, &mut retain);
        }
        retain(crate::frame_text_reads::STRING_SLICE_BOUNDS);
        return;
    }
    let calls = checked_call_facades(callee, arguments);
    if calls == [PRINTLN_TEXT] {
        for (position, argument) in arguments.iter().enumerate() {
            if let Some(value) = argument.as_one() {
                visit_display_at(body, value, OperationInput::WrittenArgument(position), &mut emit);
            }
        }
        emit(PRINTLN_TEXT, None);
        return;
    }
    if let Some(start) = codec_text_start(calls) {
        for value in arguments.iter().skip(start).filter_map(ArgumentElement::as_one) {
            visit_text_borrow_facade(body, value, &mut retain);
        }
    }
    // A positioned call takes owned text, so each literal argument is first copied into its own allocation.
    if calls
        .iter()
        .any(|&path| FrameRuntimeCall::positioned_call(path).is_some())
        && arguments
            .iter()
            .any(|argument| matches!(argument.as_one(), Some(Operand::Constant(Constant::Str(_)))))
    {
        retain(FrameRuntimeCall::CloneTextSlice.path());
    }
    for &path in calls {
        let position = FrameRuntimeCall::positioned_call(path).map(|_| OperationInput::Primary);
        emit(path, position);
    }
}

/// Select fixed native ABIs from the exact checker-selected builtin and its accepted argument shape.
fn fixed_builtin_call(callee: &CheckedCallee, arguments: &[ArgumentElement]) -> Option<FrameRuntimeCall> {
    let operation = match (callee, arguments.len()) {
        (CheckedCallee::Function(CallableTarget::Named(target)), 1..=3)
            if target.builtin == Some(BuiltinFnId::Range) && target.type_args.is_empty() =>
        {
            FrameRuntimeCall::ConstructRange
        }
        (CheckedCallee::Method(target), 1)
            if target.has_valid_builtin_selection() && target.builtin_float() == Some(FloatMethodId::Sqrt) =>
        {
            FrameRuntimeCall::SquareRoot
        }
        _ => return None,
    };
    arguments
        .iter()
        .all(|argument| argument.as_one().is_some())
        .then_some(operation)
}

/// Project the monomorphic scalar builtin and any text materialization it performs for checked direct inputs.
fn visit_scalar_builtin(
    body: &Body,
    callee: &CheckedCallee,
    arguments: &[ArgumentElement],
    emit: &mut impl FnMut(&'static str, Option<OperationInput>),
) -> bool {
    let CheckedCallee::Function(CallableTarget::Named(target)) = callee else {
        return false;
    };
    let Some(builtin) = target.builtin else { return false };
    if !matches!(
        builtin,
        BuiltinFnId::Str | BuiltinFnId::Abs | BuiltinFnId::Bool | BuiltinFnId::Int | BuiltinFnId::Float
    ) {
        return false;
    }
    if builtin == BuiltinFnId::Str {
        match arguments {
            [] => emit(FrameRuntimeCall::CloneTextSlice.path(), None),
            [value] => {
                if let Some(value) = value.as_one() {
                    visit_display_at(body, value, OperationInput::WrittenArgument(0), emit);
                }
            }
            _ => {}
        }
        return true;
    }
    let retain = &mut |path| emit(path, None);
    if let [argument] = arguments
        && let Some(value) = argument.as_one()
    {
        let literal = matches!(value, Operand::Constant(Constant::Str(_)));
        let frozen_literal = matches!(value, Operand::Constant(Constant::FrozenStr(_)));
        let ty = scalar_builtin_input_type(body, value);
        let lends_text = literal || matches!(ty, Some(PlanType::String | PlanType::StringRef | PlanType::FrozenStr));
        if lends_text && !frozen_literal {
            if let Some(operation) = crate::builtins::ScalarBuiltin::select(builtin, &PlanType::StringRef) {
                if builtin == BuiltinFnId::Bool {
                    if literal {
                        retain(FrameRuntimeCall::CloneTextSlice.path());
                    } else if ty == Some(PlanType::FrozenStr) {
                        visit_display_facades(body, value, retain);
                    }
                } else if ty == Some(PlanType::StringRef) {
                    retain(FrameRuntimeCall::CloneText.path());
                } else {
                    visit_display_facades(body, value, retain);
                }
                retain(operation.path());
            }
        } else if let Some(operation) = ty.and_then(|ty| crate::builtins::ScalarBuiltin::select(builtin, &ty)) {
            retain(operation.path());
        }
    }
    true
}

/// Close the direct text loan's storage before choosing a parser or selecting an ordinary scalar builtin.
fn scalar_builtin_input_type(body: &Body, value: &Operand) -> Option<PlanType> {
    let text = IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Str);
    if let Operand::Place(read) = value
        && read.place.projection.is_empty()
        && let Some(local) = read.place.local_id()
        && let Some(declaration) = body.locals.get(local.index())
    {
        if matches!(&declaration.ty, IncanType::Ref(inner) if **inner == text)
            || declaration.ty == text
                && body
                    .params
                    .iter()
                    .any(|parameter| parameter.local == local && parameter.input_access.is_shared())
        {
            return Some(PlanType::StringRef);
        }
    }
    checked_scalar_type(body, value)
}

/// Project the fixed signatures selected by checked statements, including display and assertion effects.
pub(crate) fn visit_checked_statement_facades(
    body: &Body,
    statement: &incan_semantics_core::body_ir::StatementKind,
    polls: &[i64],
    mut emit: impl FnMut(&'static str, Option<OperationInput>),
) {
    use incan_semantics_core::IncanPrimitiveType;
    use incan_semantics_core::body_ir::{
        AssertionKind, FormatPart, FormatStyle, Rvalue, StatementKind, TryErrorRouting,
    };

    if let StatementKind::Assign {
        rvalue: Rvalue::Format(parts),
        ..
    } = statement
    {
        for (position, part) in parts.iter().enumerate() {
            if let FormatPart::Expr {
                operand,
                style: FormatStyle::Display,
            } = part
            {
                visit_display_at(body, operand, OperationInput::FormatPart(position), &mut emit);
            }
        }
        emit(FrameRuntimeCall::FormatText.path(), None);
        return;
    }
    if let StatementKind::Assert {
        kind: AssertionKind::Condition { cond },
        message,
        ..
    } = statement
    {
        if !matches!(cond, Operand::Constant(Constant::Bool(true))) {
            if let Some(message) = message {
                visit_display_at(body, message, OperationInput::WrittenArgument(1), &mut emit);
            } else {
                emit(FrameRuntimeCall::CloneTextSlice.path(), None);
            }
            emit(FrameRuntimeCall::AssertFailure.path(), None);
        }
        return;
    }
    let mut retain = |path| emit(path, None);
    match statement {
        StatementKind::Assign {
            place,
            rvalue: Rvalue::Use(operand),
        } if crate::nominal_frames::whole_slot(place).is_some_and(|slot| {
            polls.contains(&(plan_index(slot) + 1)) && crate::frame_collection_uses::is_text_cursor(body, slot)
        }) =>
        {
            visit_text_borrow_facade(body, operand, &mut retain);
        }
        StatementKind::Assign {
            place,
            rvalue: Rvalue::Use(operand),
        } if place.projection.is_empty()
            && place
                .local_id()
                .and_then(|local| body.locals.get(local.index()))
                .is_some_and(|local| local.ty == IncanType::Primitive(IncanPrimitiveType::Str)) =>
        {
            visit_display_facades(body, operand, &mut retain);
        }
        StatementKind::Return { value: Some(operand) }
            if body.return_type == IncanType::Primitive(IncanPrimitiveType::Str) && body.returned_view.is_none() =>
        {
            visit_display_facades(body, operand, &mut retain);
        }
        StatementKind::TryPropagate {
            error_routing:
                TryErrorRouting::ConversionRequired {
                    source_error_type: IncanType::Primitive(IncanPrimitiveType::FrozenStr),
                    destination_error_type: IncanType::Primitive(IncanPrimitiveType::Str),
                },
            ..
        } => {
            if let Some(formatter) = ScalarFormatter::for_type(&PlanType::FrozenStr) {
                retain(formatter.path());
            }
        }
        StatementKind::Assert { kind, message, .. } => {
            if let Some((path, needs_text)) = crate::assertions::checked_failure_runtime(kind, message.as_ref()) {
                if needs_text {
                    retain(FrameRuntimeCall::CloneTextSlice.path());
                }
                retain(path);
            }
        }
        _ => {}
    }
}

/// Project the conversion of a literal or a direct checked text operand to a native `&String`.
pub(crate) fn visit_text_borrow_facade(body: &Body, value: &Operand, retain: &mut impl FnMut(&'static str)) {
    let storage = match value {
        Operand::Constant(Constant::Str(_) | Constant::FrozenStr(_)) => PlanType::StrRef,
        Operand::Place(read) if read.place.projection.is_empty() && directly_stored_frozen_text(body, &read.place) => {
            PlanType::FrozenStr
        }
        _ => return,
    };
    if let Some(conversion) = TextBorrowConversion::for_storage(&storage) {
        retain(conversion.path());
    }
}

/// A checked whole frozen value has a native frozen carrier unless it is an explicitly lent parameter.
fn directly_stored_frozen_text(body: &Body, place: &incan_semantics_core::body_ir::Place) -> bool {
    let frozen = IncanType::Primitive(IncanPrimitiveType::FrozenStr);
    if let Some(global) = place.global() {
        return global.ty == frozen;
    }
    let Some(local) = place.local_id() else {
        return false;
    };
    body.locals
        .get(local.index())
        .is_some_and(|declaration| declaration.ty == frozen)
        && !body
            .params
            .iter()
            .any(|parameter| parameter.local == local && !parameter.input_access.is_inferred())
}

/// Lend the fixed display ABI when the checked operand proves it without reading projected storage.
fn visit_display_facades(body: &Body, value: &Operand, retain: &mut impl FnMut(&'static str)) {
    match display_facade(body, value) {
        Some(DisplayFacade::Fixed(path)) => retain(path),
        Some(DisplayFacade::Scalar(formatter)) => retain(formatter.path()),
        None => {}
    }
}

/// Position a direct display in the same visit that declares its checked runtime effect.
fn visit_display_at(
    body: &Body,
    value: &Operand,
    input: OperationInput,
    emit: &mut impl FnMut(&'static str, Option<OperationInput>),
) {
    match display_facade(body, value) {
        Some(DisplayFacade::Fixed(path)) => emit(path, Some(input)),
        Some(DisplayFacade::Scalar(formatter)) => emit(formatter.path(), Some(input)),
        None => {}
    }
}

/// The effect already selected by the checked scalar or text input.
enum DisplayFacade {
    Fixed(&'static str),
    Scalar(ScalarFormatter),
}

/// Distinguish scalar display from text materialization while choosing the runtime effect once.
fn display_facade(body: &Body, value: &Operand) -> Option<DisplayFacade> {
    use incan_semantics_core::body_ir::OwnershipFact;
    if let Operand::Constant(constant) = value
        && crate::formatting::literal_text(constant).is_some()
    {
        return Some(DisplayFacade::Fixed(FrameRuntimeCall::CloneTextSlice.path()));
    }
    let ty = scalar_builtin_input_type(body, value)?;
    if ty == PlanType::StringRef
        || ty == PlanType::String
            && matches!(value, Operand::Place(read) if matches!(
                read.fact,
                OwnershipFact::Copy | OwnershipFact::Clone | OwnershipFact::Borrow
            ))
    {
        Some(DisplayFacade::Fixed(FrameRuntimeCall::CloneText.path()))
    } else {
        ScalarFormatter::for_type(&ty).map(DisplayFacade::Scalar)
    }
}

/// Select the facade directly named by a checked operation.
fn checked_call_facades(callee: &CheckedCallee, arguments: &[ArgumentElement]) -> &'static [&'static str] {
    match (callee, arguments.len()) {
        (CheckedCallee::Function(CallableTarget::Named(target)), _)
            if target.builtin == Some(BuiltinFnId::Print)
                && target.type_args.is_empty()
                && arguments.iter().all(|argument| argument.as_one().is_some()) =>
        {
            &[PRINTLN_TEXT]
        }
        (CheckedCallee::Helper(HelperOp::RangeValidate), 3) => &[VALIDATE_RANGE],
        (CheckedCallee::Helper(HelperOp::NewtypeConstraintValidate), 3) => &[VALIDATE_NEWTYPE_CONSTRAINT],
        (CheckedCallee::Helper(HelperOp::CallableName), 1) if arguments[0].as_one().is_some() => &[CALLABLE_NAME],
        (CheckedCallee::Helper(HelperOp::ValidationErrorNew), 1) => &[MAKE_VALIDATION_ERROR],
        (CheckedCallee::Helper(HelperOp::ValidationErrorWithCode), 2) => &[MAKE_CODED_VALIDATION_ERROR],
        _ => checked_text_primitives(callee),
    }
}

/// Recover a scalar print ABI from a checked literal or whole local without reading its executable value.
/// Recover the exact primitive carrier from a checked whole scalar operand.
pub(crate) fn checked_scalar_type(body: &Body, value: &Operand) -> Option<PlanType> {
    match value {
        Operand::Constant(Constant::Int(_)) => Some(PlanType::Int),
        Operand::Constant(Constant::Float(_)) => Some(PlanType::Float),
        Operand::Constant(Constant::Bool(_)) => Some(PlanType::Bool),
        Operand::Constant(Constant::FrozenStr(_)) => Some(PlanType::FrozenStr),
        Operand::Constant(Constant::TypedNumeric(number)) => match number {
            TypedNumericConstant::Signed { kind, .. } | TypedNumericConstant::Unsigned { kind, .. } => {
                numeric_type(*kind).ok()
            }
            TypedNumericConstant::F32 { .. } => Some(PlanType::F32),
            TypedNumericConstant::F64 { .. } => Some(PlanType::F64),
            TypedNumericConstant::Decimal { .. } => Some(PlanType::Decimal),
        },
        Operand::Constant(Constant::RustItem(_, IncanType::Primitive(ty))) => primitive_type(ty).ok(),
        Operand::Place(read) if read.place.projection.is_empty() => {
            let local = read.place.local_id()?;
            if body
                .params
                .iter()
                .any(|parameter| parameter.local == local && !parameter.input_access.is_inferred())
            {
                return None;
            }
            let IncanType::Primitive(ty) = &body.locals.get(local.index())?.ty else {
                return None;
            };
            primitive_type(ty).ok()
        }
        _ => None,
    }
}

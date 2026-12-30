//! Builtin function calls and their scalar boundary checks.

use incan_mir_plan_native::{
    CalleeKind, Carrier, Constant, ExternalFunction, ListLeaf, Operand, Place, PlanType, Projection, RvalueKind,
    SourceSpan, TerminatorKind, assign as plan_assign, tuple_element_type,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, BuiltinFnId, Constant as SourceConstant, HelperOp, Place as SourcePlace,
};

use crate::arithmetic_abi::ArithmeticCall;
use crate::builtins::{ScalarBuiltin, emit_boolean_operator};
use crate::call_arguments::function_argument;
use crate::callable_values::lower_callable_name;
use crate::checked_values::scalar_operand;
use crate::checked_values::scalar_place;
use crate::closures::callable_signature;
use crate::decls::library_enum_item;
use crate::formatting::display_operand;
use crate::frame::{
    Builder, drop_owned, forget_owned, literal, place_type, read_place, temporary, terminate_call, value_type,
};
use crate::frame_runtime::FrameRuntimeCall;
use crate::generator_adapters::zip_generators;
use crate::generators::generator_shape;
use crate::hashed_collections::collection_contains;
use crate::json_builtins::lower_model_json_builtin;
use crate::list_methods::{
    argument_value, borrowed_list_argument, call_destination, lower_list_builtin, lower_list_helper,
};
use crate::list_values::value_operand;
use crate::lists::{list_element, list_shape, require_list_shape};
use crate::newtype_hooks::{NewtypeExtract, lower_newtype_constraint_validation, lower_newtype_hook_result};
use crate::newtype_sums::lower_newtype_sum_add;
use crate::numerics::{float_conversion, integer_conversion};
use crate::numerics::{has_sized_numeric, integer_carrier, numeric_carrier};
use crate::operand_borrows::{borrow_str_operand, borrow_text_operand, lower_text_helper};
use crate::operators::{binary_operands, operand_type, scalar_operator_operand};
use crate::options::carrier_layout;
use crate::plan_indices::table_position;
use crate::ranges::builtin_range_bounds;
use crate::sequence_builtins::{
    argument_type, lower_join_helper, lower_list_concat, lower_list_repeat, lower_sequence_builtin, lower_split_helper,
    lower_truth_builtin, source_operand_type,
};
use crate::slice_inputs::require_viewed_list_shape;
use crate::strings::CheckedTextHelper;
use crate::text_ownership::drop_borrowed_text_temporaries;
use crate::text_plan::{format_parts, owned_literal};
use crate::tuple_iterators::{zip_call, zip_shape};
use crate::validation_errors::lower_validation_error;
use incan_semantics_core::body_ir::Operand as SourceOperand;

/// Keep exact f32 values finite at assignment and parameter boundaries, as legacy does.
pub fn validate_exact_float(builder: &mut Builder, target: &Place, span: &SourceSpan) -> Result<(), String> {
    if place_type(&builder.locals, target) == PlanType::F32 {
        let operand = read_place(target.clone(), false, span);
        FrameRuntimeCall::ValidateFloat.emit(builder, vec![operand], target.clone(), span)?;
    }
    Ok(())
}

/// Materialize a checker-admitted destination carrier at typed boundaries, never guess binary promotions.
pub fn coerce_numeric_operand(
    builder: &mut Builder,
    operand: Operand,
    target: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if !numeric_carrier(target) {
        return Ok(operand);
    }
    let source = value_type(builder, &operand)?;
    if source == *target {
        return Ok(operand);
    }
    if !numeric_carrier(&source) {
        return Err("unsupported Body IR nonnumeric implicit conversion".into());
    }
    let converted = temporary(builder, target.clone(), span);
    builder.emit(plan_assign(
        converted.clone(),
        RvalueKind::NumericCast(operand, source, target.clone()),
        span,
    ));
    validate_exact_float(builder, &converted, span)?;
    Ok(read_place(converted, false, span))
}

/// Combine pure Body IR operands; source short-circuiting is retained by frontend branches.
pub fn lower_boolean_operator(
    builder: &mut Builder,
    destination: Place,
    left: &SourceOperand,
    right: &SourceOperand,
    operation: ArithmeticCall,
    span: &SourceSpan,
) -> Result<(), String> {
    let operands = Vec::from(binary_operands(builder, left, right, span, scalar_operator_operand)?);
    emit_boolean_operator(builder, destination, operands, operation, span)
}

/// Call the runtime's Python-semantics `//` or `%`, which handle negative operands and division by zero.
pub fn lower_numeric_helper(
    builder: &mut Builder,
    destination: Place,
    left: &SourceOperand,
    right: &SourceOperand,
    operation: ArithmeticCall,
    span: &SourceSpan,
) -> Result<(), String> {
    let ty = place_type(&builder.locals, &destination);
    let sized = has_sized_numeric(&ty);
    let declaration = operation
        .declare(ty.clone(), span)
        .ok_or("unsupported Body IR division or modulo type")?;
    let arguments = if sized {
        let arguments = binary_operands(builder, left, right, span, scalar_operand)?;
        if value_type(builder, &arguments[0])? != ty || value_type(builder, &arguments[1])? != ty {
            return Err("unsupported Body IR mixed numeric division or modulo".into());
        }
        arguments
    } else {
        binary_operands(builder, left, right, span, value_operand)?
    };
    builder
        .claim_declared(declaration, span)?
        .emit(builder, Vec::from(arguments), destination.clone(), span)?;
    if sized {
        validate_exact_float(builder, &destination, span)?;
    }
    Ok(())
}

/// Dispatch checked builtin identities rather than matching source spellings.
pub fn lower_builtin(
    builder: &mut Builder,
    builtin: BuiltinFnId,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if builtin == BuiltinFnId::Bool {
        return lower_truth_builtin(builder, arguments, destination, span);
    }
    match builtin {
        BuiltinFnId::Print => lower_print(builder, arguments, destination, span),
        BuiltinFnId::Float => lower_scalar_conversion(builder, arguments, destination, false, span),
        BuiltinFnId::Int => lower_scalar_conversion(builder, arguments, destination, true, span),
        BuiltinFnId::Str => lower_str_builtin(builder, arguments, destination, span),
        BuiltinFnId::Sum => crate::numeric_builtins::lower_sum(builder, arguments, destination, span),
        BuiltinFnId::Abs => crate::numeric_builtins::lower_absolute(builder, arguments, destination, span),
        BuiltinFnId::Sorted => lower_sequence_builtin(builder, builtin, arguments, destination, span),
        BuiltinFnId::Min | BuiltinFnId::Max => lower_extrema_builtin(builder, builtin, arguments, destination, span),
        BuiltinFnId::ReadFile | BuiltinFnId::WriteFile => {
            lower_file_builtin(builder, builtin, arguments, destination, span)
        }
        BuiltinFnId::Zip => lower_zip_builtin(builder, arguments, destination, span),
        BuiltinFnId::Enumerate => crate::enumeration::lower_enumerate_builtin(builder, arguments, destination, span),
        BuiltinFnId::Len => lower_list_builtin(builder, arguments, destination, span),
        BuiltinFnId::JsonStringify => lower_model_json_builtin(builder, arguments, destination, span),
        BuiltinFnId::Range => lower_range_builtin(builder, arguments, destination, span),
        _ => Err(format!("unsupported Body IR builtin {builtin:?}")),
    }
}

/// Print space-separated arguments and initialize the checked Unit result when the call is an expression.
fn lower_print(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    // `parts` holds the literal text around each value: "" before the first, " " between values, "" after the last.
    let mut parts = vec![String::new()];
    let mut values: Vec<Place> = Vec::new();
    for argument in arguments {
        match argument.as_one() {
            Some(value) => values.push(display_operand(builder, value, span)?),
            None => return Err("unsupported Body IR spread print argument".into()),
        }
        parts.push(" ".to_string());
    }
    if let Some(last) = parts.last_mut() {
        *last = String::new();
    }
    let text = temporary(builder, PlanType::String, span);
    format_parts(builder, text.clone(), &parts, &values, span)?;
    // Expression arms read this call's retained result; an unrelated Unit temporary leaves that read uninitialized.
    // The Unit temporary is reserved even when the call has a destination, as the reference lowering reserves it.
    let mut output = temporary(builder, PlanType::Unit, span);
    if let Some(place) = destination {
        output = scalar_place(builder, place, span)?;
    }
    FrameRuntimeCall::PrintLine.emit(builder, vec![read_place(text, true, span)], output, span)?;
    Ok(())
}

/// Lower checked scalar builtins through the numeric admission table.
fn lower_scalar_conversion(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    integer: bool,
    span: &SourceSpan,
) -> Result<(), String> {
    let Some(place) = destination else {
        return Err("Body IR scalar conversion has no destination".into());
    };
    let output = scalar_place(builder, place, span)?;
    if lower_text_scalar_conversion(builder, arguments, &output, integer, span)? {
        return Ok(());
    }
    let mut operands = Vec::with_capacity(arguments.len());
    for element in arguments {
        match element.as_one() {
            Some(value) => operands.push(value_operand(builder, value, span)?),
            None => return Err("unsupported Body IR spread ArgumentElement".into()),
        }
    }
    if operands.is_empty() {
        let zero = if integer {
            Constant::Int(0)
        } else {
            Constant::Float(0.0)
        };
        builder.emit(plan_assign(output, RvalueKind::Use(literal(zero, span)), span));
        return Ok(());
    }
    if operands.len() != 1 {
        return Err("unsupported Body IR scalar conversion arity".into());
    }
    let Some(operand) = operands.pop() else {
        return Err("unsupported Body IR scalar conversion arity".into());
    };
    let ty = value_type(builder, &operand)?;
    if has_sized_numeric(&ty) {
        let result_type = if integer { PlanType::Int } else { PlanType::Float };
        builder.emit(plan_assign(
            output,
            RvalueKind::NumericCast(operand, ty, result_type),
            span,
        ));
        return Ok(());
    }
    let conversion = if integer {
        integer_conversion(operand, &ty)
    } else if ty == PlanType::Bool {
        // A bool converts to the float of its int: `float(true)` is `1.0`.
        let count = temporary(builder, PlanType::Int, span);
        builder.emit(plan_assign(count.clone(), RvalueKind::BoolToInt(operand), span));
        float_conversion(read_place(count, false, span), &PlanType::Int)
    } else {
        float_conversion(operand, &ty)
    };
    builder.emit(plan_assign(output, conversion?, span));
    Ok(())
}

/// Inspect the retained operand type before parsing borrowed text, without materializing an indexed value twice.
fn lower_text_scalar_conversion(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    output: &Place,
    integer: bool,
    span: &SourceSpan,
) -> Result<bool, String> {
    if arguments.len() != 1 {
        return Ok(false);
    }
    let Some(value) = arguments[0].as_one() else {
        return Err("unsupported Body IR spread scalar conversion".into());
    };
    let text_input = match value {
        SourceOperand::Constant(SourceConstant::Str(_) | SourceConstant::FrozenStr(_)) => true,
        SourceOperand::Constant(_) => false,
        SourceOperand::Place(_) => matches!(
            source_operand_type(builder, value, span)?,
            PlanType::String | PlanType::StringRef | PlanType::StrRef | PlanType::FrozenStr
        ),
    };
    if !text_input {
        return Ok(false);
    }
    let text = display_operand(builder, value, span)?;
    let reference = temporary(builder, PlanType::StringRef, span);
    builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(text.clone()), span));
    let builtin = if integer { BuiltinFnId::Int } else { BuiltinFnId::Float };
    let parse = ScalarBuiltin::select(builtin, &PlanType::StringRef)
        .ok_or("checked numeric text conversion has no native parser")?;
    builder.claim_declared(parse.declare(span), span)?.emit(
        builder,
        vec![read_place(reference, false, span)],
        output.clone(),
        span,
    )?;
    drop_owned(builder, text.local, span);
    Ok(true)
}

/// Materialize str() using the same scalar display conversions as legacy formatting.
fn lower_str_builtin(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let text = match arguments {
        [] => owned_literal(builder, "", span)?,
        [argument] => match argument.as_one() {
            Some(value) => display_operand(builder, value, span)?,
            None => return Err("unsupported Body IR spread str argument".into()),
        },
        _ => return Err("unsupported Body IR str arity".into()),
    };
    assign_text_result(builder, text, destination, span)
}

/// Move an owned text temporary into the call's destination, replacing what it held, or drop a discarded one.
pub fn assign_text_result(
    builder: &mut Builder,
    text: Place,
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    match destination {
        Some(place) => {
            let output = scalar_place(builder, place, span)?;
            forget_owned(builder, text.local);
            drop_owned(builder, output.local, span);
            let local = output.local;
            builder.emit(plan_assign(output, RvalueKind::Use(read_place(text, true, span)), span));
            builder.owned.push(local);
        }
        None => drop_owned(builder, text.local, span),
    }
    Ok(())
}

/// Call a source model's derived Clone on a shared reference to it, yielding the owned copy.
pub fn clone_model_reference(
    builder: &mut Builder,
    reference: Operand,
    index: i64,
    name: &str,
    span: &SourceSpan,
) -> Operand {
    let result = temporary(builder, PlanType::Model(index, name.to_string()), span);
    terminate_call(
        builder,
        CalleeKind::CloneModel(index, name.to_string()),
        vec![reference],
        result.clone(),
        span,
    );
    builder.owned.push(result.local);
    read_place(result, true, span)
}

/// Materialize an owned enum through its retained Clone implementation while keeping the referenced owner intact.
pub fn clone_enum_reference(
    builder: &mut Builder,
    reference: Operand,
    index: i64,
    name: &str,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let result = temporary(builder, PlanType::Enum(index, name.to_string()), span);
    let native = builder
        .enums()
        .get(table_position(index))
        .is_some_and(|declaration| !library_enum_item(declaration).is_empty());
    if index >= 0 && native {
        let declaration = linked_enum_clone(index, name, span);
        builder
            .claim_declared(declaration, span)?
            .emit_unowned(builder, vec![reference], result.clone(), span)?;
    } else {
        let callee = CalleeKind::CloneEnum(index, name.to_string());
        terminate_call(builder, callee, vec![reference], result.clone(), span);
    }
    builder.owned.push(result.local);
    Ok(read_place(result, true, span))
}

/// Declare the concrete Clone implemented by the linked Rust enum's native item.
pub(crate) fn linked_enum_clone(index: i64, name: &str, span: &SourceSpan) -> ExternalFunction {
    let owned = PlanType::Enum(index, name.to_owned());
    ExternalFunction {
        loan_contract: Default::default(),
        path: "core::clone::Clone::clone".into(),
        type_arguments: vec![owned.clone()],
        parameters: vec![PlanType::EnumRef(index, name.to_owned())],
        return_type: owned,
        span: span.clone(),
    }
}

/// Dispatch retained runtime helper identities and name unsupported variants without taking their value.
pub fn lower_runtime_helper(
    builder: &mut Builder,
    helper: HelperOp,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    match helper {
        HelperOp::InstallPanicHook => return install_panic_hook(builder, arguments, destination, span),
        HelperOp::RaiseValueError => return lower_raise_value_error(builder, arguments, destination, span),
        HelperOp::CallableName => return lower_callable_name(builder, arguments, destination, span),
        HelperOp::BuildRestriction => {
            return crate::provider_calls::lower_restriction(builder, arguments, destination, span);
        }
        HelperOp::SetContains | HelperOp::DictContainsKey => {
            return collection_contains(builder, false, arguments, destination, span);
        }
        HelperOp::SetNotContains | HelperOp::DictNotContainsKey => {
            return collection_contains(builder, true, arguments, destination, span);
        }
        HelperOp::StrSplit => return lower_split_helper(builder, arguments, destination, span),
        HelperOp::StrJoin => return lower_join_helper(builder, arguments, destination, span),
        HelperOp::ListConcat => return lower_list_concat(builder, arguments, destination, span),
        HelperOp::BytesConcat => {
            return crate::bytes_plan::lower_bytes_concat(builder, arguments, destination, span);
        }
        HelperOp::BytesContains | HelperOp::BytesNotContains => {
            let negate = helper == HelperOp::BytesNotContains;
            return crate::bytes_plan::lower_bytes_contains(builder, negate, arguments, destination, span);
        }
        HelperOp::ListRepeat | HelperOp::RangeListFill => {
            return lower_list_repeat(builder, arguments, destination, span);
        }
        HelperOp::ListContains => return lower_list_helper(builder, false, arguments, destination, span),
        HelperOp::ListNotContains => return lower_list_helper(builder, true, arguments, destination, span),
        _ => {}
    }
    if let Some(selected) = CheckedTextHelper::for_operation(helper) {
        if let Some(operator) = CheckedTextHelper::compared_operator(helper)
            && let [ArgumentElement::One(left), ArgumentElement::One(right)] = arguments
            && let Some(value) = crate::operators::compare_static_place(builder, operator, left, right, span)?
        {
            let output = call_destination(builder, destination, selected.result().clone(), span)?;
            builder.emit(plan_assign(output, RvalueKind::Use(value), span));
            return Ok(());
        }
        return lower_text_helper(builder, selected, arguments, destination, span);
    }
    if let Some(extract) = NewtypeExtract::for_helper(helper) {
        return lower_newtype_hook_result(builder, arguments, destination, extract, span);
    }
    match helper {
        HelperOp::RangeValidate => {
            if arguments.len() != 3 {
                return Err("invalid Body IR RangeValidate arity".into());
            }
            let output = temporary(builder, PlanType::Unit, span);
            let operands = fixed_arguments(builder, arguments, span)?;
            FrameRuntimeCall::ValidateRange.emit(builder, operands, output, span)?;
            Ok(())
        }
        HelperOp::NewtypeConstraintValidate => {
            lower_newtype_constraint_validation(builder, arguments, destination, span)
        }
        HelperOp::NewtypeSumAdd => lower_newtype_sum_add(builder, arguments, destination, span),
        HelperOp::ValidationErrorNew => lower_validation_error(builder, arguments, destination, false, span),
        HelperOp::ValidationErrorWithCode => lower_validation_error(builder, arguments, destination, true, span),
        _ => Err(format!("unsupported Body IR Helper {helper:?}")),
    }
}

/// Raise the checked value error with its borrowed message; the call never returns.
fn lower_raise_value_error(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 1 {
        return Err("invalid Body IR RaiseValueError arity".into());
    }
    if destination.is_some() {
        return Err("invalid Body IR diverging helper destination".into());
    }
    let Some(message) = arguments[0].as_one() else {
        return Err("invalid Body IR RaiseValueError message spread".into());
    };
    let operands = vec![borrow_str_operand(builder, message, span)?];
    let output = temporary(builder, PlanType::Never, span);
    builder
        .claim_declared(value_error_declaration(span), span)?
        .emit(builder, operands, output, span)?;
    builder.finish(TerminatorKind::Unreachable, span);
    Ok(())
}

/// Select the canonical Rust entry for the checked ValueError helper.
pub(crate) const fn value_error_path() -> [&'static str; 3] {
    use incan_lang::lang::stdlib::{INCAN_STD_ERRORS_MODULE, facets};

    [
        facets::PRIMITIVES,
        INCAN_STD_ERRORS_MODULE,
        HelperOp::RaiseValueError.as_str(),
    ]
}

/// Declare the canonical diverging error ABI shared by checked preparation and emission.
pub(crate) fn value_error_declaration(span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        loan_contract: Default::default(),
        path: value_error_path().join("::"),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::StrRef],
        return_type: PlanType::Never,
        span: span.clone(),
    }
}

/// Read already ordered positional elements, refusing spreading by name.
pub fn fixed_arguments(
    builder: &mut Builder,
    elements: &[ArgumentElement],
    span: &SourceSpan,
) -> Result<Vec<Operand>, String> {
    let mut result = Vec::with_capacity(elements.len());
    for element in elements {
        match element.as_one() {
            Some(value) => result.push(value_operand(builder, value, span)?),
            None => return Err("unsupported Body IR spread ArgumentElement".into()),
        }
    }
    Ok(result)
}

/// Classify a homogeneous scalar list before borrowing its value for the minimum or maximum implementation.
fn lower_extrema_builtin(
    builder: &mut Builder,
    builtin: BuiltinFnId,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 1 {
        return Err("unsupported Body IR extrema builtin arity".into());
    }
    let source_type = argument_type(builder, arguments, 0, span)?;
    let (leaf, depth) = require_viewed_list_shape(&source_type, "unsupported Body IR extrema builtin type")?;
    let declaration = crate::sequence_builtins::sequence_builtin_declaration(builtin, leaf, depth, span)?;
    let result = declaration.return_type.clone();
    let output = call_destination(builder, destination, result.clone(), span)?;
    let reference = borrowed_list_argument(builder, arguments, 0, false, span)?;
    builder
        .claim_declared(declaration, span)?
        .emit(builder, vec![reference], output, span)?;
    Ok(())
}

/// Register a native panic callback, a function item or pointer without a captured environment.
fn install_panic_hook(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 1 {
        return Err("invalid Body IR panic-hook registration arity".into());
    }
    let callback = argument_value(builder, arguments, 0, span)?;
    let callback_type = value_type(builder, &callback)?;
    if !matches!(callback_type, PlanType::FunctionItem(..) | PlanType::FunctionPointer(_)) {
        return Err("unsupported native panic callback with a captured environment".into());
    }
    let signature = callable_signature(&callback_type)?;
    let pointer = function_argument(builder, &PlanType::FunctionPointer(signature.clone()), callback, span)?;
    let output = call_destination(builder, destination, PlanType::Unit, span)?;
    terminate_call(
        builder,
        CalleeKind::InstallPanicHook(signature),
        vec![pointer],
        output,
        span,
    );
    Ok(())
}

/// Use checked Result storage for file IO, borrowing text inputs and preserving the string error payload.
fn lower_file_builtin(
    builder: &mut Builder,
    builtin: BuiltinFnId,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let (count, name, success_type) = if builtin == BuiltinFnId::WriteFile {
        (2, "write_file_text", PlanType::Unit)
    } else {
        (1, "read_file_text", PlanType::String)
    };
    if arguments.len() != count {
        return Err("unsupported Body IR file builtin arity".into());
    }
    let Some(place) = destination else {
        return Err("unsupported Body IR file builtin without result storage".into());
    };
    let output = scalar_place(builder, place, span)?;
    let result = place_type(&builder.locals, &output);
    let (_, declaration) = carrier_layout(builder, &result)?;
    if declaration.carrier != Carrier::Result || declaration.variants.len() != 2 {
        return Err("unsupported Body IR file builtin result carrier".into());
    }
    if declaration.variants[0].fields != [success_type] || declaration.variants[1].fields != [PlanType::String] {
        return Err("unsupported Body IR file builtin result payloads".into());
    }
    let incoming = builder.owned.clone();
    let mut operands = Vec::with_capacity(count);
    let mut parameters = Vec::with_capacity(count);
    for argument in arguments {
        let Some(value) = argument.as_one() else {
            return Err("unsupported Body IR spread file builtin argument".into());
        };
        operands.push(borrow_text_operand(builder, value, span)?);
        parameters.push(PlanType::StringRef);
    }
    let local = output.local;
    let path = format!("incan_native_runtime::{name}");
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path,
        type_arguments: Vec::new(),
        parameters,
        return_type: result,
        span: span.clone(),
    };
    builder
        .claim_declared(declaration, span)?
        .emit(builder, operands, output, span)?;
    drop_borrowed_text_temporaries(builder, &incoming, local, span);
    builder.owned.push(local);
    Ok(())
}

/// Construct lazy zip only from canonical identity and two checked primitive-list arguments.
fn lower_zip_builtin(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 2 {
        return Err("unsupported Body IR zip arity".into());
    }
    let output = call_destination(builder, destination, PlanType::Unit, span)?;
    if crate::static_generator_loans::zip_source(builder, arguments, &output, span)? {
        return Ok(());
    }
    let checked = builder.locals[table_position(output.local)].ty.clone();
    // The frame lays out zip over two iterators as a generator of pairs, which draws from both lazily.
    if generator_shape(&checked).is_some() {
        let first = argument_value(builder, arguments, 0, span)?;
        let second = argument_value(builder, arguments, 1, span)?;
        drop_owned(builder, output.local, span);
        let local = output.local;
        zip_generators(builder, first, second, output, span)?;
        builder.owned.push(local);
        return Ok(());
    }
    let Some((left, right)) = zip_shape(&checked) else {
        return Err("unsupported Body IR zip checked destination".into());
    };
    let first = argument_value(builder, arguments, 0, span)?;
    let second = argument_value(builder, arguments, 1, span)?;
    let first_type = operand_type(builder, &first)?;
    let second_type = operand_type(builder, &second)?;
    if list_shape(&first_type).is_none() || list_shape(&second_type).is_none() {
        return Err("unsupported Body IR zip non-list operands".into());
    }
    let (first_leaf, first_depth) = require_list_shape(&first_type, "unsupported Body IR zip left")?;
    let (second_leaf, second_depth) = require_list_shape(&second_type, "unsupported Body IR zip right")?;
    if list_element(&first_leaf, first_depth) != tuple_element_type(&left)
        || list_element(&second_leaf, second_depth) != tuple_element_type(&right)
    {
        return Err("unsupported Body IR zip checked operand type".into());
    }
    drop_owned(builder, output.local, span);
    let local = output.local;
    let result = PlanType::ZipIterator(left.clone(), right.clone());
    zip_call(
        builder,
        "zip_lists",
        &left,
        &right,
        vec![first_type, second_type],
        result,
        vec![first, second],
        output,
        span,
    )?;
    builder.owned.push(local);
    Ok(())
}

/// Evaluate the bounds once. A range stored as its bounds is validated now and keeps them; every other range is
/// collected once into the list that its readers observe.
fn lower_range_builtin(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let mut operands = Vec::with_capacity(arguments.len());
    for operand in fixed_arguments(builder, arguments, span)? {
        // The checker admits exactly the integer bounds that widen to `int` without loss.
        if !integer_carrier(&value_type(builder, &operand)?) {
            return Err("unsupported Body IR builtin range bound type".into());
        }
        operands.push(coerce_numeric_operand(builder, operand, &PlanType::Int, span)?);
    }
    let bounds = builtin_range_bounds(operands, span)?;
    if let Some(stored) = crate::range_values::stored_destination(builder, destination, span)? {
        return crate::range_values::store_bounds(builder, bounds, stored, span);
    }
    let list = PlanType::List(ListLeaf::Int, 1);
    let output = call_destination(builder, destination, list.clone(), span)?;
    if output.projection != Projection::Whole || builder.owned.contains(&output.local) {
        return Err("unsupported Body IR builtin range value outside a fresh temporary".into());
    }
    if place_type(&builder.locals, &output) != list {
        return Err("unsupported Body IR builtin range destination type".into());
    }
    let declaration = FrameRuntimeCall::ConstructRange.declare(span);
    let producer = temporary(builder, declaration.return_type.clone(), span);
    builder
        .claim_declared(declaration, span)?
        .emit(builder, bounds, producer.clone(), span)?;
    builder.owned.push(producer.local);
    crate::generators::generator_collect(builder, producer, output.clone(), span)?;
    builder.owned.push(output.local);
    Ok(())
}

//! The JSON builtin and the JSON protocol default: models and enums through their Serialize derive, scalars, text and
//! lists through the runtime's serde boundary.

use incan_mir_plan_native::{ExternalFunction, Place, PlanType, RvalueKind, SourceSpan, assign as plan_assign};
use incan_semantics_core::body_ir::{
    ArgumentElement, Constant as SourceConstant, Operand as SourceOperand, Place as SourcePlace,
};

use crate::checked_values::scalar_place;
use crate::element_places::is_element_place;
use crate::enum_values::serialize_enum_operand;
use crate::frame::{Builder, drop_owned, forget_owned, place_type, read_place, value_type};
use crate::list_methods::call_destination;
use crate::list_values::{checked_list_argument, value_operand};
use crate::lists::{is_list, require_list_shape};
use crate::model_values::serialize_model_operand;
use crate::operand_borrows::borrow_text_operand;
use crate::text_plan::owned_literal;

/// Serialize exactly one checked operand through the same implementation as the JSON protocol default.
pub fn lower_model_json_builtin(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 1 {
        return Err("unsupported Body IR json_stringify arity".into());
    }
    let Some(value) = arguments[0].as_one() else {
        return Err("unsupported Body IR json_stringify spread argument".into());
    };
    let result = call_destination(builder, destination, PlanType::String, span)?;
    if serialize_model_operand(builder, value, result.clone(), span)? {
        return Ok(());
    }
    if serialize_enum_operand(builder, value, result.clone(), span)? {
        return Ok(());
    }
    serialize_scalar_json(builder, value, result, span)
}

/// Preserve canonical scalar carriers and borrow string storage for the legacy JSON builtin.
fn serialize_scalar_json(
    builder: &mut Builder,
    value: &SourceOperand,
    result: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    match value {
        SourceOperand::Constant(SourceConstant::Str(_)) => return serialize_json_text(builder, value, result, span),
        SourceOperand::Constant(SourceConstant::None) => {
            // Legacy gives untyped None a unit payload; every empty Option serializes as null.
            let text = owned_literal(builder, "null", span)?;
            forget_owned(builder, text.local);
            drop_owned(builder, result.local, span);
            let local = result.local;
            builder.emit(plan_assign(result, RvalueKind::Use(read_place(text, true, span)), span));
            builder.owned.push(local);
            return Ok(());
        }
        SourceOperand::Place(read) => {
            if !is_element_place(builder, &read.place)? {
                let place = scalar_place(builder, &read.place, span)?;
                let ty = place_type(&builder.locals, &place);
                if matches!(ty, PlanType::String | PlanType::StringRef | PlanType::StrRef) {
                    return serialize_json_text(builder, value, result, span);
                }
                if is_list(&ty) {
                    return serialize_json_list(builder, value, &ty, result, span);
                }
            }
        }
        SourceOperand::Constant(_) => {}
    }
    let operand = value_operand(builder, value, span)?;
    let ty = value_type(builder, &operand)?;
    let Some(writer) = scalar_writer(&ty) else {
        return Err(format!("unsupported Body IR JSON serialization type {ty:?}"));
    };
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path: writer.into(),
        type_arguments: Vec::new(),
        parameters: vec![ty],
        return_type: PlanType::String,
        span: span.clone(),
    };
    builder
        .claim_declared(declaration, span)?
        .emit(builder, vec![operand], result, span)?;
    Ok(())
}

/// The runtime writer of one scalar JSON operand.
fn scalar_writer(ty: &PlanType) -> Option<&'static str> {
    match ty {
        PlanType::Int => Some(SERIALIZE_INT),
        PlanType::Float => Some(SERIALIZE_FLOAT),
        PlanType::Bool => Some(SERIALIZE_BOOL),
        _ => None,
    }
}

const SERIALIZE_INT: &str = "incan_native_runtime::serialize_int";
const SERIALIZE_FLOAT: &str = "incan_native_runtime::serialize_float";
const SERIALIZE_BOOL: &str = "incan_native_runtime::serialize_bool";

/// Serialize a borrowed list through the same serde stringify boundary legacy's `json_stringify` uses.
fn serialize_json_list(
    builder: &mut Builder,
    value: &SourceOperand,
    ty: &PlanType,
    result: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let (leaf, depth) = require_list_shape(ty, "unsupported Body IR JSON serialization of a non-list")?;
    let reference = checked_list_argument(builder, value, false, span)?;
    serialize_model_call(
        builder,
        PlanType::List(leaf.clone(), depth),
        PlanType::ListRef(leaf, depth),
        reference,
        result,
        span,
    )
}

/// Borrow string text into serde's generic boundary, avoiding recursion through runtime's serialize_string wrapper.
fn serialize_json_text(
    builder: &mut Builder,
    value: &SourceOperand,
    result: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let operand = borrow_text_operand(builder, value, span)?;
    serialize_model_call(builder, PlanType::String, PlanType::StringRef, operand, result, span)
}

/// Call the runtime's generic serialize over one shared reference; the produced text is a new owner.
fn serialize_model_call(
    builder: &mut Builder,
    owned: PlanType,
    reference: PlanType,
    argument: incan_mir_plan_native::Operand,
    result: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let declaration = serialize_borrowed_declaration(owned, reference, span);
    emit_serialize_borrowed(builder, declaration, argument, result, span)
}

/// Close the same Serialize instantiation and borrowed signature used when rustc requests the body.
pub(crate) fn serialize_borrowed_declaration(
    owned: PlanType,
    reference: PlanType,
    span: &SourceSpan,
) -> ExternalFunction {
    ExternalFunction {
        loan_contract: Default::default(),
        path: "incan_native_runtime::serialize_model".into(),
        type_arguments: vec![owned],
        parameters: vec![reference],
        return_type: PlanType::String,
        span: span.clone(),
    }
}

/// Transfer the resulting owned JSON text from the checked Serialize boundary.
pub(crate) fn emit_serialize_borrowed(
    builder: &mut Builder,
    declaration: ExternalFunction,
    argument: incan_mir_plan_native::Operand,
    result: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    builder
        .claim_declared(declaration, span)?
        .emit(builder, vec![argument], result, span)
}

//! The JSON builtin and the JSON protocol default: models and enums through their Serialize derive, scalars, text and
//! lists through the runtime's serde boundary.

use incan_mir_plan_native::{
    CalleeKind, ExternalFunction, Place, PlanType, RvalueKind, SourceSpan, assign as plan_assign,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, BuiltinFnId, CallableTarget, Callee, Constant as SourceConstant, Operand as SourceOperand,
    Place as SourcePlace,
};

use internal_models_native::namespace_operation_sites::OperationInput;

use crate::calls::declared_call::{claimed_external, emit_claimed_external};
use crate::checked_values::scalar_place;
use crate::element_places::is_element_place;
use crate::enum_values::serialize_enum_operand;
use crate::frame::{
    Builder, drop_owned, forget_owned, place_type, read_place, terminate_call, value_type,
};
use crate::list_methods::call_destination;
use crate::list_values::{checked_list_argument, value_operand};
use crate::lists::{is_list, require_list_shape};
use crate::model_values::serialize_model_operand;
use crate::operand_borrows::borrow_text_operand;
use crate::plan_indices::table_position;
use crate::text_plan::owned_literal;

/// Serialize the one checked operand of `json_stringify`. A frame with operation recipes writes it through the writer
/// its call's recipe closed; a frame without recipes selects the writer here, as the JSON protocol default does.
pub fn lower_json_stringify(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if builder.operation_cursor.is_some()
        && let [argument] = arguments
        && let Some(value) = argument.as_one()
        && JsonOperand::for_operand(value).is_some()
    {
        let result = call_destination(builder, destination, PlanType::String, span)?;
        return write_claimed_json(builder, value, result, span);
    }
    lower_model_json_builtin(builder, arguments, destination, span)
}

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

/// Write the operand through the JSON writer its call's recipe closed, lending or copying it as the writer's one
/// parameter requires. The writer and its instantiation come from the recipe alone.
fn write_claimed_json(
    builder: &mut Builder,
    value: &SourceOperand,
    result: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let claim = builder.require_operation(OperationInput::Primary)?;
    let declaration = claimed_external(&claim, span)?;
    let [parameter] = declaration.parameters.as_slice() else {
        return Err("checked JSON writer does not take one operand".into());
    };
    let argument = match parameter {
        PlanType::ModelRef(..) | PlanType::EnumRef(..) => crate::model_values::lend_nominal(builder, value, span)?,
        PlanType::ListRef(..) => checked_list_argument(builder, value, false, span)?,
        PlanType::StringRef => borrow_text_operand(builder, value, span)?,
        _ => value_operand(builder, value, span)?,
    };
    emit_claimed_external(builder, &claim, vec![argument], result, span)
}

/// Whether a JSON writer lends its one operand, rather than taking a scalar by value.
pub(crate) fn lends_operand(parameter: &PlanType) -> bool {
    matches!(
        parameter,
        PlanType::ModelRef(..) | PlanType::EnumRef(..) | PlanType::ListRef(..) | PlanType::StringRef
    )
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

/// The checked runtime identity of serde's borrowed instantiation. A frame names it for a stored operand, whose closed
/// storage selects the instantiation, and for a text literal, which serializes as owned text.
pub(crate) const JSON_TEXT: &str = "incan_native_runtime::serialize_model";

/// How frame selection declares one checked `json_stringify` operand, in the same cases lowering emits.
pub(crate) enum JsonOperand {
    /// A whole local, whose closed storage selects the runtime writer.
    Stored(usize),
    /// A literal with a fixed runtime writer.
    Literal(&'static str),
}

impl JsonOperand {
    /// Recognize the builtin's one operand. `None` and a projected place select no runtime writer here; lowering
    /// writes `null` for the first and refuses an undeclared writer for the second.
    pub(crate) fn checked<'a>(callee: &Callee, args: &'a [ArgumentElement]) -> Option<(Self, &'a SourceOperand)> {
        let Callee::Function(CallableTarget::Named(target)) = callee else {
            return None;
        };
        let ([argument], Some(BuiltinFnId::JsonStringify)) = (args, target.builtin) else {
            return None;
        };
        let value = argument.as_one()?;
        Some((Self::for_operand(value)?, value))
    }

    /// The writer selection one operand names, shared by frame selection and the lowering that claims it.
    pub(crate) fn for_operand(value: &SourceOperand) -> Option<Self> {
        Some(match value {
            SourceOperand::Place(read) => Self::Stored(crate::nominal_frames::whole_slot(&read.place)?),
            SourceOperand::Constant(SourceConstant::Str(_)) => Self::Literal(JSON_TEXT),
            SourceOperand::Constant(SourceConstant::Int(_)) => Self::Literal(SERIALIZE_INT),
            SourceOperand::Constant(SourceConstant::Float(_)) => Self::Literal(SERIALIZE_FLOAT),
            SourceOperand::Constant(SourceConstant::Bool(_)) => Self::Literal(SERIALIZE_BOOL),
            _ => return None,
        })
    }
}

/// Whether `path` is one of the fixed writers a JSON literal operand names, which need no closed storage.
pub(crate) fn is_literal_writer(path: &str) -> bool {
    matches!(path, JSON_TEXT | SERIALIZE_INT | SERIALIZE_FLOAT | SERIALIZE_BOOL)
}

/// The fixed writer a literal JSON operand names: serde over borrowed owned text, or a scalar writer.
pub(crate) fn literal_json_declaration(path: &str, span: &SourceSpan) -> Option<ExternalFunction> {
    let ty = match path {
        JSON_TEXT => {
            return Some(serialize_borrowed_declaration(
                PlanType::String,
                PlanType::StringRef,
                span,
            ));
        }
        SERIALIZE_INT => PlanType::Int,
        SERIALIZE_FLOAT => PlanType::Float,
        SERIALIZE_BOOL => PlanType::Bool,
        _ => return None,
    };
    Some(scalar_declaration(path, ty, span))
}

/// The writer a stored JSON operand's closed storage selects, as `lower_model_json_builtin` emits it: a model or enum
/// with a Serialize derive, text and lists through serde's borrowed instantiation, and scalars through their writers.
pub(crate) fn stored_json_declaration(
    storage: PlanType,
    nominals: &[incan_semantics_core::body_ir::NominalDeclaration],
    enums: &[incan_semantics_core::body_ir::EnumDeclaration],
    span: &SourceSpan,
) -> Option<ExternalFunction> {
    let serializes = |derives: &[String]| derives.iter().any(|derive| derive == "serde::Serialize");
    let (owned, reference) = match storage {
        PlanType::Model(index, name) | PlanType::ModelRef(index, name) | PlanType::ModelMutRef(index, name) => {
            serializes(&nominals.get(table_position(index))?.derives)
                .then(|| (PlanType::Model(index, name.clone()), PlanType::ModelRef(index, name)))?
        }
        PlanType::Enum(index, name) | PlanType::EnumRef(index, name) | PlanType::EnumMutRef(index, name) => {
            serializes(&enums.get(table_position(index))?.derives)
                .then(|| (PlanType::Enum(index, name.clone()), PlanType::EnumRef(index, name)))?
        }
        PlanType::String | PlanType::StringRef | PlanType::StrRef => (PlanType::String, PlanType::StringRef),
        ty if is_list(&ty) => {
            let (leaf, depth) = require_list_shape(&ty, "invalid checked JSON list storage").ok()?;
            (PlanType::List(leaf.clone(), depth), PlanType::ListRef(leaf, depth))
        }
        ty => return scalar_writer(&ty).map(|path| scalar_declaration(path, ty, span)),
    };
    Some(serialize_borrowed_declaration(owned, reference, span))
}

/// A scalar writer's monomorphic signature.
fn scalar_declaration(path: &str, ty: PlanType, span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        path: path.to_owned(),
        type_arguments: Vec::new(),
        parameters: vec![ty],
        return_type: PlanType::String,
        span: span.clone(),
    }
}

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
    );
    Ok(())
}

/// Borrow string text into serde's generic boundary, avoiding recursion through runtime's serialize_string wrapper.
fn serialize_json_text(
    builder: &mut Builder,
    value: &SourceOperand,
    result: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let operand = borrow_text_operand(builder, value, span)?;
    serialize_model_call(builder, PlanType::String, PlanType::StringRef, operand, result, span);
    Ok(())
}

/// Call the runtime's generic serialize over one shared reference; the produced text is a new owner.
fn serialize_model_call(
    builder: &mut Builder,
    owned: PlanType,
    reference: PlanType,
    argument: incan_mir_plan_native::Operand,
    result: Place,
    span: &SourceSpan,
) {
    let declaration = serialize_borrowed_declaration(owned, reference, span);
    emit_serialize_borrowed(builder, declaration, argument, result, span);
}

/// Close the same Serialize instantiation and borrowed signature used when rustc requests the body.
pub(crate) fn serialize_borrowed_declaration(
    owned: PlanType,
    reference: PlanType,
    span: &SourceSpan,
) -> ExternalFunction {
    ExternalFunction {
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
) {
    let local = result.local;
    let callee = CalleeKind::Instantiated(declaration.path.clone(), declaration.type_arguments.clone());
    builder.externals.push(declaration);
    terminate_call(builder, callee, vec![argument], result, span);
    builder.owned.push(local);
}

//! Admission of monomorphic scalar builtins by checked identity and representation.

use incan_mir_plan_native::{CalleeKind, ExternalFunction, Operand, Place, PlanType, SourceSpan};
use incan_semantics_core::body_ir::BuiltinFnId;

use crate::collections::is_owned_collection;
use crate::frame::{Builder, external_call, terminate_call, value_type};
use crate::tuples::tuple_has_owners;

pub(crate) const EMPTY_LIST: &str = "empty_list";
pub(crate) const APPEND_LIST: &str = "append_list";

/// The runtime entry points selected by checked scalar builtins.
const SCALAR_BUILTINS: &[(BuiltinFnId, PlanType, PlanType, &str)] = &[
    (
        BuiltinFnId::Abs,
        PlanType::Int,
        PlanType::Int,
        "incan_native_runtime::absolute_int",
    ),
    (
        BuiltinFnId::Bool,
        PlanType::Int,
        PlanType::Bool,
        "incan_native_runtime::truth_int",
    ),
    (
        BuiltinFnId::Bool,
        PlanType::Float,
        PlanType::Bool,
        "incan_native_runtime::truth_float",
    ),
    (
        BuiltinFnId::Bool,
        PlanType::Bool,
        PlanType::Bool,
        "incan_native_runtime::truth_bool",
    ),
    (
        BuiltinFnId::Bool,
        PlanType::StringRef,
        PlanType::Bool,
        "incan_native_runtime::truth_text",
    ),
    (
        BuiltinFnId::Int,
        PlanType::StringRef,
        PlanType::Int,
        "incan_native_runtime::parse_int",
    ),
    (
        BuiltinFnId::Float,
        PlanType::StringRef,
        PlanType::Float,
        "incan_native_runtime::parse_float",
    ),
];

/// A checked scalar operation with one exact input carrier.
pub(crate) struct ScalarBuiltin(&'static (BuiltinFnId, PlanType, PlanType, &'static str));

impl ScalarBuiltin {
    /// Select a runtime operation by the checked builtin and its prepared operand carrier.
    pub(crate) fn select(builtin: BuiltinFnId, ty: &PlanType) -> Option<Self> {
        SCALAR_BUILTINS
            .iter()
            .find(|row| row.0 == builtin && &row.1 == ty)
            .map(Self)
    }

    /// Reopen the same native contract from its retained runtime effect.
    pub(crate) fn for_path(path: &str) -> Option<Self> {
        SCALAR_BUILTINS.iter().find(|row| row.3 == path).map(Self)
    }

    /// Lend the linkage name selected by this checked operation.
    pub(crate) fn path(&self) -> &'static str {
        self.0.3
    }

    /// Declare the exact native scalar signature at its checked source position.
    pub(crate) fn declare(&self, span: &SourceSpan) -> ExternalFunction {
        ExternalFunction {
            path: self.path().into(),
            type_arguments: Vec::new(),
            parameters: vec![self.0.1.clone()],
            return_type: self.0.2.clone(),
            span: span.clone(),
        }
    }
}

/// Retain one generic instantiation and its exact safe runtime signature.
#[allow(clippy::too_many_arguments)] // The Incan helper's eight parts of one runtime call.
pub fn list_call(
    builder: &mut Builder,
    name: &str,
    element: PlanType,
    parameters: Vec<PlanType>,
    result: PlanType,
    arguments: Vec<Operand>,
    destination: Place,
    span: &SourceSpan,
) {
    let declared = list_declaration(name, element, parameters, result, span);
    emit_list_declaration(builder, declared, arguments, destination, span);
}

/// Emit a prepared list ABI and retain its owned result until the caller consumes it.
pub(crate) fn emit_list_declaration(
    builder: &mut Builder,
    declared: ExternalFunction,
    arguments: Vec<Operand>,
    destination: Place,
    span: &SourceSpan,
) {
    let result = &declared.return_type;
    let owned = matches!(result, PlanType::Model(..) | PlanType::Enum(..))
        || *result == PlanType::String
        || is_owned_collection(result)
        || tuple_has_owners(result);
    let local = destination.local;
    let callee = CalleeKind::Instantiated(declared.path.clone(), declared.type_arguments.clone());
    builder.externals.push(declared);
    terminate_call(builder, callee, arguments, destination, span);
    if owned {
        builder.owned.push(local);
    }
}

/// Declare one typed list runtime operation without evaluating its arguments.
pub(crate) fn list_declaration(
    name: &str,
    element: PlanType,
    parameters: Vec<PlanType>,
    return_type: PlanType,
    span: &SourceSpan,
) -> ExternalFunction {
    ExternalFunction {
        path: format!("incan_native_runtime::{name}"),
        type_arguments: vec![element],
        parameters,
        return_type,
        span: span.clone(),
    }
}

/// Combine pure Body IR operands; source short-circuiting is retained by frontend branches.
pub fn emit_boolean_operator(
    builder: &mut Builder,
    destination: Place,
    operands: Vec<Operand>,
    name: &str,
    span: &SourceSpan,
) -> Result<(), String> {
    if operands.len() != 2
        || value_type(builder, &operands[0])? != PlanType::Bool
        || value_type(builder, &operands[1])? != PlanType::Bool
    {
        return Err("unsupported Body IR non-boolean logical operands".into());
    }
    external_call(
        builder,
        &format!("incan_native_runtime::{name}"),
        vec![PlanType::Bool, PlanType::Bool],
        PlanType::Bool,
        operands,
        destination,
        span,
    );
    Ok(())
}

/// Bind exponentiation only when both operands retain the legacy scalar carrier.
pub fn emit_power_operator(
    builder: &mut Builder,
    destination: Place,
    operands: Vec<Operand>,
    span: &SourceSpan,
) -> Result<(), String> {
    let ty = value_type(builder, &operands[0])?;
    if value_type(builder, &operands[1])? != ty {
        return Err("unsupported Body IR mixed Pow operands".into());
    }
    let path = match ty {
        PlanType::Float | PlanType::F64 => "f64::powf",
        PlanType::F32 => "f32::powf",
        PlanType::Int => "incan_native_runtime::power_i64",
        _ => return Err("unsupported Body IR Pow carrier".into()),
    };
    external_call(
        builder,
        path,
        vec![ty.clone(), ty.clone()],
        ty,
        operands,
        destination,
        span,
    );
    Ok(())
}

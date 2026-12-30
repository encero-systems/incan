//! Exhaustive adapters for declared native values facts; no serialized value crosses this boundary.

use super::{capture_native_callee, restore_native_callee};
use crate::body::{
    BinaryOp, Constant, FieldProjection, FrozenValue, Local, Operand, OperandKind, Parameter, Place, Projection,
    Rvalue, RvalueKind, Statement, StatementKind, UnaryOp,
};
use crate::types::SourceSpan;

/// Borrow each Parameter fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_parameter(value: &Parameter) -> Result<internal_models::NativeParameter, String> {
    let Parameter { name, ty, span } = value;
    Ok(internal_models::NativeParameter {
        name: name.clone(),
        ty: crate::capture_native_type(ty)?,
        span: capture_native_source_span(span)?,
    })
}

/// Move admitted Parameter facts into the native owner without parsing or retaining a second document.
pub fn restore_native_parameter(value: internal_models::NativeParameter) -> Result<Parameter, String> {
    Ok(Parameter {
        name: value.name,
        ty: crate::restore_native_type(value.ty)?,
        span: restore_native_source_span(value.span)?,
    })
}

/// Borrow each Local fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_local(value: &Local) -> Result<internal_models::NativeLocal, String> {
    let Local { ty, span } = value;
    Ok(internal_models::NativeLocal {
        ty: crate::capture_native_type(ty)?,
        span: capture_native_source_span(span)?,
    })
}

/// Move admitted Local facts into the native owner without parsing or retaining a second document.
pub fn restore_native_local(value: internal_models::NativeLocal) -> Result<Local, String> {
    Ok(Local {
        ty: crate::restore_native_type(value.ty)?,
        span: restore_native_source_span(value.span)?,
    })
}

/// Borrow each Statement fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_statement(value: &Statement) -> Result<internal_models::NativeStatement, String> {
    capture_native_statement_with_callees(value, &mut capture_native_callee)
}

/// Transfer the same complete facts while the owning file supplies each shape-bearing callee boundary.
pub(crate) fn capture_native_statement_with_callees(
    value: &Statement,
    callees: &mut impl FnMut(&crate::body::Callee) -> Result<internal_models::NativeCallee, String>,
) -> Result<internal_models::NativeStatement, String> {
    let Statement { kind, span } = value;
    Ok(internal_models::NativeStatement {
        kind: capture_native_statement_kind_with_callees(kind, callees)?,
        span: capture_native_source_span(span)?,
    })
}

/// Move admitted Statement facts into the native owner without parsing or retaining a second document.
pub fn restore_native_statement(value: internal_models::NativeStatement) -> Result<Statement, String> {
    restore_native_statement_with_callees(value, &mut restore_native_callee)
}

/// Transfer the same complete facts while the owning file supplies each shape-bearing callee boundary.
pub(crate) fn restore_native_statement_with_callees(
    value: internal_models::NativeStatement,
    callees: &mut impl FnMut(internal_models::NativeCallee) -> Result<crate::body::Callee, String>,
) -> Result<Statement, String> {
    Ok(Statement {
        kind: restore_native_statement_kind_with_callees(value.kind, callees)?,
        span: restore_native_source_span(value.span)?,
    })
}

/// Borrow each StatementKind fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_statement_kind(value: &StatementKind) -> Result<internal_models::NativeStatementKind, String> {
    capture_native_statement_kind_with_callees(value, &mut capture_native_callee)
}

/// Transfer the same complete facts while the owning file supplies each shape-bearing callee boundary.
pub(crate) fn capture_native_statement_kind_with_callees(
    value: &StatementKind,
    callees: &mut impl FnMut(&crate::body::Callee) -> Result<internal_models::NativeCallee, String>,
) -> Result<internal_models::NativeStatementKind, String> {
    Ok(match value {
        StatementKind::Assign(field0, field1) => internal_models::NativeStatementKind::Assign(
            capture_native_place(field0)?,
            capture_native_rvalue_with_callees(field1, callees)?,
        ),
        StatementKind::StorageLive(field0) => internal_models::NativeStatementKind::StorageLive(*field0),
        StatementKind::StorageDead(field0) => internal_models::NativeStatementKind::StorageDead(*field0),
    })
}

/// Move admitted StatementKind facts into the native owner without parsing or retaining a second document.
pub fn restore_native_statement_kind(value: internal_models::NativeStatementKind) -> Result<StatementKind, String> {
    restore_native_statement_kind_with_callees(value, &mut restore_native_callee)
}

/// Transfer the same complete facts while the owning file supplies each shape-bearing callee boundary.
pub(crate) fn restore_native_statement_kind_with_callees(
    value: internal_models::NativeStatementKind,
    callees: &mut impl FnMut(internal_models::NativeCallee) -> Result<crate::body::Callee, String>,
) -> Result<StatementKind, String> {
    Ok(match value {
        internal_models::NativeStatementKind::Assign(field0, field1) => StatementKind::Assign(
            restore_native_place(field0)?,
            restore_native_rvalue_with_callees(field1, callees)?,
        ),
        internal_models::NativeStatementKind::StorageLive(field0) => StatementKind::StorageLive(field0),
        internal_models::NativeStatementKind::StorageDead(field0) => StatementKind::StorageDead(field0),
    })
}

/// Borrow each Place fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_place(value: &Place) -> Result<internal_models::NativePlace, String> {
    let Place {
        local,
        projection,
        span,
    } = value;
    Ok(internal_models::NativePlace {
        local: *local,
        projection: capture_native_projection(projection)?,
        span: capture_native_source_span(span)?,
    })
}

/// Move admitted Place facts into the native owner without parsing or retaining a second document.
pub fn restore_native_place(value: internal_models::NativePlace) -> Result<Place, String> {
    Ok(Place {
        local: value.local,
        projection: restore_native_projection(value.projection)?,
        span: restore_native_source_span(value.span)?,
    })
}

/// Borrow each Projection fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_projection(value: &Projection) -> Result<internal_models::NativeProjection, String> {
    Ok(match value {
        Projection::Whole => internal_models::NativeProjection::Whole,
        Projection::NumericValue(field0) => {
            internal_models::NativeProjection::NumericValue(crate::capture_native_type(field0)?)
        }
        Projection::Value => internal_models::NativeProjection::Value,
        Projection::Overflow => internal_models::NativeProjection::Overflow,
        Projection::VariantField(field0, field1, field2) => {
            internal_models::NativeProjection::VariantField(*field0, *field1, crate::capture_native_type(field2)?)
        }
        Projection::Field(field0, field1) => {
            internal_models::NativeProjection::Field(*field0, crate::capture_native_type(field1)?)
        }
        Projection::Deref(field0) => internal_models::NativeProjection::Deref(crate::capture_native_type(field0)?),
        Projection::DerefField(field0, field1) => {
            internal_models::NativeProjection::DerefField(*field0, crate::capture_native_type(field1)?)
        }
        Projection::Fields(field0) => internal_models::NativeProjection::Fields(
            field0
                .iter()
                .map(capture_native_field_projection)
                .collect::<Result<_, String>>()?,
        ),
        Projection::DerefFields(field0) => internal_models::NativeProjection::DerefFields(
            field0
                .iter()
                .map(capture_native_field_projection)
                .collect::<Result<_, String>>()?,
        ),
    })
}

/// Move admitted Projection facts into the native owner without parsing or retaining a second document.
pub fn restore_native_projection(value: internal_models::NativeProjection) -> Result<Projection, String> {
    Ok(match value {
        internal_models::NativeProjection::Whole => Projection::Whole,
        internal_models::NativeProjection::NumericValue(field0) => {
            Projection::NumericValue(crate::restore_native_type(field0)?)
        }
        internal_models::NativeProjection::Value => Projection::Value,
        internal_models::NativeProjection::Overflow => Projection::Overflow,
        internal_models::NativeProjection::VariantField(field0, field1, field2) => {
            Projection::VariantField(field0, field1, crate::restore_native_type(field2)?)
        }
        internal_models::NativeProjection::Field(field0, field1) => {
            Projection::Field(field0, crate::restore_native_type(field1)?)
        }
        internal_models::NativeProjection::Deref(field0) => Projection::Deref(crate::restore_native_type(field0)?),
        internal_models::NativeProjection::DerefField(field0, field1) => {
            Projection::DerefField(field0, crate::restore_native_type(field1)?)
        }
        internal_models::NativeProjection::Fields(field0) => Projection::Fields(
            field0
                .into_iter()
                .map(restore_native_field_projection)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeProjection::DerefFields(field0) => Projection::DerefFields(
            field0
                .into_iter()
                .map(restore_native_field_projection)
                .collect::<Result<_, String>>()?,
        ),
    })
}

/// Borrow each FieldProjection fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_field_projection(
    value: &FieldProjection,
) -> Result<internal_models::NativeFieldProjection, String> {
    let FieldProjection {
        slot,
        ty,
        variant,
        dereferences,
    } = value;
    Ok(internal_models::NativeFieldProjection {
        slot: *slot,
        ty: crate::capture_native_type(ty)?,
        variant: *variant,
        dereferences: *dereferences,
    })
}

/// Move admitted FieldProjection facts into the native owner without parsing or retaining a second document.
pub fn restore_native_field_projection(
    value: internal_models::NativeFieldProjection,
) -> Result<FieldProjection, String> {
    Ok(FieldProjection {
        slot: value.slot,
        ty: crate::restore_native_type(value.ty)?,
        variant: value.variant,
        dereferences: value.dereferences,
    })
}

/// Borrow each Rvalue fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_rvalue(value: &Rvalue) -> Result<internal_models::NativeRvalue, String> {
    capture_native_rvalue_with_callees(value, &mut capture_native_callee)
}

/// Transfer the same complete facts while the owning file supplies each shape-bearing callee boundary.
pub(crate) fn capture_native_rvalue_with_callees(
    value: &Rvalue,
    callees: &mut impl FnMut(&crate::body::Callee) -> Result<internal_models::NativeCallee, String>,
) -> Result<internal_models::NativeRvalue, String> {
    let Rvalue { kind, span } = value;
    Ok(internal_models::NativeRvalue {
        kind: capture_native_rvalue_kind_with_callees(kind, callees)?,
        span: capture_native_source_span(span)?,
    })
}

/// Move admitted Rvalue facts into the native owner without parsing or retaining a second document.
pub fn restore_native_rvalue(value: internal_models::NativeRvalue) -> Result<Rvalue, String> {
    restore_native_rvalue_with_callees(value, &mut restore_native_callee)
}

/// Transfer the same complete facts while the owning file supplies each shape-bearing callee boundary.
pub(crate) fn restore_native_rvalue_with_callees(
    value: internal_models::NativeRvalue,
    callees: &mut impl FnMut(internal_models::NativeCallee) -> Result<crate::body::Callee, String>,
) -> Result<Rvalue, String> {
    Ok(Rvalue {
        kind: restore_native_rvalue_kind_with_callees(value.kind, callees)?,
        span: restore_native_source_span(value.span)?,
    })
}

/// Borrow each RvalueKind fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_rvalue_kind(value: &RvalueKind) -> Result<internal_models::NativeRvalueKind, String> {
    capture_native_rvalue_kind_with_callees(value, &mut capture_native_callee)
}

/// Transfer the same complete facts while the owning file supplies each shape-bearing callee boundary.
pub(crate) fn capture_native_rvalue_kind_with_callees(
    value: &RvalueKind,
    callees: &mut impl FnMut(&crate::body::Callee) -> Result<internal_models::NativeCallee, String>,
) -> Result<internal_models::NativeRvalueKind, String> {
    Ok(match value {
        RvalueKind::Use(field0) => internal_models::NativeRvalueKind::Use(capture_native_operand(field0)?),
        RvalueKind::NativeAlias(field0, field1, field2) => internal_models::NativeRvalueKind::NativeAlias(
            capture_native_operand(field0)?,
            crate::capture_native_type(field1)?,
            crate::capture_native_type(field2)?,
        ),
        RvalueKind::UnitFunction(field0) => internal_models::NativeRvalueKind::UnitFunction(field0.clone()),
        RvalueKind::FrozenText(field0) => {
            internal_models::NativeRvalueKind::FrozenText(capture_native_operand(field0)?)
        }
        RvalueKind::FrozenBytes(field0) => internal_models::NativeRvalueKind::FrozenBytes(field0.clone()),
        RvalueKind::FrozenCollection(field0, field1) => internal_models::NativeRvalueKind::FrozenCollection(
            crate::capture_native_type(field0)?,
            field1
                .iter()
                .map(capture_native_frozen_value)
                .collect::<Result<_, String>>()?,
        ),
        RvalueKind::Binary(field0, field1, field2) => internal_models::NativeRvalueKind::Binary(
            capture_native_binary_op(field0)?,
            capture_native_operand(field1)?,
            capture_native_operand(field2)?,
        ),
        RvalueKind::Unary(field0, field1) => {
            internal_models::NativeRvalueKind::Unary(capture_native_unary_op(field0)?, capture_native_operand(field1)?)
        }
        RvalueKind::NumericCast(field0, field1, field2) => internal_models::NativeRvalueKind::NumericCast(
            capture_native_operand(field0)?,
            crate::capture_native_type(field1)?,
            crate::capture_native_type(field2)?,
        ),
        RvalueKind::IntToFloat(field0) => {
            internal_models::NativeRvalueKind::IntToFloat(capture_native_operand(field0)?)
        }
        RvalueKind::FloatToInt(field0) => {
            internal_models::NativeRvalueKind::FloatToInt(capture_native_operand(field0)?)
        }
        RvalueKind::BoolToInt(field0) => internal_models::NativeRvalueKind::BoolToInt(capture_native_operand(field0)?),
        RvalueKind::Array(field0) => internal_models::NativeRvalueKind::Array(
            field0
                .iter()
                .map(capture_native_operand)
                .collect::<Result<_, String>>()?,
        ),
        RvalueKind::Enum(field0, field1, field2) => internal_models::NativeRvalueKind::Enum(
            *field0,
            *field1,
            field2
                .iter()
                .map(capture_native_operand)
                .collect::<Result<_, String>>()?,
        ),
        RvalueKind::Discriminant(field0) => {
            internal_models::NativeRvalueKind::Discriminant(capture_native_place(field0)?)
        }
        RvalueKind::TagToInt(field0) => internal_models::NativeRvalueKind::TagToInt(capture_native_operand(field0)?),
        RvalueKind::Model(field0, field1) => internal_models::NativeRvalueKind::Model(
            *field0,
            field1
                .iter()
                .map(capture_native_operand)
                .collect::<Result<_, String>>()?,
        ),
        RvalueKind::Tuple(field0) => internal_models::NativeRvalueKind::Tuple(
            field0
                .iter()
                .map(capture_native_operand)
                .collect::<Result<_, String>>()?,
        ),
        RvalueKind::Range(field0) => internal_models::NativeRvalueKind::Range(
            field0
                .iter()
                .map(capture_native_operand)
                .collect::<Result<_, String>>()?,
        ),
        RvalueKind::Borrow(field0) => internal_models::NativeRvalueKind::Borrow(capture_native_place(field0)?),
        RvalueKind::MutBorrow(field0) => internal_models::NativeRvalueKind::MutBorrow(capture_native_place(field0)?),
        RvalueKind::UnsizeSlice(field0) => {
            internal_models::NativeRvalueKind::UnsizeSlice(capture_native_operand(field0)?)
        }
        RvalueKind::UnsizeTraitObject(field0, field1, field2) => internal_models::NativeRvalueKind::UnsizeTraitObject(
            capture_native_operand(field0)?,
            crate::capture_native_type(field1)?,
            crate::capture_native_type(field2)?,
        ),
        RvalueKind::FunctionItem(field0) => internal_models::NativeRvalueKind::FunctionItem(callees(field0)?),
        RvalueKind::ReifyFunction(field0) => {
            internal_models::NativeRvalueKind::ReifyFunction(capture_native_operand(field0)?)
        }
        RvalueKind::FunctionAddress(field0) => {
            internal_models::NativeRvalueKind::FunctionAddress(capture_native_operand(field0)?)
        }
        RvalueKind::ClosureObject(field0) => {
            internal_models::NativeRvalueKind::ClosureObject(capture_native_place(field0)?)
        }
        RvalueKind::IsVariant(field0, field1) => {
            internal_models::NativeRvalueKind::IsVariant(capture_native_place(field0)?, *field1)
        }
        RvalueKind::RawAddressOf(field0, field1) => {
            internal_models::NativeRvalueKind::RawAddressOf(capture_native_place(field0)?, *field1)
        }
        RvalueKind::PointerCast(field0, field1) => internal_models::NativeRvalueKind::PointerCast(
            capture_native_operand(field0)?,
            crate::capture_native_type(field1)?,
        ),
        RvalueKind::PointerOffset(field0, field1) => internal_models::NativeRvalueKind::PointerOffset(
            capture_native_operand(field0)?,
            capture_native_operand(field1)?,
        ),
        RvalueKind::PointerAddress(field0) => {
            internal_models::NativeRvalueKind::PointerAddress(capture_native_operand(field0)?)
        }
        RvalueKind::OpenModel(field0, field1) => internal_models::NativeRvalueKind::OpenModel(
            field0.clone(),
            field1
                .iter()
                .map(capture_native_operand)
                .collect::<Result<_, String>>()?,
        ),
    })
}

/// Move admitted RvalueKind facts into the native owner without parsing or retaining a second document.
pub fn restore_native_rvalue_kind(value: internal_models::NativeRvalueKind) -> Result<RvalueKind, String> {
    restore_native_rvalue_kind_with_callees(value, &mut restore_native_callee)
}

/// Transfer the same complete facts while the owning file supplies each shape-bearing callee boundary.
pub(crate) fn restore_native_rvalue_kind_with_callees(
    value: internal_models::NativeRvalueKind,
    callees: &mut impl FnMut(internal_models::NativeCallee) -> Result<crate::body::Callee, String>,
) -> Result<RvalueKind, String> {
    Ok(match value {
        internal_models::NativeRvalueKind::Use(field0) => RvalueKind::Use(restore_native_operand(field0)?),
        internal_models::NativeRvalueKind::NativeAlias(field0, field1, field2) => RvalueKind::NativeAlias(
            restore_native_operand(field0)?,
            crate::restore_native_type(field1)?,
            crate::restore_native_type(field2)?,
        ),
        internal_models::NativeRvalueKind::UnitFunction(field0) => RvalueKind::UnitFunction(field0),
        internal_models::NativeRvalueKind::FrozenText(field0) => {
            RvalueKind::FrozenText(restore_native_operand(field0)?)
        }
        internal_models::NativeRvalueKind::FrozenBytes(field0) => RvalueKind::FrozenBytes(field0),
        internal_models::NativeRvalueKind::FrozenCollection(field0, field1) => RvalueKind::FrozenCollection(
            crate::restore_native_type(field0)?,
            field1
                .into_iter()
                .map(restore_native_frozen_value)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeRvalueKind::Binary(field0, field1, field2) => RvalueKind::Binary(
            restore_native_binary_op(field0)?,
            restore_native_operand(field1)?,
            restore_native_operand(field2)?,
        ),
        internal_models::NativeRvalueKind::Unary(field0, field1) => {
            RvalueKind::Unary(restore_native_unary_op(field0)?, restore_native_operand(field1)?)
        }
        internal_models::NativeRvalueKind::NumericCast(field0, field1, field2) => RvalueKind::NumericCast(
            restore_native_operand(field0)?,
            crate::restore_native_type(field1)?,
            crate::restore_native_type(field2)?,
        ),
        internal_models::NativeRvalueKind::IntToFloat(field0) => {
            RvalueKind::IntToFloat(restore_native_operand(field0)?)
        }
        internal_models::NativeRvalueKind::FloatToInt(field0) => {
            RvalueKind::FloatToInt(restore_native_operand(field0)?)
        }
        internal_models::NativeRvalueKind::BoolToInt(field0) => RvalueKind::BoolToInt(restore_native_operand(field0)?),
        internal_models::NativeRvalueKind::Array(field0) => RvalueKind::Array(
            field0
                .into_iter()
                .map(restore_native_operand)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeRvalueKind::Enum(field0, field1, field2) => RvalueKind::Enum(
            field0,
            field1,
            field2
                .into_iter()
                .map(restore_native_operand)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeRvalueKind::Discriminant(field0) => {
            RvalueKind::Discriminant(restore_native_place(field0)?)
        }
        internal_models::NativeRvalueKind::TagToInt(field0) => RvalueKind::TagToInt(restore_native_operand(field0)?),
        internal_models::NativeRvalueKind::Model(field0, field1) => RvalueKind::Model(
            field0,
            field1
                .into_iter()
                .map(restore_native_operand)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeRvalueKind::Tuple(field0) => RvalueKind::Tuple(
            field0
                .into_iter()
                .map(restore_native_operand)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeRvalueKind::Range(field0) => RvalueKind::Range(
            field0
                .into_iter()
                .map(restore_native_operand)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeRvalueKind::Borrow(field0) => RvalueKind::Borrow(restore_native_place(field0)?),
        internal_models::NativeRvalueKind::MutBorrow(field0) => RvalueKind::MutBorrow(restore_native_place(field0)?),
        internal_models::NativeRvalueKind::UnsizeSlice(field0) => {
            RvalueKind::UnsizeSlice(restore_native_operand(field0)?)
        }
        internal_models::NativeRvalueKind::UnsizeTraitObject(field0, field1, field2) => RvalueKind::UnsizeTraitObject(
            restore_native_operand(field0)?,
            crate::restore_native_type(field1)?,
            crate::restore_native_type(field2)?,
        ),
        internal_models::NativeRvalueKind::FunctionItem(field0) => RvalueKind::FunctionItem(callees(field0)?),
        internal_models::NativeRvalueKind::ReifyFunction(field0) => {
            RvalueKind::ReifyFunction(restore_native_operand(field0)?)
        }
        internal_models::NativeRvalueKind::FunctionAddress(field0) => {
            RvalueKind::FunctionAddress(restore_native_operand(field0)?)
        }
        internal_models::NativeRvalueKind::ClosureObject(field0) => {
            RvalueKind::ClosureObject(restore_native_place(field0)?)
        }
        internal_models::NativeRvalueKind::IsVariant(field0, field1) => {
            RvalueKind::IsVariant(restore_native_place(field0)?, field1)
        }
        internal_models::NativeRvalueKind::RawAddressOf(field0, field1) => {
            RvalueKind::RawAddressOf(restore_native_place(field0)?, field1)
        }
        internal_models::NativeRvalueKind::PointerCast(field0, field1) => {
            RvalueKind::PointerCast(restore_native_operand(field0)?, crate::restore_native_type(field1)?)
        }
        internal_models::NativeRvalueKind::PointerOffset(field0, field1) => {
            RvalueKind::PointerOffset(restore_native_operand(field0)?, restore_native_operand(field1)?)
        }
        internal_models::NativeRvalueKind::PointerAddress(field0) => {
            RvalueKind::PointerAddress(restore_native_operand(field0)?)
        }
        internal_models::NativeRvalueKind::OpenModel(field0, field1) => RvalueKind::OpenModel(
            field0,
            field1
                .into_iter()
                .map(restore_native_operand)
                .collect::<Result<_, String>>()?,
        ),
    })
}

/// Borrow each Operand fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_operand(value: &Operand) -> Result<internal_models::NativeOperand, String> {
    let Operand { kind, span } = value;
    Ok(internal_models::NativeOperand {
        kind: capture_native_operand_kind(kind)?,
        span: capture_native_source_span(span)?,
    })
}

/// Move admitted Operand facts into the native owner without parsing or retaining a second document.
pub fn restore_native_operand(value: internal_models::NativeOperand) -> Result<Operand, String> {
    Ok(Operand {
        kind: restore_native_operand_kind(value.kind)?,
        span: restore_native_source_span(value.span)?,
    })
}

/// Borrow each OperandKind fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_operand_kind(value: &OperandKind) -> Result<internal_models::NativeOperandKind, String> {
    Ok(match value {
        OperandKind::Copy(field0) => internal_models::NativeOperandKind::Copy(capture_native_place(field0)?),
        OperandKind::Move(field0) => internal_models::NativeOperandKind::Move(capture_native_place(field0)?),
        OperandKind::Literal(field0) => internal_models::NativeOperandKind::Literal(capture_native_constant(field0)?),
    })
}

/// Move admitted OperandKind facts into the native owner without parsing or retaining a second document.
pub fn restore_native_operand_kind(value: internal_models::NativeOperandKind) -> Result<OperandKind, String> {
    Ok(match value {
        internal_models::NativeOperandKind::Copy(field0) => OperandKind::Copy(restore_native_place(field0)?),
        internal_models::NativeOperandKind::Move(field0) => OperandKind::Move(restore_native_place(field0)?),
        internal_models::NativeOperandKind::Literal(field0) => OperandKind::Literal(restore_native_constant(field0)?),
    })
}

/// Borrow each Constant fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_constant(value: &Constant) -> Result<internal_models::NativeConstant, String> {
    Ok(match value {
        Constant::Numeric(field0, field1) => {
            internal_models::NativeConstant::Numeric(field0.clone(), crate::capture_native_type(field1)?)
        }
        Constant::RustItem(field0, field1) => {
            internal_models::NativeConstant::RustItem(field0.clone(), crate::capture_native_type(field1)?)
        }
        Constant::Int(field0) => internal_models::NativeConstant::Int(*field0),
        Constant::Float(field0) => internal_models::NativeConstant::Float(*field0),
        Constant::Bool(field0) => internal_models::NativeConstant::Bool(*field0),
        Constant::Unit => internal_models::NativeConstant::Unit,
        Constant::TypeToken(field0) => internal_models::NativeConstant::TypeToken(
            field0
                .iter()
                .map(crate::capture_native_type)
                .collect::<Result<_, String>>()?,
        ),
        Constant::Text(field0) => internal_models::NativeConstant::Text(field0.clone()),
    })
}

/// Move admitted Constant facts into the native owner without parsing or retaining a second document.
pub fn restore_native_constant(value: internal_models::NativeConstant) -> Result<Constant, String> {
    Ok(match value {
        internal_models::NativeConstant::Numeric(field0, field1) => {
            Constant::Numeric(field0, crate::restore_native_type(field1)?)
        }
        internal_models::NativeConstant::RustItem(field0, field1) => {
            Constant::RustItem(field0, crate::restore_native_type(field1)?)
        }
        internal_models::NativeConstant::Int(field0) => Constant::Int(field0),
        internal_models::NativeConstant::Float(field0) => Constant::Float(field0),
        internal_models::NativeConstant::Bool(field0) => Constant::Bool(field0),
        internal_models::NativeConstant::Unit => Constant::Unit,
        internal_models::NativeConstant::TypeToken(field0) => Constant::TypeToken(
            field0
                .into_iter()
                .map(crate::restore_native_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeConstant::Text(field0) => Constant::Text(field0),
    })
}

/// Borrow each FrozenValue fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_frozen_value(value: &FrozenValue) -> Result<internal_models::NativeFrozenValue, String> {
    Ok(match value {
        FrozenValue::Scalar(field0) => internal_models::NativeFrozenValue::Scalar(capture_native_constant(field0)?),
        FrozenValue::Bytes(field0) => internal_models::NativeFrozenValue::Bytes(field0.clone()),
        FrozenValue::Collection(field0, field1) => internal_models::NativeFrozenValue::Collection(
            crate::capture_native_type(field0)?,
            field1
                .iter()
                .map(capture_native_frozen_value)
                .collect::<Result<_, String>>()?,
        ),
    })
}

/// Move admitted FrozenValue facts into the native owner without parsing or retaining a second document.
pub fn restore_native_frozen_value(value: internal_models::NativeFrozenValue) -> Result<FrozenValue, String> {
    Ok(match value {
        internal_models::NativeFrozenValue::Scalar(field0) => FrozenValue::Scalar(restore_native_constant(field0)?),
        internal_models::NativeFrozenValue::Bytes(field0) => FrozenValue::Bytes(field0),
        internal_models::NativeFrozenValue::Collection(field0, field1) => FrozenValue::Collection(
            crate::restore_native_type(field0)?,
            field1
                .into_iter()
                .map(restore_native_frozen_value)
                .collect::<Result<_, String>>()?,
        ),
    })
}

/// Borrow each BinaryOp fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_binary_op(value: &BinaryOp) -> Result<internal_models::NativeBinaryOp, String> {
    Ok(match value {
        BinaryOp::Add => internal_models::NativeBinaryOp::Add,
        BinaryOp::Subtract => internal_models::NativeBinaryOp::Subtract,
        BinaryOp::Multiply => internal_models::NativeBinaryOp::Multiply,
        BinaryOp::Divide => internal_models::NativeBinaryOp::Divide,
        BinaryOp::Equal => internal_models::NativeBinaryOp::Equal,
        BinaryOp::NotEqual => internal_models::NativeBinaryOp::NotEqual,
        BinaryOp::Less => internal_models::NativeBinaryOp::Less,
        BinaryOp::LessEqual => internal_models::NativeBinaryOp::LessEqual,
        BinaryOp::Greater => internal_models::NativeBinaryOp::Greater,
        BinaryOp::GreaterEqual => internal_models::NativeBinaryOp::GreaterEqual,
        BinaryOp::BitAnd => internal_models::NativeBinaryOp::BitAnd,
        BinaryOp::BitOr => internal_models::NativeBinaryOp::BitOr,
        BinaryOp::BitXor => internal_models::NativeBinaryOp::BitXor,
        BinaryOp::ShiftLeft => internal_models::NativeBinaryOp::ShiftLeft,
        BinaryOp::ShiftRight => internal_models::NativeBinaryOp::ShiftRight,
    })
}

/// Move admitted BinaryOp facts into the native owner without parsing or retaining a second document.
pub fn restore_native_binary_op(value: internal_models::NativeBinaryOp) -> Result<BinaryOp, String> {
    Ok(match value {
        internal_models::NativeBinaryOp::Add => BinaryOp::Add,
        internal_models::NativeBinaryOp::Subtract => BinaryOp::Subtract,
        internal_models::NativeBinaryOp::Multiply => BinaryOp::Multiply,
        internal_models::NativeBinaryOp::Divide => BinaryOp::Divide,
        internal_models::NativeBinaryOp::Equal => BinaryOp::Equal,
        internal_models::NativeBinaryOp::NotEqual => BinaryOp::NotEqual,
        internal_models::NativeBinaryOp::Less => BinaryOp::Less,
        internal_models::NativeBinaryOp::LessEqual => BinaryOp::LessEqual,
        internal_models::NativeBinaryOp::Greater => BinaryOp::Greater,
        internal_models::NativeBinaryOp::GreaterEqual => BinaryOp::GreaterEqual,
        internal_models::NativeBinaryOp::BitAnd => BinaryOp::BitAnd,
        internal_models::NativeBinaryOp::BitOr => BinaryOp::BitOr,
        internal_models::NativeBinaryOp::BitXor => BinaryOp::BitXor,
        internal_models::NativeBinaryOp::ShiftLeft => BinaryOp::ShiftLeft,
        internal_models::NativeBinaryOp::ShiftRight => BinaryOp::ShiftRight,
    })
}

/// Borrow each UnaryOp fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_unary_op(value: &UnaryOp) -> Result<internal_models::NativeUnaryOp, String> {
    Ok(match value {
        UnaryOp::Not => internal_models::NativeUnaryOp::Not,
        UnaryOp::Negate => internal_models::NativeUnaryOp::Negate,
        UnaryOp::Invert => internal_models::NativeUnaryOp::Invert,
    })
}

/// Move admitted UnaryOp facts into the native owner without parsing or retaining a second document.
pub fn restore_native_unary_op(value: internal_models::NativeUnaryOp) -> Result<UnaryOp, String> {
    Ok(match value {
        internal_models::NativeUnaryOp::Not => UnaryOp::Not,
        internal_models::NativeUnaryOp::Negate => UnaryOp::Negate,
        internal_models::NativeUnaryOp::Invert => UnaryOp::Invert,
    })
}

/// Borrow each SourceSpan fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_source_span(value: &SourceSpan) -> Result<internal_models::NativeSourceSpan, String> {
    let SourceSpan { file, line, column } = value;
    Ok(internal_models::NativeSourceSpan {
        file: file.as_str().to_owned(),
        line: *line,
        column: *column,
    })
}

/// Move admitted SourceSpan facts into the native owner without parsing or retaining a second document.
pub fn restore_native_source_span(value: internal_models::NativeSourceSpan) -> Result<SourceSpan, String> {
    Ok(SourceSpan {
        file: crate::span_file::SpanFile::decoded(&value.file),
        line: value.line,
        column: value.column,
    })
}

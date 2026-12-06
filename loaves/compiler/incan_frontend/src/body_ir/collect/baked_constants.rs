//! Project evaluated const data into the checked types that own its fields.

use incan_lang::lang::types::collections::CollectionTypeId;
use incan_lang::lang::types::numerics::{NumericFamily, NumericTypeId, info_for};
use incan_semantics_core::body_ir::{self as bir, TypedNumericConstant};
use incan_semantics_core::{CanonicalSymbolId, IncanPrimitiveType, IncanType};

use crate::symbols::ResolvedType;
use crate::typechecker::{BakedConst, ConstValue, TypeCheckInfo};

/// Retain a checked tuple or frozen collection without evaluating its expressions a second time.
pub(super) fn retained(
    value: &BakedConst,
    ty: &IncanType,
    facts: &TypeCheckInfo,
    nominals: &[bir::NominalDeclaration],
) -> Option<bir::Constant> {
    match value {
        BakedConst::Scalar(value) => scalar(value, ty),
        BakedConst::None => Some(bir::Constant::None),
        BakedConst::WideInteger(value, false) => numeric(*value, ty),
        BakedConst::WideInteger(value, true) => {
            let IncanType::Primitive(IncanPrimitiveType::Numeric(kind)) = ty else {
                return None;
            };
            if info_for(*kind).family != NumericFamily::SignedInteger {
                return None;
            }
            let value = if *value == i128::MIN.unsigned_abs() {
                i128::MIN
            } else {
                i128::try_from(*value).ok()?.checked_neg()?
            };
            Some(bir::Constant::TypedNumeric(TypedNumericConstant::Signed {
                kind: *kind,
                value,
            }))
        }
        BakedConst::Sequence(values) => {
            let types = match ty {
                IncanType::Tuple(types) if types.len() == values.len() && types.len() != 1 => types.as_slice(),
                _ => match ty.collection()? {
                    (CollectionTypeId::FrozenList | CollectionTypeId::FrozenSet, elements) if elements.len() == 1 => {
                        elements
                    }
                    (CollectionTypeId::FrozenDict, elements) if elements.len() == 2 => elements,
                    _ => return None,
                },
            };
            if !types.is_empty() && !values.len().is_multiple_of(types.len()) {
                return None;
            }
            let elements = types
                .iter()
                .cycle()
                .zip(values)
                .map(|(ty, value)| retained(value, ty, facts, nominals))
                .collect::<Option<Vec<_>>>()?;
            Some(bir::Constant::FrozenAggregate(ty.clone(), elements))
        }
        BakedConst::Model(owner, fields) => {
            let declaration = nominal(owner, nominals)?;
            let values = declaration
                .fields
                .iter()
                .zip(&declaration.field_types)
                .map(|(field, ty)| {
                    let initializer = fields.get(field)?;
                    retained(initializer, ty, facts, nominals)
                })
                .collect::<Option<Vec<_>>>()?;
            let carrier = IncanType::Named(declaration.carrier_name());
            Some(bir::Constant::FrozenAggregate(carrier, values))
        }
        BakedConst::Newtype(owner, value) => {
            let declaration = nominal(owner, nominals)?;
            let ingress = facts.declarations.newtype_construction.get(owner)?;
            if ingress.checked_constructor.is_some() || !ingress.constraints.is_empty() {
                return None;
            }
            let [field] = declaration.field_types.as_slice() else {
                return None;
            };
            let field = checked_newtype_payload(value, field)?;
            let carrier = IncanType::Named(declaration.carrier_name());
            Some(bir::Constant::FrozenAggregate(carrier, vec![field]))
        }
    }
}

/// Publish a numeric newtype value through its exact physical constructor and already evaluated payload.
pub(super) fn numeric_newtype(
    owner: &CanonicalSymbolId,
    value: &TypedNumericConstant,
    facts: &TypeCheckInfo,
    nominals: &[bir::NominalDeclaration],
) -> Option<bir::Constant> {
    let declaration = nominal(owner, nominals)?;
    let ingress = facts.declarations.newtype_construction.get(owner)?;
    if ingress.checked_constructor.is_some() || !ingress.constraints.is_empty() {
        return None;
    }
    let value = bir::NumericNewtypeConstant {
        constructor: bir::ConstructorTarget {
            name: declaration.name.clone(),
            canonical: Some(owner.clone()),
            direct_declaration_id: Some(declaration.direct_declaration_id.clone()),
            canonical_field_layout: Some(declaration.fields.clone()),
            binding: bir::ArgumentBinding::resolved_positional(1),
        },
        value: value.clone(),
    };
    value
        .matches_layout(declaration)
        .then(|| bir::Constant::NumericNewtype(Box::new(value)))
}

/// Preserve the numeric payload only at the exact field type the declaration owns.
fn checked_newtype_payload(value: &TypedNumericConstant, field: &IncanType) -> Option<bir::Constant> {
    if let TypedNumericConstant::Signed {
        kind: NumericTypeId::I64,
        value,
    } = value
        && *field == IncanType::Primitive(IncanPrimitiveType::Int)
    {
        return i64::try_from(*value).ok().map(bir::Constant::Int);
    }
    let (TypedNumericConstant::Signed { kind, .. } | TypedNumericConstant::Unsigned { kind, .. }) = value else {
        return None;
    };
    (*field == IncanType::Primitive(IncanPrimitiveType::Numeric(*kind)))
        .then(|| bir::Constant::TypedNumeric(value.clone()))
}

/// Resolve the authenticated constructor owner, never an equal source spelling.
fn nominal<'a>(
    owner: &CanonicalSymbolId,
    nominals: &'a [bir::NominalDeclaration],
) -> Option<&'a bir::NominalDeclaration> {
    let mut matched = nominals.iter().filter(|declaration| declaration.canonical == *owner);
    let declaration = matched.next()?;
    matched.next().is_none().then_some(declaration)
}

/// Convert an evaluated scalar at the exact placement type proven by the checker.
fn scalar(value: &ConstValue, ty: &IncanType) -> Option<bir::Constant> {
    match value {
        ConstValue::Int(value) => match ty {
            IncanType::Primitive(IncanPrimitiveType::Numeric(kind))
                if matches!(info_for(*kind).family, NumericFamily::SignedInteger) =>
            {
                Some(bir::Constant::TypedNumeric(TypedNumericConstant::Signed {
                    kind: *kind,
                    value: i128::from(*value),
                }))
            }
            IncanType::Primitive(IncanPrimitiveType::Numeric(_)) => numeric(u128::try_from(*value).ok()?, ty),
            IncanType::Primitive(IncanPrimitiveType::Float) => Some(bir::Constant::Float(value.to_string())),
            _ => Some(bir::Constant::Int(*value)),
        },
        ConstValue::Float(value) => {
            let numeric = match ty {
                IncanType::Primitive(IncanPrimitiveType::Numeric(kind)) => Some(ResolvedType::from_numeric_id(*kind)),
                _ => None,
            };
            Some(evaluated_float(*value, numeric.as_ref()))
        }
        ConstValue::Bool(value) => Some(bir::Constant::Bool(*value)),
        ConstValue::FrozenStr(value) => Some(bir::Constant::FrozenStr(value.clone())),
        ConstValue::FrozenBytes(value) => Some(bir::Constant::Bytes(value.clone())),
    }
}

/// Keep an evaluated float in the checked IEEE carrier when publishing either a scalar or a baked element.
pub(super) fn evaluated_float(value: f64, ty: Option<&ResolvedType>) -> bir::Constant {
    match ty {
        Some(ResolvedType::Numeric(NumericTypeId::F32)) => bir::Constant::TypedNumeric(TypedNumericConstant::F32 {
            bits: (value as f32).to_bits(),
        }),
        _ => bir::Constant::Float(value.to_string()),
    }
}

/// Preserve the complete numeric payload of a checked constructor or an exact-width field.
fn numeric(value: u128, ty: &IncanType) -> Option<bir::Constant> {
    let IncanType::Primitive(IncanPrimitiveType::Numeric(kind)) = ty else {
        return (*ty == IncanType::Primitive(IncanPrimitiveType::Int))
            .then(|| i64::try_from(value).ok().map(bir::Constant::Int))
            .flatten();
    };
    let payload = match info_for(*kind).family {
        NumericFamily::SignedInteger => TypedNumericConstant::Signed {
            kind: *kind,
            value: i128::try_from(value).ok()?,
        },
        NumericFamily::UnsignedInteger => TypedNumericConstant::Unsigned { kind: *kind, value },
        _ if *kind == NumericTypeId::F64 => return Some(bir::Constant::Float(value.to_string())),
        _ => return None,
    };
    Some(bir::Constant::TypedNumeric(payload))
}

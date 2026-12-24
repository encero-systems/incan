//! Typed native-layout demands beside the checker record's legacy positional fields.

use super::{CheckedNativeLayout, CodecFault, NativeLayoutKind};
use internal_models_bindings::{IntegerValue, Value};

/// Crumb field identity of the complete ordered native-layout demand list.
pub(super) const FIELD: &[u8] = b"natlay";

/// Encode each owner once, with a closed unsigned kind independent of Rust enum layout.
pub(super) fn encode(demands: &[CheckedNativeLayout]) -> Value {
    Value::List(
        demands
            .iter()
            .map(|demand| {
                let kind = match demand.kind {
                    NativeLayoutKind::OpaqueCopy => 0_u8,
                    NativeLayoutKind::Struct => 1,
                    NativeLayoutKind::Enum => 2,
                };
                Value::Tuple(vec![
                    Value::Text(demand.owner.clone()),
                    Value::Integer(IntegerValue::Unsigned(u128::from(kind))),
                ])
            })
            .collect(),
    )
}

/// Decode the schema's exact owner/kind tuples; unknown tags and alternate integer domains are refused.
pub(super) fn decode(value: &Value) -> Result<Vec<CheckedNativeLayout>, CodecFault> {
    let Value::List(demands) = value else {
        return Err(CodecFault::Malformed);
    };
    if demands.len() > super::MAX_FIELDS {
        return Err(CodecFault::Limit);
    }
    demands
        .iter()
        .map(|demand| {
            let Value::Tuple(parts) = demand else {
                return Err(CodecFault::Malformed);
            };
            let [Value::Text(owner), Value::Integer(IntegerValue::Unsigned(kind))] = parts.as_slice() else {
                return Err(CodecFault::Malformed);
            };
            let kind = match kind {
                0 => NativeLayoutKind::OpaqueCopy,
                1 => NativeLayoutKind::Struct,
                2 => NativeLayoutKind::Enum,
                _ => return Err(CodecFault::Malformed),
            };
            Ok(CheckedNativeLayout {
                owner: owner.clone(),
                kind,
            })
        })
        .collect()
}

/// Bound native demands with the other checker fields and require one complete path per ordered owner.
pub(super) fn validate(demands: &[CheckedNativeLayout], remaining: usize) -> Result<(), CodecFault> {
    if demands.len() > remaining {
        return Err(CodecFault::Limit);
    }
    let mut previous = "";
    for demand in demands {
        if demand.owner.as_str() <= previous
            || !demand.owner.contains("::")
            || demand.owner.split("::").any(str::is_empty)
        {
            return Err(CodecFault::Malformed);
        }
        previous = &demand.owner;
    }
    Ok(())
}

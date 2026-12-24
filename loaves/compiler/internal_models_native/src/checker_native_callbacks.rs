//! Typed callback slots retained by the checker record's module-level native callable demands.

use super::{CheckedNativeCallback, CodecFault, MAX_FIELDS};
use internal_models_bindings::{IntegerValue, Value};

/// Crumb field identity of the complete ordered native callback list.
pub(super) const FIELD: &[u8] = b"natcbk";

/// Encode canonical owners and exact callback/type-argument slot pairs in the schema's unsigned domain.
pub(super) fn encode(demands: &[CheckedNativeCallback]) -> Value {
    Value::List(
        demands
            .iter()
            .map(|demand| {
                Value::Tuple(vec![
                    Value::Text(demand.owner.clone()),
                    Value::List(
                        demand
                            .slots
                            .iter()
                            .map(|&(parameter, argument)| Value::Tuple(vec![unsigned(parameter), unsigned(argument)]))
                            .collect(),
                    ),
                ])
            })
            .collect(),
    )
}

/// Emit one slot without depending on the host's pointer width.
fn unsigned(slot: u32) -> Value {
    Value::Integer(IntegerValue::Unsigned(u128::from(slot)))
}

/// Read a bounded u32 slot, rejecting signed, oversized and alternate logical values.
fn slot(value: &Value) -> Result<u32, CodecFault> {
    let Value::Integer(IntegerValue::Unsigned(value)) = value else {
        return Err(CodecFault::Malformed);
    };
    u32::try_from(*value).map_err(|_| CodecFault::Malformed)
}

/// Decode one bounded list of owner/slot-list tuples, without accepting a generic value tree as a demand.
pub(super) fn decode(value: &Value) -> Result<Vec<CheckedNativeCallback>, CodecFault> {
    let Value::List(demands) = value else {
        return Err(CodecFault::Malformed);
    };
    if demands.len() > MAX_FIELDS {
        return Err(CodecFault::Limit);
    }
    demands
        .iter()
        .map(|demand| {
            let Value::Tuple(parts) = demand else {
                return Err(CodecFault::Malformed);
            };
            let [Value::Text(owner), Value::List(slots)] = parts.as_slice() else {
                return Err(CodecFault::Malformed);
            };
            if slots.len() > MAX_FIELDS {
                return Err(CodecFault::Limit);
            }
            let slots = slots
                .iter()
                .map(|pair| {
                    let Value::Tuple(parts) = pair else {
                        return Err(CodecFault::Malformed);
                    };
                    let [parameter, argument] = parts.as_slice() else {
                        return Err(CodecFault::Malformed);
                    };
                    Ok((slot(parameter)?, slot(argument)?))
                })
                .collect::<Result<_, CodecFault>>()?;
            Ok(CheckedNativeCallback {
                owner: owner.clone(),
                slots,
            })
        })
        .collect()
}

/// Require ordered unique callees and parameter slots, with no empty or over-budget demand lists.
pub(super) fn validate(demands: &[CheckedNativeCallback], remaining: usize) -> Result<(), CodecFault> {
    if demands.len() > remaining {
        return Err(CodecFault::Limit);
    }
    let mut previous = "";
    for demand in demands {
        if demand.owner.as_str() <= previous
            || !demand.owner.contains("::")
            || demand.owner.split("::").any(str::is_empty)
            || demand.slots.is_empty()
            || demand.slots.len() > MAX_FIELDS
            || demand.slots.windows(2).any(|pair| pair[0].0 >= pair[1].0)
        {
            return Err(CodecFault::Malformed);
        }
        previous = &demand.owner;
    }
    Ok(())
}

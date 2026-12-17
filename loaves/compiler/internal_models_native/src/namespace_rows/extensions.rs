//! Complete defaulted fields for the selected checked declaration wire shapes.

use internal_models_bindings::{AbsentPolicy, Value, ValueField};

use super::{NamespaceShape, selector};
use crate::crumb_rows::field_value;
use crate::namespace_schema::{
    ARGUMENT_MODEL_BOUNDS, CALLABLE_RESULT_DEPENDENCY, INFERRED_MEMBER_COUNT, METHOD_READ_DECORATORS,
};

// These member and alternative selectors come from the checked namespace and callable-publication descriptions.
const FUNCTION_ALTERNATIVE: &[u8] = b"\xc8\x03\x71\x03\x02\xd5";
const TRAIT_DECLARATION: &[u8] = b"\x28\xe3\xe4\x79\xe0\x87";
const SUPERTRAITS: &[u8] = b"\x4b\x4a\x86\x41\x6d\x45";
const ARGUMENT_ZERO: &[u8] = b"\xcc\x1d\x0d\xe5\xa7\x73";
const PROJECTED_CALLABLE: &[u8] = b"\xc1\x58\x49\xab\x11\xdd";
const DECORATED_CALLABLE: &[u8] = b"\x80\xb1\x8c\x02\x9f\xb2";
const API_METHODS: &[u8] = b"\x3f\x38\x67\x31\x3a\x9d";
const CALLABLE_HEADER_FUNCTION: &[u8] = b"\x78\xf9\xac\x01\x8e\x55";
const TYPE_PARAMS: &[u8] = b"\x75\xe7\xe9\xde\xad\x7e";
const OWNER_TYPE_PARAM_BOUNDS: &[u8] = b"\xd7\x3a\xe8\xbf\xc3\x9e";

/// A description applies to every record of its type in the row. Supply empty fields to its other records only
/// when a checked value selected the extension. The Crumb writer encodes those defaults as absent.
pub(super) fn complete(value: &mut Value, shape: &NamespaceShape) -> Result<(), String> {
    if shape.result_dependencies || shape.method_reads || shape.argument_models || shape.inferred_members {
        complete_records(value, shape)?;
    }
    Ok(())
}

/// Find extension owners by the typed fields and alternatives that contain them.
fn complete_records(value: &mut Value, shape: &NamespaceShape) -> Result<(), String> {
    match value {
        Value::Record(fields) => {
            for field in fields {
                complete_field(field, shape)?;
                complete_records(&mut field.value, shape)?;
            }
        }
        Value::Enum(tag, fields) => {
            for field in fields {
                if shape.result_dependencies
                    && tag.as_slice() == FUNCTION_ALTERNATIVE
                    && field.identity == ARGUMENT_ZERO
                {
                    supply_empty(&mut field.value, CALLABLE_RESULT_DEPENDENCY)?;
                }
                if shape.inferred_members
                    && tag.as_slice() == TRAIT_DECLARATION
                    && field.identity == ARGUMENT_ZERO
                    && matches!(&field.value, Value::Record(members) if members.iter().any(|member| member.identity == SUPERTRAITS))
                {
                    supply_absent(
                        &mut field.value,
                        INFERRED_MEMBER_COUNT,
                        AbsentPolicy::NoneValue,
                        Value::NoneValue,
                    )?;
                }
                complete_type_params(field, shape)?;
                complete_records(&mut field.value, shape)?;
            }
        }
        Value::List(items) | Value::Tuple(items) | Value::Some(items) => {
            for item in items {
                complete_records(item, shape)?;
            }
        }
        Value::Map(entries) => {
            for entry in entries {
                complete_records(&mut entry.value, shape)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Complete the records referenced by callable and method fields. The method identity index uses a map, so its
/// `methods` selector never enters the API method list branch.
fn complete_field(field: &mut ValueField, shape: &NamespaceShape) -> Result<(), String> {
    complete_type_params(field, shape)?;
    if shape.result_dependencies {
        match (field.identity.as_slice(), &mut field.value) {
            (PROJECTED_CALLABLE | CALLABLE_HEADER_FUNCTION, value) => {
                supply_empty(value, CALLABLE_RESULT_DEPENDENCY)?;
            }
            (DECORATED_CALLABLE, Value::Some(items)) => {
                for item in items {
                    supply_empty(item, CALLABLE_RESULT_DEPENDENCY)?;
                }
            }
            _ => {}
        }
    }
    if shape.method_reads
        && field.identity == API_METHODS
        && let Value::List(methods) = &mut field.value
    {
        for method in methods {
            supply_empty(method, METHOD_READ_DECORATORS)?;
        }
    }
    Ok(())
}

/// Once a row uses the revised parameter description, each parameter without a projected obligation supplies None.
fn complete_type_params(field: &mut ValueField, shape: &NamespaceShape) -> Result<(), String> {
    if shape.argument_models
        && matches!(field.identity.as_slice(), TYPE_PARAMS | OWNER_TYPE_PARAM_BOUNDS)
        && let Value::List(parameters) = &mut field.value
    {
        for parameter in parameters {
            supply_absent(
                parameter,
                ARGUMENT_MODEL_BOUNDS,
                AbsentPolicy::NoneValue,
                Value::NoneValue,
            )?;
        }
    }
    Ok(())
}

/// Preserve a checked proof already present on a record and materialize the description's default otherwise.
fn supply_empty(value: &mut Value, identity: u64) -> Result<(), String> {
    supply_absent(value, identity, AbsentPolicy::Empty, Value::List(Vec::new()))
}

/// Complete a defaulted wire field without changing any proof already supplied by checking.
fn supply_absent(value: &mut Value, identity: u64, absent: AbsentPolicy, default: Value) -> Result<(), String> {
    let Value::Record(fields) = value else {
        return Err("checked namespace extension requires a record".into());
    };
    let selector = selector(identity)?;
    if !fields.iter().any(|field| field.identity == selector) {
        let mut field = field_value(&selector, default, true);
        field.absent = absent;
        fields.push(field);
    }
    Ok(())
}

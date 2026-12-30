//! Complete defaulted fields for the selected checked declaration wire shapes.

use internal_models_bindings::{AbsentPolicy, Value, ValueField};

use super::{NamespaceShape, selector};
use crate::crumb_rows::field_value;
use crate::namespace_schema::{CALLABLE_RESULT_DEPENDENCY, METHOD_READ_DECORATORS};

// These member and alternative selectors come from the checked namespace and callable-publication descriptions.
const FUNCTION_ALTERNATIVE: &[u8] = b"\xc8\x03\x71\x03\x02\xd5";
const ARGUMENT_ZERO: &[u8] = b"\xcc\x1d\x0d\xe5\xa7\x73";
const PROJECTED_CALLABLE: &[u8] = b"\xc1\x58\x49\xab\x11\xdd";
const PARAMETERS: &[u8] = b"\xa2\x0b\x52\xfa\xe5\x7c";
const PROJECTED_FUNCTION: &[u8] = b"\x99\x5c\x29\x0c\xb5\x9e";
const EMITTED_NAME: &[u8] = b"\xd4\x1a\x29\xea\x21\x71";
const DECORATED_CALLABLE: &[u8] = b"\x80\xb1\x8c\x02\x9f\xb2";
const API_METHODS: &[u8] = b"\x3f\x38\x67\x31\x3a\x9d";
const CALLABLE_HEADER_FUNCTION: &[u8] = b"\x78\xf9\xac\x01\x8e\x55";

/// A description applies to every record of its type in the row. Supply empty fields to its other records only
/// when a checked value selected the extension. The Crumb writer encodes those defaults as absent.
pub(super) fn complete(value: &mut Value, shape: &NamespaceShape) -> Result<(), String> {
    if shape.result_dependencies || shape.method_reads {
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
                    && let Value::Record(members) = &field.value
                    && members.iter().any(|member| member.identity == PARAMETERS)
                {
                    // A resolved function type uses the same alternative with a parameter-list payload; only a
                    // declaration record owns the result-dependency extension.
                    supply_empty(&mut field.value, CALLABLE_RESULT_DEPENDENCY)?;
                }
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
/// `methods` selector never enters the API method list branch. A package-internal default points to a callable's
/// identity, so its `callable` selector only receives the extension when the value has checked parameters.
fn complete_field(field: &mut ValueField, shape: &NamespaceShape) -> Result<(), String> {
    if shape.result_dependencies {
        match (field.identity.as_slice(), &mut field.value) {
            (PROJECTED_CALLABLE, Value::Record(members))
                if members.iter().any(|member| member.identity == PARAMETERS) =>
            {
                supply_empty(&mut field.value, CALLABLE_RESULT_DEPENDENCY)?;
            }
            (CALLABLE_HEADER_FUNCTION, Value::Record(members))
                if members.iter().any(|member| member.identity == PARAMETERS) =>
            {
                // A retained entry's `function` is an enum, rather than a callable header's declaration record.
                supply_empty(&mut field.value, CALLABLE_RESULT_DEPENDENCY)?;
            }
            (DECORATED_CALLABLE, Value::Some(items)) => {
                for item in items {
                    supply_empty(item, CALLABLE_RESULT_DEPENDENCY)?;
                }
            }
            (PROJECTED_FUNCTION, Value::Some(items)) => {
                // Install aliases carry FunctionExport. Checked API aliases carry a source projection without an
                // emitted name.
                for item in items {
                    if let Value::Record(members) = item
                        && members.iter().any(|member| member.identity == EMITTED_NAME)
                    {
                        supply_empty(item, CALLABLE_RESULT_DEPENDENCY)?;
                    }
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

/// Preserve a checked proof already present on a record and materialize the description's default otherwise.
fn supply_empty(value: &mut Value, identity: u64) -> Result<(), String> {
    let Value::Record(fields) = value else {
        return Err("checked namespace extension requires a record".into());
    };
    let selector = selector(identity)?;
    if !fields.iter().any(|field| field.identity == selector) {
        let mut field = field_value(&selector, Value::List(Vec::new()), true);
        field.absent = AbsentPolicy::Empty;
        fields.push(field);
    }
    Ok(())
}

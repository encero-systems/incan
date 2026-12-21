//! Structural admission for Rust interop artifacts and scalar callable native dependencies.

use super::{
    NodeBindingError, Positions, Program, Rows, Span, TypeChecker, native_types, next, parameter_fields, read_bool,
    read_number, read_parameters, read_type, type_fields,
};
use crate::typechecker::type_info::{RustCheckedCall, RustCheckedSignature, RustIterationHooks};
use std::collections::{BTreeMap, HashMap};

const RUST_ARTIFACT: &str = "artifact-rust";
const CHECKED_CALLS: &str = "checked_calls";

/// Project one checked Rust call per source site: the calls themselves, or the conversion of each element of a list
/// argument.
pub(super) fn project_checked_calls(
    positions: &Positions,
    selector: &str,
    values: &HashMap<Span, RustCheckedCall>,
    fields: &mut Rows,
) -> Result<(), NodeBindingError> {
    for (span, value) in values {
        let mut row = vec![
            RUST_ARTIFACT.into(),
            positions.nodes.anchor(*span)?.path,
            selector.into(),
        ];
        rust_call_fields(positions, value, &mut row, 0)?;
        fields.push(row);
    }
    Ok(())
}

/// Project the ordered Rust calls that adapt one argument, or reach one native field, at its expression.
pub(super) fn project_call_lists(
    positions: &Positions,
    selector: &str,
    values: &HashMap<Span, Vec<RustCheckedCall>>,
    fields: &mut Rows,
) -> Result<(), NodeBindingError> {
    for (span, calls) in values {
        let mut row = vec![
            RUST_ARTIFACT.into(),
            positions.nodes.anchor(*span)?.path,
            selector.into(),
            calls.len().to_string(),
        ];
        for call in calls {
            rust_call_fields(positions, call, &mut row, 0)?;
        }
        fields.push(row);
    }
    Ok(())
}

/// Restore the ordered Rust calls of one adapted argument or field.
pub(super) fn restore_call_list(
    positions: &Positions,
    target: &mut HashMap<Span, Vec<RustCheckedCall>>,
    span: Span,
    values: &mut std::slice::Iter<'_, String>,
) -> Result<(), NodeBindingError> {
    let count = read_number(values)?;
    let calls = (0..count)
        .map(|_| read_rust_call(positions, values, 0))
        .collect::<Result<Vec<_>, _>>()?;
    if target.insert(span, calls).is_some() {
        return Err(NodeBindingError::MissingNode);
    }
    Ok(())
}

/// Recover the native declarations a retained scalar body still needs from its authenticated final value.
/// The stored body already represents its expressions. Retain the native Rust signatures and the implicit SDK
/// carrier before the current module assembles its ordinary dependencies.
pub(super) fn restore_callable_native_demands(
    checker: &mut TypeChecker,
    program: &Program,
    owner: Span,
    fields: &Rows,
) -> Result<(), NodeBindingError> {
    let mut positions = None;
    let mut restored = HashMap::new();
    let mut metadata_types = Vec::new();
    for row in fields {
        match row.as_slice() {
            [family, node, selector, values @ ..] if family == RUST_ARTIFACT && selector == CHECKED_CALLS => {
                let positions = match &positions {
                    Some(found) => found,
                    None => positions.insert(Positions::new(checker, program, owner, false)?),
                };
                let mut values = values.iter();
                restore_checked_calls(positions, &mut restored, positions.span(node)?, &mut values)?;
                if values.next().is_some() {
                    return Err(NodeBindingError::InvalidField(
                        "trailing callable Rust call fields".into(),
                    ));
                }
            }
            [family, _, selector, outer, inner, name]
                if family == "type" && selector == "expr" && outer == "frozen-list" && inner == "named" =>
            {
                metadata_types.push(name.as_str());
            }
            _ => {}
        }
    }
    checker.type_info.rust.checked_calls.extend(restored);
    checker.restore_field_metadata_carrier(metadata_types.into_iter());
    Ok(())
}

/// Restore one checked Rust call without re-running metadata selection.
pub(super) fn restore_checked_calls(
    positions: &Positions,
    target: &mut HashMap<Span, RustCheckedCall>,
    span: Span,
    values: &mut std::slice::Iter<'_, String>,
) -> Result<(), NodeBindingError> {
    let value = read_rust_call(positions, values, 0)?;
    if target.insert(span, value).is_some() {
        return Err(NodeBindingError::MissingNode);
    }
    Ok(())
}

/// Project both native iteration calls at the exact iterable expression that selected them.
pub(super) fn project_iteration_hooks(
    positions: &Positions,
    values: &HashMap<Span, RustIterationHooks>,
    fields: &mut Rows,
) -> Result<(), NodeBindingError> {
    for (span, value) in values {
        let mut row = vec![
            "artifact-rust".into(),
            positions.nodes.anchor(*span)?.path,
            "iteration_hooks".into(),
        ];
        rust_call_fields(positions, &value.iter, &mut row, 0)?;
        rust_call_fields(positions, &value.next, &mut row, 0)?;
        fields.push(row);
    }
    Ok(())
}

/// Restore both checked native iteration calls without repeating trait selection.
pub(super) fn restore_iteration_hooks(
    positions: &Positions,
    target: &mut HashMap<Span, RustIterationHooks>,
    span: Span,
    values: &mut std::slice::Iter<'_, String>,
) -> Result<(), NodeBindingError> {
    let hooks = RustIterationHooks {
        iter: read_rust_call(positions, values, 0)?,
        next: read_rust_call(positions, values, 0)?,
    };
    if target.insert(span, hooks).is_some() {
        return Err(NodeBindingError::MissingNode);
    }
    Ok(())
}

/// Encode a recursively adjusted Rust call using bounded structural values.
pub(super) fn rust_call_fields(
    positions: &Positions,
    call: &RustCheckedCall,
    fields: &mut Vec<String>,
    depth: usize,
) -> Result<(), NodeBindingError> {
    if depth > 16 {
        return Err(NodeBindingError::Unsupported("Rust call adjustment nesting"));
    }
    match &call.storage {
        Some(storage) => {
            fields.push("some".into());
            signature_fields(positions, storage, fields)?;
        }
        None => fields.push("none".into()),
    }
    string_list_fields(&call.source_type_parameters, fields);
    fields.push(call.signature_loans.len().to_string());
    for loans in &call.signature_loans {
        string_list_fields(loans, fields);
    }
    fields.push(call.receiver_adjustments.len().to_string());
    for adjustment in &call.receiver_adjustments {
        rust_call_fields(positions, adjustment, fields, depth + 1)?;
    }
    fields.extend([call.path.clone(), call.type_arguments.len().to_string()]);
    for ty in &call.type_arguments {
        type_fields(ty, fields)?;
    }
    parameter_fields(&call.parameters, fields)?;
    type_fields(&call.return_type, fields)?;
    match &call.result_item_path {
        Some(path) => fields.extend(["some".into(), path.clone()]),
        None => fields.push("none".into()),
    }
    fields.push(call.has_receiver.to_string());
    Ok(())
}

/// Encode a checked Rust storage signature: its native parameter types, return type, type arguments and named type
/// identities, each list preceded by its length.
fn signature_fields(
    positions: &Positions,
    signature: &RustCheckedSignature,
    fields: &mut Vec<String>,
) -> Result<(), NodeBindingError> {
    fields.push(signature.parameters.len().to_string());
    for ty in &signature.parameters {
        native_types::native_type_fields(positions, ty, fields)?;
    }
    native_types::native_type_fields(positions, &signature.return_type, fields)?;
    fields.push(signature.type_arguments.len().to_string());
    for ty in &signature.type_arguments {
        native_types::native_type_fields(positions, ty, fields)?;
    }
    fields.push(signature.identities.len().to_string());
    for (name, identity) in &signature.identities {
        fields.extend([name.clone(), positions.type_identity(identity)?]);
    }
    Ok(())
}

/// Encode a string list as its length followed by its items.
fn string_list_fields(values: &[String], fields: &mut Vec<String>) {
    fields.push(values.len().to_string());
    fields.extend(values.iter().cloned());
}

/// Decode one recursively adjusted Rust call.
pub(super) fn read_rust_call(
    positions: &Positions,
    values: &mut std::slice::Iter<'_, String>,
    depth: usize,
) -> Result<RustCheckedCall, NodeBindingError> {
    if depth > 16 {
        return Err(NodeBindingError::Unsupported("Rust call adjustment nesting"));
    }
    let storage = match next(values)? {
        "some" => Some(read_signature(positions, values)?),
        "none" => None,
        _ => return Err(NodeBindingError::MissingNode),
    };
    let source_type_parameters = read_string_list(values)?;
    let loan_count = read_number(values)?;
    let signature_loans = (0..loan_count)
        .map(|_| read_string_list(values))
        .collect::<Result<Vec<_>, _>>()?;
    let adjustment_count = read_number(values)?;
    let receiver_adjustments = (0..adjustment_count)
        .map(|_| read_rust_call(positions, values, depth + 1))
        .collect::<Result<Vec<_>, _>>()?;
    let path = next(values)?.to_owned();
    if path.is_empty() {
        return Err(NodeBindingError::MissingNode);
    }
    let type_count = read_number(values)?;
    let type_arguments = (0..type_count)
        .map(|_| read_type(values))
        .collect::<Result<Vec<_>, _>>()?;
    let parameters = read_parameters(values)?;
    let return_type = read_type(values)?;
    let result_item_path = match next(values)? {
        "some" => Some(next(values)?.to_owned()),
        "none" => None,
        _ => return Err(NodeBindingError::MissingNode),
    };
    Ok(RustCheckedCall {
        storage,
        source_type_parameters,
        signature_loans,
        receiver_adjustments,
        path,
        type_arguments,
        parameters,
        return_type,
        result_item_path,
        has_receiver: read_bool(values)?,
    })
}

/// Decode a checked Rust storage signature, refusing an empty or repeated identity name.
fn read_signature(
    positions: &Positions,
    values: &mut std::slice::Iter<'_, String>,
) -> Result<RustCheckedSignature, NodeBindingError> {
    let parameter_count = read_number(values)?;
    let parameters = (0..parameter_count)
        .map(|_| native_types::read_native_type(positions, values))
        .collect::<Result<Vec<_>, _>>()?;
    let return_type = native_types::read_native_type(positions, values)?;
    let argument_count = read_number(values)?;
    let type_arguments = (0..argument_count)
        .map(|_| native_types::read_native_type(positions, values))
        .collect::<Result<Vec<_>, _>>()?;
    let identity_count = read_number(values)?;
    let mut identities = BTreeMap::new();
    for _ in 0..identity_count {
        let name = next(values)?.to_owned();
        if name.is_empty()
            || identities
                .insert(name, positions.canonical_type(next(values)?)?)
                .is_some()
        {
            return Err(NodeBindingError::MissingNode);
        }
    }
    Ok(RustCheckedSignature {
        parameters,
        return_type,
        type_arguments,
        identities,
    })
}

/// Decode a length-prefixed string list, refusing a length larger than the remaining fields.
fn read_string_list(values: &mut std::slice::Iter<'_, String>) -> Result<Vec<String>, NodeBindingError> {
    let count = read_number(values)?;
    if count > values.len() {
        return Err(NodeBindingError::MissingNode);
    }
    (0..count).map(|_| Ok(next(values)?.to_owned())).collect()
}

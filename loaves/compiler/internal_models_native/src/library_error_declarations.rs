//! Typed signature adjuncts for compiler-projected error declarations.

use internal_models_bindings::{Description, Value};

use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_field, encode_graph_row, items, text};
use crate::namespace_schema::{ERROR_PATH, IS_ERROR_CASE};

const ERROR_CASE: &[u8] = b"errcas\0";
const ERROR_ALIAS: &[u8] = b"erralz\0";
const CASE_PATH: [u8; 8] = ERROR_PATH.to_be_bytes();
const ALIAS_ROLE: [u8; 8] = IS_ERROR_CASE.to_be_bytes();

/// Describe the payload layout's authored case namespace and name.
fn case_description() -> Description {
    model_description(
        ERROR_CASE,
        "incan.library-error-case/1",
        &[ModelField::new(&CASE_PATH[2..], "error_path", "list<string>")],
    )
}

/// Describe whether the checked alias denotes one case or a family.
fn alias_description() -> Description {
    model_description(
        ERROR_ALIAS,
        "incan.library-error-alias/1",
        &[ModelField::new(&ALIAS_ROLE[2..], "is_error_case", "boolean")],
    )
}

/// Retain the full checked case path beside a library payload model signature.
pub fn encode_error_case_path(path: &[String]) -> Result<Vec<u8>, String> {
    validate_path(path)?;
    let elements = path.iter().cloned().map(Value::Text).collect();
    encode_graph_row(
        ERROR_CASE,
        &case_description(),
        vec![required_value(&CASE_PATH[2..], Value::List(elements))],
    )
}

/// Recover the case name and its enclosing family path from an authenticated declaration adjunct.
pub fn decode_error_case_path(encoded: &[u8]) -> Result<Vec<String>, String> {
    let value = decode_graph_field(encoded, &case_description(), &CASE_PATH[2..])?;
    let path = items(&value)?.iter().map(text).collect::<Result<Vec<_>, _>>()?;
    validate_path(&path)?;
    Ok(path)
}

/// Store the case or family role beside a checked error alias signature.
pub fn encode_error_alias_role(is_case: bool) -> Result<Vec<u8>, String> {
    encode_graph_row(
        ERROR_ALIAS,
        &alias_description(),
        vec![required_value(&ALIAS_ROLE[2..], Value::Boolean(is_case))],
    )
}

/// Restore the checked error alias role from its schema-checked boolean field.
pub fn decode_error_alias_role(encoded: &[u8]) -> Result<bool, String> {
    let Value::Boolean(is_case) = decode_graph_field(encoded, &alias_description(), &ALIAS_ROLE[2..])? else {
        return Err("invalid library error alias role".into());
    };
    Ok(is_case)
}

/// Reject paths that cannot name an original case in a containing error family.
fn validate_path(path: &[String]) -> Result<(), String> {
    if path.len() < 2 || path.iter().any(String::is_empty) {
        return Err("invalid defining library error case path".into());
    }
    Ok(())
}

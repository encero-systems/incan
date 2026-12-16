//! Typed signature fields for an independently addressed Rust callable definition.

use std::sync::LazyLock;

use incan_lang::interop::metadata::{RustFunctionSig, RustItemKind, RustParam, RustReceiverContract};
use internal_models_bindings::{Description, Metadata, Value};
use serde::Serialize;

use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use crate::library_trait_implementation::{encode_bounds, open_option, option, read_bound, strings, texts};

const ROOT: &[u8] = b"librfn\0";
const ASYNC: &[u8] = b"async_";
const BOUNDS: &[u8] = b"bounds";
const DIGEST: &[u8] = b"digest";
const PARAMS: &[u8] = b"params";
const PATH: &[u8] = b"path__";
const RECEIVER: &[u8] = b"recvrs";
const RETURN: &[u8] = b"return";
const TYPE_PARAMS: &[u8] = b"typarm";
const UNSAFE: &[u8] = b"unsafe";

static DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    model_description(
        ROOT,
        "compiler.library.rust-function-signature/1",
        &[
            ModelField::new(ASYNC, "is_async", "boolean"),
            ModelField::new(
                BOUNDS,
                "bounds",
                "list<tuple<string,string,list<string>,list<tuple<string,string>>>>",
            ),
            ModelField::new(DIGEST, "signature_digest", "binary"),
            ModelField::new(PARAMS, "params", "list<tuple<option<string>,string>>"),
            ModelField::new(PATH, "path", "option<string>"),
            ModelField::new(RECEIVER, "receiver_contract", "option<tuple<boolean,boolean>>"),
            ModelField::new(RETURN, "return_type", "string"),
            ModelField::new(TYPE_PARAMS, "type_params", "list<string>"),
            ModelField::new(UNSAFE, "is_unsafe", "boolean"),
        ],
    )
});

/// The native callable fields shared by independently addressed functions and inherent methods.
pub(crate) const CALLABLE_LAYOUT: &str = "tuple<boolean,list<tuple<string,string,list<string>,list<tuple<string,string>>>>,list<tuple<option<string>,string>>,option<tuple<boolean,boolean>>,string,list<string>,boolean>";

/// Write the checked callable's native signature without repeating its declaration identity or source positions.
pub fn encode(path: Option<&str>, signature: &RustFunctionSig, digest: &[u8; 32]) -> Result<Vec<u8>, String> {
    let [is_async, bounds, params, receiver, returns, generic, is_unsafe] = callable_fields(signature);
    encode_graph_row(
        ROOT,
        &DESCRIPTION,
        vec![
            required_value(ASYNC, is_async),
            required_value(BOUNDS, bounds),
            required_value(DIGEST, Value::Binary(digest.to_vec())),
            required_value(PARAMS, params),
            required_value(PATH, option(path.map(|path| Value::Text(path.to_owned())))),
            required_value(RECEIVER, receiver),
            required_value(RETURN, returns),
            required_value(TYPE_PARAMS, generic),
            required_value(UNSAFE, is_unsafe),
        ],
    )
}

/// Encode an inherent method's own callable contract without inventing a separate definition or digest.
pub(crate) fn callable(signature: &RustFunctionSig) -> Value {
    Value::Tuple(Vec::from(callable_fields(signature)))
}

/// Write the same typed facts in either the function record or an owning type's method tuple.
fn callable_fields(signature: &RustFunctionSig) -> [Value; 7] {
    let params = Value::List(
        signature
            .params
            .iter()
            .map(|param| {
                Value::Tuple(vec![
                    option(param.name.clone().map(Value::Text)),
                    Value::Text(param.type_display.clone()),
                ])
            })
            .collect(),
    );
    let receiver = option(signature.receiver_contract.map(|contract| {
        Value::Tuple(vec![
            Value::Boolean(contract.shared),
            Value::Boolean(contract.returns_receiver_borrow),
        ])
    }));
    [
        Value::Boolean(signature.is_async),
        encode_bounds(&signature.bounds),
        params,
        receiver,
        Value::Text(signature.return_type.clone()),
        texts(&signature.type_params),
        Value::Boolean(signature.is_unsafe),
    ]
}

/// Restore the checked signature under its predecessor projection for native consumers and canonical hashing.
pub fn read_metadata(bytes: Vec<u8>) -> Result<Metadata, String> {
    if crate::library_native_macro_signature::matches(&bytes) {
        return crate::library_native_macro_signature::read_metadata(&bytes);
    }
    if !bytes.starts_with(b"CRMB\x01") {
        return crate::library_fact_values::read_embedded(bytes);
    }
    let fields = decode_graph_row(&bytes, ROOT, &DESCRIPTION, 9)?;
    let Ok(
        [
            is_async,
            bounds,
            Value::Binary(digest),
            params,
            path,
            receiver,
            returns,
            generic,
            is_unsafe,
        ],
    ) = <[Value; 9]>::try_from(fields.into_iter().map(|field| field.value).collect::<Vec<_>>())
    else {
        return Err("invalid Rust callable signature fields".into());
    };
    if digest.len() != 32 {
        return Err("invalid Rust callable signature digest width".into());
    }
    let signature = restore_fields([is_async, bounds, params, receiver, returns, generic, is_unsafe])?;
    crate::library_fact_values::project(&Predecessor {
        path: open_option(path)?.map(read_text).transpose()?,
        kind: RustItemKind::Function(signature),
        signature_digest: crate::hex_text::hexlify(&digest),
    })
}

/// Open one inherent callable within its independently admitted owner signature.
pub(crate) fn read_callable(value: Value) -> Result<RustFunctionSig, String> {
    let Value::Tuple(fields) = value else {
        return Err("invalid inherent callable signature".into());
    };
    restore_fields(fields.try_into().map_err(|_| "invalid inherent callable field count")?)
}

/// Reconstitute the checked callable facts without repeating their enclosing declaration.
fn restore_fields(fields: [Value; 7]) -> Result<RustFunctionSig, String> {
    let [
        Value::Boolean(is_async),
        Value::List(bounds),
        Value::List(params),
        receiver,
        Value::Text(return_type),
        type_params,
        Value::Boolean(is_unsafe),
    ] = fields
    else {
        return Err("invalid native callable signature fields".into());
    };
    Ok(RustFunctionSig {
        receiver_contract: open_option(receiver)?.map(read_receiver).transpose()?,
        type_params: strings(type_params)?,
        bounds: bounds.into_iter().map(read_bound).collect::<Result<Vec<_>, _>>()?,
        params: params.into_iter().map(read_param).collect::<Result<Vec<_>, _>>()?,
        return_type,
        is_async,
        is_unsafe,
    })
}

/// Accept the checked receiver facts as an optional pair with both fields present when supplied.
fn read_receiver(value: Value) -> Result<RustReceiverContract, String> {
    let Value::Tuple(fields) = value else {
        return Err("invalid Rust callable receiver".into());
    };
    let Ok([Value::Boolean(shared), Value::Boolean(returns_receiver_borrow)]) = <[Value; 2]>::try_from(fields) else {
        return Err("invalid Rust callable receiver fields".into());
    };
    Ok(RustReceiverContract {
        shared,
        returns_receiver_borrow,
    })
}

/// Keep an absent native parameter spelling distinct from an explicitly empty one.
fn read_param(value: Value) -> Result<RustParam, String> {
    let Value::Tuple(fields) = value else {
        return Err("invalid Rust callable parameter".into());
    };
    let Ok([name, Value::Text(type_display)]) = <[Value; 2]>::try_from(fields) else {
        return Err("invalid Rust callable parameter fields".into());
    };
    Ok(RustParam {
        name: open_option(name)?.map(read_text).transpose()?,
        type_display,
    })
}

/// Admit text in the selected native path or parameter name field.
fn read_text(value: Value) -> Result<String, String> {
    match value {
        Value::Text(text) => Ok(text),
        _ => Err("invalid Rust callable text field".into()),
    }
}

#[derive(Serialize)]
struct Predecessor {
    path: Option<String>,
    kind: RustItemKind,
    signature_digest: String,
}

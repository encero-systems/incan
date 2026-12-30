//! Test adapters for the declared callable inventory and its ordinary checker-row codec.

use super::{
    CallableBodyProducts, CallableCheckerRows, CallableHeader, CallableInventory, CallableRowFamily,
    CheckedCallableInterface, CheckedCallableModule, CheckedCellProjection,
};
use crate::declaration_interface::callable_module::CallableEntry;
use crate::typechecker::{to_atom, to_cell};
use incan_semantics_core::{CompilerNodeId, SymbolOrigin};
use internal_models_native::CheckerFields;
use internal_models_native::checker_records::{
    CheckedFamily, callable_checker_fields, decode_owned_record, encode_record, from_checker_fields,
};
use internal_models_native::namespace_rows::{decode_callable_inventory, encode_callable_inventory};

const SOURCE: &str = "src/lib.incn";

struct TestCheckerRows;

impl CallableCheckerRows for TestCheckerRows {
    /// Use the same typed checker record families as the driver, without a test-owned wire format.
    fn write(&self, family: CallableRowFamily, fields: &CheckerFields) -> Result<Vec<u8>, String> {
        from_checker_fields(fields, checked_family(family))
            .and_then(|record| encode_record(&record))
            .map_err(|error| format!("callable checker row: {error:?}"))
    }

    /// Admit the selected owner, profile and family before rebuilding the accepted scalar checker fields.
    fn read(&self, family: CallableRowFamily, value: &[u8], owner: &str) -> Result<CheckerFields, String> {
        let record = decode_owned_record(value, crate::checker_records::GRAPH_BODY_RECORD_PROFILE, owner)
            .map_err(|error| format!("invalid callable checker row: {error:?}"))?;
        if record.family != checked_family(family) {
            return Err("callable checker row has a different family".into());
        }
        callable_checker_fields(&record).map_err(|error| format!("invalid callable checker fields: {error:?}"))
    }
}

/// Bind each frontend row role to the existing model-owned family.
fn checked_family(family: CallableRowFamily) -> CheckedFamily {
    match family {
        CallableRowFamily::Declaration => CheckedFamily::Declaration,
        CallableRowFamily::Local => CheckedFamily::Local,
        CallableRowFamily::Final => CheckedFamily::Final,
    }
}

/// Encode fixture products through the real inventory, checker-row and inline-owner codecs.
pub(crate) fn encode(products: &CallableBodyProducts) -> Result<Vec<u8>, String> {
    encode_in(products, &CompilerNodeId::module("typed-callable-test"), SOURCE)
}

/// Restore fixture products with the same explicit module and source used by their inventory writer.
pub(crate) fn decode(bytes: &[u8]) -> Result<CallableBodyProducts, String> {
    decode_in(bytes, &CompilerNodeId::module("typed-callable-test"), SOURCE)
}

/// Round-trip products with the actual module/source provenance supplied by another frontend fixture.
pub(crate) fn round_trip_in(
    products: &CallableBodyProducts,
    module: &CompilerNodeId,
    source: &str,
) -> Result<CallableBodyProducts, String> {
    decode_in(&encode_in(products, module, source)?, module, source)
}

/// Keep writer-side checks and fingerprints on the production route without reading the newly encoded bytes.
fn encode_in(products: &CallableBodyProducts, module: &CompilerNodeId, source: &str) -> Result<Vec<u8>, String> {
    let fields = products
        .crumb_fields(module, source, &TestCheckerRows)
        .map_err(String::from)?;
    encode_callable_inventory(&to_atom(fields))
}

/// Admit the typed inventory before the existing checked-owner validation authenticates its body fingerprints.
fn decode_in(bytes: &[u8], module: &CompilerNodeId, source: &str) -> Result<CallableBodyProducts, String> {
    let fields = to_cell(decode_callable_inventory(bytes)?).map_err(|error| error.to_string())?;
    CallableBodyProducts::from_crumb_fields(fields, module, source, &TestCheckerRows).map_err(String::from)
}

/// Store a single validated header in the declared inventory; its unused signature carrier authorizes no module.
pub(crate) fn encode_header(header: &CheckedCallableInterface) -> Result<Vec<u8>, String> {
    header.validate().map_err(|error| error.to_string())?;
    encode_headers(
        header.identity.origin.clone(),
        vec![(CallableHeader::from_header(header)?, String::new())],
    )
}

/// Restore the one header after the real inventory checksum, model fields and header facts have been admitted.
pub(crate) fn decode_header(bytes: &[u8]) -> Result<CheckedCallableInterface, String> {
    let inventory = decode_headers(bytes)?;
    let [(header, _)] = <[(CallableHeader, String); 1]>::try_from(inventory.callables)
        .map_err(|_| "header fixture requires exactly one callable")?;
    header.into_header()
}

/// Store a complete validated module's real signatures beside its headers in the declared inventory.
pub(crate) fn encode_module(module: &CheckedCallableModule) -> Result<Vec<u8>, String> {
    module.validate().map_err(|error| error.to_string())?;
    let headers = module
        .callables
        .iter()
        .map(|entry| Ok((CallableHeader::from_header(&entry.header)?, entry.signature.clone())))
        .collect::<Result<_, String>>()?;
    encode_headers(module.origin.clone(), headers)
}

/// Rebuild and validate the module after admitting every header from its declared inventory.
pub(crate) fn decode_module(bytes: &[u8]) -> Result<CheckedCallableModule, String> {
    let inventory = decode_headers(bytes)?;
    let module = CheckedCallableModule {
        schema: 1,
        origin: inventory.origin,
        callables: inventory
            .callables
            .into_iter()
            .map(|(header, signature)| {
                Ok(CallableEntry {
                    header: header.into_header()?,
                    signature,
                })
            })
            .collect::<Result<_, String>>()?,
    };
    module.validate().map_err(|error| error.to_string())?;
    Ok(module)
}

/// Header-only fixtures have no executable owners or physical input inventory to invent.
fn encode_headers(origin: SymbolOrigin, callables: Vec<(CallableHeader, String)>) -> Result<Vec<u8>, String> {
    let inventory = CallableInventory {
        namespace: Vec::new(),
        environment: Vec::new(),
        origin,
        callables,
        entries: Vec::new(),
    };
    encode_callable_inventory(&to_atom(inventory.project()))
}

/// Keep fixture reads on the same typed projection as production callable publication.
fn decode_headers(bytes: &[u8]) -> Result<CallableInventory, String> {
    let fields = to_cell(decode_callable_inventory(bytes)?).map_err(|error| error.to_string())?;
    CallableInventory::restore(fields)
}

//! One bounded Crumb row for a retained plan-function product and its complete input witness.

use std::collections::HashMap;

use incan_semantics_core::semantic_digest::semantic_digest;
use internal_models_bindings::{MappedView, complete_view, take_mapped_bytes, view_len};
use sha2::{Digest, Sha256};

use crate::positions::WirePositions;
use crate::records::wire_function_records::{read_stored_external, wire_stored_external};
use crate::records::wire_schema::{STORED_EXTERNAL_SCHEMA, STORED_PRODUCT_SCHEMA};
use crate::wire::{
    Schema, Shape, ShapeBody, ShapeField, Wire, admit_root, admit_root_view, decode_graph_row, encode_graph_row, items,
    required, write_wire,
};

/// The root selector of a plan-function record.
const PLAN_FUNCTION_ROOT: &[u8] = b"plnfun\x00";

/// The retained product independently of its filesystem projection.
static PLAN_FUNCTION: Shape = Shape {
    selector: PLAN_FUNCTION_ROOT,
    path: "incan.plan-function-product/3",
    body: ShapeBody::Record(&[
        ShapeField {
            identity: b"digest",
            name: "digest",
            storage: "string",
        },
        ShapeField {
            identity: b"funct_",
            name: "function",
            storage: "binary",
        },
        ShapeField {
            identity: b"inputs",
            name: "inputs",
            storage: "list<string>",
        },
        ShapeField {
            identity: b"reques",
            name: "requests",
            storage: "list<binary>",
        },
    ]),
};
static PLAN_FUNCTION_SCHEMA: Schema = Schema::new(&[&PLAN_FUNCTION]);

/// Checked member owner carried by a closed instance's authentic scalar product inputs.
pub const CHECKED_MEMBER_INSTANCE: &str = "incan.checked-member-instance/1:";

/// The exact lowering inputs, native function payload, instance requests and payload digest.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanFunctionRecord {
    pub inputs: Vec<String>,
    pub function: Vec<u8>,
    pub requests: Vec<Vec<u8>>,
    pub digest: String,
}

/// Encode one validated retained product as a complete Crumb envelope.
pub fn encode_plan_function_record(record: &PlanFunctionRecord) -> Result<Vec<u8>, String> {
    validate_record(record)?;
    encode_graph_row(
        PLAN_FUNCTION_ROOT,
        &PLAN_FUNCTION_SCHEMA,
        vec![
            required(b"digest", Wire::Text(record.digest.clone())),
            required(b"funct_", Wire::Binary(record.function.clone())),
            required(
                b"inputs",
                Wire::List(record.inputs.iter().map(|input| Wire::Text(input.clone())).collect()),
            ),
            required(
                b"reques",
                Wire::List(record.requests.iter().map(|row| Wire::Binary(row.clone())).collect()),
            ),
        ],
    )
}

/// Decode exactly one retained-product row without a legacy JSON fallback.
pub fn decode_plan_function_record(encoded: &[u8]) -> Result<PlanFunctionRecord, String> {
    let (mut metadata, function) = take_plan_function_record(encoded.to_vec())?;
    metadata.function = function.0.as_bytes().to_vec();
    Ok(metadata)
}

/// Transfer an owned record into the same admitted view used for mapped Plan products.
pub fn take_plan_function_record(mut encoded: Vec<u8>) -> Result<(PlanFunctionRecord, MappedView), String> {
    let owner = take_mapped_bytes(&mut encoded)?;
    let view = complete_view(&owner).ok_or("plan-function record has no complete view")?;
    open_plan_function_record(&view)
}

/// Read a product's witness and requests while lending its function bytes from the same authenticated backing.
///
/// The metadata's `function` field stays empty. The returned range preserves the original product bytes.
pub fn open_plan_function_record(view: &MappedView) -> Result<(PlanFunctionRecord, MappedView), String> {
    let mut product = admit_root_view(view, PLAN_FUNCTION_ROOT, &PLAN_FUNCTION_SCHEMA, "Plan function")?;
    let function = product.binary_view(b"funct_")?;
    let inputs = text_values(product.row.read_field(b"inputs")?)?;
    let digest = validate_product_header(&mut product, inputs.is_empty(), view_len(&function))?;
    let Wire::List(requests) = product.row.read_field(b"reques")? else {
        return Err("plan-function requests are not a Crumb list".into());
    };
    let requests = requests.into_iter().map(binary_value).collect::<Result<_, _>>()?;
    Ok((
        PlanFunctionRecord {
            digest,
            function: Vec::new(),
            inputs,
            requests,
        },
        function,
    ))
}

/// Authenticate the exact Crumb product and ordered instance requests with the compiler's framed digest.
pub fn plan_function_digest(function: &[u8], requests: &[Vec<u8>]) -> Result<String, String> {
    let mut parts = vec![
        "incan.plan-function-product/3".to_owned(),
        format!("sha256:{}", hex(&Sha256::digest(function))),
    ];
    parts.extend(
        requests
            .iter()
            .map(|request| format!("sha256:{}", hex(&Sha256::digest(request)))),
    );
    semantic_digest(&parts).map_err(|error| error.to_string())
}

/// Lowercase hexadecimal digits of a digest.
pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Require binary Crumb data.
fn binary_value(value: Wire) -> Result<Vec<u8>, String> {
    match value {
        Wire::Binary(data) => Ok(data),
        _ => Err("plan-function payload requires binary Crumb data".to_owned()),
    }
}

/// Refuse incomplete witnesses and malformed semantic digests before publication or reuse.
fn validate_record(record: &PlanFunctionRecord) -> Result<(), String> {
    if record.inputs.is_empty() || record.function.is_empty() {
        return Err("incomplete plan-function record".to_owned());
    }
    validate_digest(&record.digest)
}

/// Check the canonical native product digest used in both scalar and whole-module admissions.
fn validate_digest(digest: &str) -> Result<(), String> {
    let digits = digest.strip_prefix("sha256:");
    let valid = digest.len() == 71
        && digits.is_some_and(|digits| digits.bytes().all(|digit| matches!(digit, b'0'..=b'9' | b'a'..=b'f')));
    if !valid {
        return Err("invalid plan-function record digest".to_owned());
    }
    Ok(())
}

/// Read the declared fingerprint of an authenticated positioned product without materializing its body or requests.
pub(crate) fn projected_product_digest(view: &MappedView) -> Result<String, String> {
    open_projected_product(view).map(|(digest, _)| digest)
}

/// Lend the native payload and its declared fingerprint from one authenticated positioned product.
pub(crate) fn open_projected_product(view: &MappedView) -> Result<(String, MappedView), String> {
    let mut product = admit_root_view(
        view,
        PLAN_FUNCTION_ROOT,
        &PLAN_FUNCTION_SCHEMA,
        "positioned Plan function",
    )?;
    let empty_inputs = items(&product.row.read_field(b"inputs")?)?.is_empty();
    let function = product.binary_view(b"funct_")?;
    let digest = validate_product_header(&mut product, empty_inputs, view_len(&function))?;
    Ok((digest, function))
}

/// Validate the product header in both its native fingerprint and ordinary restore projections.
fn validate_product_header(
    product: &mut crate::wire::MappedAdmittedRow<'_>,
    empty_inputs: bool,
    function_len: i64,
) -> Result<String, String> {
    if empty_inputs || function_len == 0 {
        return Err("incomplete plan-function record".into());
    }
    let digest = text_value(&product.row.read_field(b"digest")?)?;
    validate_digest(&digest)?;
    Ok(digest)
}

/// Require one logical Crumb string.
fn text_value(value: &Wire) -> Result<String, String> {
    match value {
        Wire::Text(text) => Ok(text.clone()),
        _ => Err("plan-function Crumb field is not text".to_owned()),
    }
}

/// Require one logical Crumb list containing only strings.
fn text_values(value: Wire) -> Result<Vec<String>, String> {
    match value {
        Wire::List(items) => items
            .into_iter()
            .map(|field| match field {
                Wire::Text(text) => Ok(text),
                _ => Err("plan-function Crumb field is not text".into()),
            })
            .collect(),
        _ => Err("plan-function Crumb field is not a text list".to_owned()),
    }
}

/// The root selector of a keyed function product, whose runtime field a lowering demand reads.
const PRODUCT_ROOT: &[u8] = b"G\xc7\x7f$\xca!\x00";
/// The product's runtime field identity.
const RUNTIME_FIELD: &[u8] = b"\xd9,j\x81\xb2\xff";
/// The root selector of one runtime dependency signature.
const EXTERNAL_ROOT: &[u8] = b"t\xaa^\x89\x16D\x00";
/// The root selector of a lowering demand.
const DEMAND_ROOT: &[u8] = b"lowdem\x00";
/// The largest runtime field a demand cache keys by its exact bytes.
const CACHED_FIELD_BYTES: i64 = 65_536;
/// The bound on one publication's cached signature bytes.
const CACHE_BYTES: usize = 67_108_864;

/// One function's lowering demand: its complete producer inputs and the runtime signatures its product requires.
static LOWERING_DEMAND: Shape = Shape {
    selector: DEMAND_ROOT,
    path: "incan.lowering-demand/4",
    body: ShapeBody::Record(&[
        ShapeField {
            identity: b"inputs",
            name: "inputs",
            storage: "list<string>",
        },
        ShapeField {
            identity: b"runtim",
            name: "runtime",
            storage: "list<binary>",
        },
    ]),
};
static LOWERING_DEMAND_SCHEMA: Schema = Schema::new(&[&LOWERING_DEMAND]);

/// The standalone entry and its ordered, complete producer inputs.
static PLAN_ENTRY: Shape = Shape {
    selector: b"plnent\x00",
    path: "incan.plan-entry/2",
    body: ShapeBody::Record(&[
        ShapeField {
            identity: b"entry_",
            name: "entry",
            storage: "string",
        },
        ShapeField {
            identity: b"inputs",
            name: "inputs",
            storage: "list<string>",
        },
    ]),
};
static PLAN_ENTRY_SCHEMA: Schema = Schema::new(&[&PLAN_ENTRY]);

/// Retain the standalone entry and its ordered, complete producer inputs.
pub fn encode_entry_record(entry: &str, inputs: &[String]) -> Result<Vec<u8>, String> {
    encode_graph_row(
        b"plnent\x00",
        &PLAN_ENTRY_SCHEMA,
        vec![
            required(b"entry_", Wire::Text(entry.to_owned())),
            required(
                b"inputs",
                Wire::List(inputs.iter().map(|input| Wire::Text(input.clone())).collect()),
            ),
        ],
    )
}

/// Authenticate an admitted entry against its current selection, generation and complete ordered inputs.
pub fn verify_entry_record(encoded: &[u8], entry: &str, inputs: &[String]) -> Result<(), String> {
    let fields = decode_graph_row(encoded, b"plnent\x00", &PLAN_ENTRY_SCHEMA, 2)?;
    let [entry_field, input_field]: [_; 2] = fields.try_into().map_err(|_| "invalid plan entry fields")?;
    if text_value(&entry_field.value)? != entry || text_values(input_field.value)? != inputs {
        return Err("selected plan-function(entry) disagrees with its complete inputs".to_owned());
    }
    Ok(())
}

/// One publication's decoder and bounded cache of fully authenticated runtime signature lists.
#[derive(Debug, Default)]
pub struct LoweringDemands {
    externals: HashMap<String, Vec<Vec<u8>>>,
    cache_bytes: usize,
}

impl LoweringDemands {
    /// An empty cache for one publication.
    pub fn new() -> Self {
        Self::default()
    }

    /// Encode the demand of one admitted product: its producer inputs and each runtime signature as its own row.
    ///
    /// The source bytes and dictionary ordinals together specify every runtime signature. A cache hit still requires
    /// full admission, including all fields, the exact root and the complete referenced dictionary.
    pub fn encode(&mut self, inputs: &[String], function: &[u8]) -> Result<Vec<u8>, String> {
        let (mut row, slots) = admit_root(function, PRODUCT_ROOT, &STORED_PRODUCT_SCHEMA, "native plan wire")?;
        let cell = row.field_cell(RUNTIME_FIELD)?;
        // The field's bytes, when its origin and length are non-negative and the range lies within the product.
        let range = usize::try_from(cell.origin)
            .ok()
            .zip(usize::try_from(cell.length).ok())
            .and_then(|(start, length)| Some(start..start.checked_add(length)?))
            .filter(|range| cell.present && range.end <= function.len());
        let Some(range) = range else {
            return Err("native plan product has no typed runtime requirements".to_owned());
        };
        let mut key = String::new();
        if cell.length <= CACHED_FIELD_BYTES {
            let bytes = &function[range];
            let ordinals: Vec<String> = slots.iter().map(i64::to_string).collect();
            key = format!("{}:{}", ordinals.join(","), hex(bytes));
        }
        if let Some(externals) = self.externals.get(&key).filter(|_| !key.is_empty()) {
            return demand_row(inputs, externals.clone());
        }
        let mut externals = Vec::new();
        let mut size = key.len();
        let scoped = STORED_PRODUCT_SCHEMA.has_scoped_revision(&slots);
        let Wire::List(signatures) = row.read_field(RUNTIME_FIELD)? else {
            return Err("expected compiler graph list".to_owned());
        };
        for signature in signatures {
            // Owning enums can share a member identity. Restore their scope before writing a separate signature row.
            let signature = if scoped {
                wire_stored_external(&read_stored_external(&signature, &WirePositions::preserve())?)?
            } else {
                signature
            };
            let encoded = write_wire(EXTERNAL_ROOT, &STORED_EXTERNAL_SCHEMA, signature)?;
            size += encoded.len();
            externals.push(encoded);
        }
        if !key.is_empty() && self.cache_bytes + size <= CACHE_BYTES {
            self.externals.insert(key, externals.clone());
            self.cache_bytes += size;
        }
        demand_row(inputs, externals)
    }
}

/// Encode one demand independently of other publications.
pub fn encode_lowering_demand(inputs: &[String], function: &[u8]) -> Result<Vec<u8>, String> {
    LoweringDemands::default().encode(inputs, function)
}

/// The demand row: inputs, then the runtime signature rows in product order.
fn demand_row(inputs: &[String], externals: Vec<Vec<u8>>) -> Result<Vec<u8>, String> {
    encode_graph_row(
        DEMAND_ROOT,
        &LOWERING_DEMAND_SCHEMA,
        vec![
            required(
                b"inputs",
                Wire::List(inputs.iter().map(|input| Wire::Text(input.clone())).collect()),
            ),
            required(b"runtim", Wire::List(externals.into_iter().map(Wire::Binary).collect())),
        ],
    )
}

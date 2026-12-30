//! Canonical field records for the initial free-function checker profile; native objects never enter the codec.

pub use crate::checker_field_grammar::{CanonicalField, CodecFault};
use crate::checker_field_grammar::{allocated_scope_index, full_digest, validate_field};
pub use crate::checker_record_models::{
    AdmittedCheckerRecord, AdmittedCheckerRecords, CheckedFamily, CheckedHeldStore, CheckedNativeCallback,
    CheckedNativeLayout, CheckedRecord, CheckedReflection, CheckerFields, CompiledBodyDependencyRead,
    CompiledBodyFallback, CompiledBodyOutputs, CompiledBodyValue, CompiledNamespaceValue, GraphBodyFields,
    GraphBodyValue, GraphNamespaceValue, GraphNamespaceView, NativeLayoutKind, SettledCallRead,
};
use crate::crumb_rows::{
    ModelField, admit_rows_view, decode_rows, encode_rows, model_description, operation_budget, required_value,
};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use crate::hex_text::hexlify;
use crate::library_declaration_cells::{read_frame, read_length};
use crate::record_lengths::record_length;
use crate::record_scope::MAX_CHECKER_ROW_BYTES;
use crate::settled_call_reads::{call_read_values, decoded_call_reads};
use CodecFault::{BodyChanged, Limit, LimitExceeded, Malformed, OwnerMismatch, ProfileMismatch, Unsupported};
use internal_models_bindings::{
    Description, MappedView, Projection, RowRecord, Value, binary_field_at, complete_view, description_hash,
    mapped_bytes, read_field_at, row_count, row_field_count, row_key, value_hash, view_bytes, view_len,
};
use sha2::{Digest, Sha256};

/// Checker fields with record-local text atoms and typed field tuples.
pub const CHECKER_SCHEMA: &str = "incan.checker-fields/21";
/// A checked row containing independently selected typed reflection facts.
pub const CHECKER_REFLECTION_SCHEMA: &str = "incan.checker-fields/22";
/// Current ownership-record profile; earlier graphs cannot represent typed holder stores or caller-visible roots.
pub const CHECKER_PROFILE: &str = "incan.checker-free-functions/33";
pub(crate) const MAX_FIELDS: usize = 4096;
#[path = "checker_record_atoms.rs"]
mod atoms;
#[path = "checker_held_stores.rs"]
mod held_stores;
#[path = "checker_native_callbacks.rs"]
mod native_callbacks;
#[path = "checker_native_layouts.rs"]
mod native_layouts;

const CHECKER_SELECTOR: &[u8] = b"chkat2\x00";
const CHECKER_REFLECTION_SELECTOR: &[u8] = b"chkar2\x00";
const SIGNATURE_REFLECTION_FIELD: &[u8] = b"sigref";
#[path = "checker_graph_inputs.rs"]
mod graph_inputs;
pub use graph_inputs::{graph_body_checker_fields, graph_body_input};

const GRAPH_BODY_SELECTOR: &[u8] = b"grbody\x00";
const GRAPH_CHECKING_SELECTOR: &[u8] = b"grchec\x00";
const PRIOR_GRAPH_NAMESPACE_SELECTOR: &[u8] = b"grnam2\x00";
const CALLS_GRAPH_NAMESPACE_SELECTOR: &[u8] = b"grnam3\x00";
const PROOF_GRAPH_NAMESPACE_SELECTOR: &[u8] = b"grnam4\x00";
const GRAPH_NAMESPACE_SELECTOR: &[u8] = b"grnam5\x00";
const STORED_GRAPH_NAMESPACE_SELECTOR: &[u8] = b"grnam6\x00";
/// A namespace whose package identities name rows of its package path table in place of their spans.
const ENTRY_GRAPH_NAMESPACE_SELECTOR: &[u8] = b"grnam8\x00";
const PATHS_GRAPH_NAMESPACE_SELECTOR: &[u8] = b"grnam7\x00";
const MAX_STORED_EVIDENCE_BYTES: usize = 1_048_576;
const MAX_PROOF_BYTES: usize = 65_536;

const FAMILIES: &[&str] = &[
    "type",
    "type-identity",
    "identity-context",
    "binding",
    "scope",
    "binding-type",
    "reference",
    "return-value",
    "write",
    "builtin",
    "constructor",
    "requirement",
    "parameter",
    "signature",
    "diagnostic",
    "status",
    "default",
    "final-type",
    "native-call",
    "native-value",
    "native-read",
    "artifact-call",
    "artifact-protocol",
    "artifact-rust",
    "target",
    "identifier",
    "effect",
    "mutation",
    "ownership",
    "input-call",
    "input-local",
    "input-flow",
    "input-copy",
];

/// Encode one checked owner as one bounded Crumb row of the checker-record model.
pub fn encode_record(record: &CheckedRecord) -> Result<Vec<u8>, CodecFault> {
    let (selector, logical) = record_value(record)?;
    let row = RowRecord {
        key: selector.to_vec(),
        value: logical,
    };
    encode_rows(&checker_description(selector), vec![row], MAX_CHECKER_ROW_BYTES).map_err(CodecFault::Encoding)
}

/// Decode one complete Crumb row, then bind its profile, stable owner and semantic root.
pub fn decode_record(encoded: &[u8], profile: &str, owner: &str, root: &str) -> Result<CheckedRecord, CodecFault> {
    let record = decode_owned_record(encoded, profile, owner)?;
    if record.root != root {
        return Err(BodyChanged);
    }
    Ok(record)
}

/// Decode one complete Crumb row once and bind its profile and stable owner; it keeps the root its row carries.
pub fn decode_owned_record(encoded: &[u8], profile: &str, owner: &str) -> Result<CheckedRecord, CodecFault> {
    let record = decoded_record(encoded)?;
    if record.profile != profile {
        return Err(ProfileMismatch);
    }
    if record.owner != owner {
        return Err(OwnerMismatch);
    }
    Ok(record)
}

/// Hash every encoded record byte, including the model reference and fields excluded from semantic reuse.
pub fn content_digest(record: &CheckedRecord) -> Result<String, CodecFault> {
    Ok(format!("sha256:{}", hexlify(&Sha256::digest(encode_record(record)?))))
}

/// Hash the model description and canonical fields, excluding documentation and publication-only fields.
pub fn semantic_digest(record: &CheckedRecord) -> Result<String, CodecFault> {
    let mut budget = operation_budget(0).map_err(|_| Limit)?;
    let (selector, value) = record_value(record)?;
    let value = value_hash(value, &Projection::Canonical, &mut budget, false).map_err(|_| Malformed)?;
    let description =
        description_hash(&checker_description(selector).metadata, &mut budget, false).map_err(|_| Malformed)?;
    let preimage = format!("{}\n{}", hexlify(&description.digest), hexlify(&value.digest));
    Ok(format!("sha256:{}", hexlify(&Sha256::digest(preimage.as_bytes()))))
}

/// Project one validated checker record into its exact Crumb logical model.
fn record_value(record: &CheckedRecord) -> Result<(&'static [u8], Value), CodecFault> {
    validate(record)?;
    let (atoms, fields) = atoms::encode(&record.fields)?;
    let mut fields = vec![
        required_value(b"atoms_", atoms),
        required_value(b"family", Value::Text(family_name(record.family).to_owned())),
        required_value(b"fields", fields),
        required_value(b"held__", Value::Binary(held_stores::encode(&record.held)?)),
        required_value(
            native_callbacks::FIELD,
            native_callbacks::encode(&record.native_callbacks),
        ),
        required_value(native_layouts::FIELD, native_layouts::encode(&record.native_layouts)),
        required_value(b"owner_", Value::Text(record.owner.clone())),
        required_value(b"profil", Value::Text(record.profile.clone())),
        required_value(b"root__", Value::Text(record.root.clone())),
    ];
    let selector = if record.reflections.is_empty() {
        CHECKER_SELECTOR
    } else {
        let reflections = record.reflections.iter().map(|reflection| {
            Value::Tuple(vec![
                Value::Text(reflection.node.clone()),
                Value::Binary(reflection.record.clone()),
            ])
        });
        fields.push(required_value(
            SIGNATURE_REFLECTION_FIELD,
            Value::List(reflections.collect()),
        ));
        CHECKER_REFLECTION_SELECTOR
    };
    Ok((selector, Value::Record(fields)))
}

/// Admit exactly one checker-model row and reconstruct all schema-owned fields.
pub(super) fn decoded_record(encoded: &[u8]) -> Result<CheckedRecord, CodecFault> {
    if record_length(encoded.len()) > MAX_CHECKER_ROW_BYTES {
        return Err(LimitExceeded(
            "checker-record-bytes".into(),
            record_length(encoded.len()),
            MAX_CHECKER_ROW_BYTES,
        ));
    }
    let selector = checker_reference_selector(encoded)?;
    let descriptions = vec![checker_description(selector)];
    let rows = decode_rows(encoded, &descriptions, MAX_CHECKER_ROW_BYTES).map_err(|_| Malformed)?;
    let [row] = rows.as_slice() else {
        return Err(Malformed);
    };
    if row.key != selector {
        return Err(Malformed);
    }
    let Value::Record(values) = &row.value else {
        return Err(Malformed);
    };
    let reflections = row.key == CHECKER_REFLECTION_SELECTOR;
    if values.len() != 9 + usize::from(reflections) {
        return Err(Malformed);
    }
    let family = text_value(&values[1].value)?;
    let fields = atoms::decode(&values[0].value, &values[2].value)?;
    let reflections = if reflections {
        decoded_reflections(&values[9].value)?
    } else {
        Vec::new()
    };
    let record = CheckedRecord {
        profile: text_value(&values[7].value)?,
        owner: text_value(&values[6].value)?,
        root: text_value(&values[8].value)?,
        family: read_family(&family)?,
        held: match &values[3].value {
            Value::Binary(data) => held_stores::decode(data)?,
            _ => return Err(Malformed),
        },
        fields,
        reflections,
        native_layouts: native_layouts::decode(&values[5].value)?,
        native_callbacks: native_callbacks::decode(&values[4].value)?,
    };
    validate(&record)?;
    Ok(record)
}

/// Select the supplied model from the reference prelude before opening any fields.
fn checker_reference_selector(encoded: &[u8]) -> Result<&[u8], CodecFault> {
    let mut encoded = encoded.strip_prefix(b"CRMB\x01\x01\x00").ok_or(Malformed)?;
    let mut frame = read_frame(&mut encoded).map_err(|_| Malformed)?;
    if !encoded.is_empty() || read_length(&mut frame).map_err(|_| Malformed)? != 1 {
        return Err(Malformed);
    }
    let mut shape = frame.strip_prefix(&[1]).ok_or(Malformed)?;
    let selector = read_frame(&mut shape).map_err(|_| Malformed)?;
    if selector == CHECKER_SELECTOR || selector == CHECKER_REFLECTION_SELECTOR {
        Ok(selector)
    } else {
        Err(Malformed)
    }
}

/// Read the typed reflection list of a reflection-bearing row; the row selector requires at least one.
fn decoded_reflections(value: &Value) -> Result<Vec<CheckedReflection>, CodecFault> {
    let Value::List(reflections) = value else {
        return Err(Malformed);
    };
    if reflections.is_empty() {
        return Err(Malformed);
    }
    reflections
        .iter()
        .map(|reflection| match reflection {
            Value::Tuple(items) => match items.as_slice() {
                [Value::Text(node), Value::Binary(record)] => Ok(CheckedReflection {
                    node: node.clone(),
                    record: record.clone(),
                }),
                _ => Err(Malformed),
            },
            _ => Err(Malformed),
        })
        .collect()
}

/// Require one logical Crumb string value.
fn text_value(value: &Value) -> Result<String, CodecFault> {
    match value {
        Value::Text(text) => Ok(text.clone()),
        _ => Err(Malformed),
    }
}

/// Require one logical Crumb string list without accepting nested or alternate values.
fn text_values(value: &Value) -> Result<Vec<String>, CodecFault> {
    match value {
        Value::List(items) => items.iter().map(text_value).collect(),
        _ => Err(Malformed),
    }
}

/// Declare the complete checker-record model while keeping its repeated wire header referenced.
fn checker_description(selector: &[u8]) -> Description {
    let mut fields = vec![
        ModelField::new(b"atoms_", "atoms", "list<string>"),
        ModelField::new(b"family", "family", "string"),
        ModelField::new(b"fields", "fields", "list<tuple<u8,u32,u32,list<u32>>>"),
        ModelField::new(b"held__", "held_stores", "binary"),
        ModelField::new(
            native_callbacks::FIELD,
            "native_callbacks",
            "list<tuple<string,list<tuple<u32,u32>>>>",
        ),
        ModelField::new(native_layouts::FIELD, "native_layouts", "list<tuple<string,u8>>"),
        ModelField::new(b"owner_", "owner", "string"),
        ModelField::new(b"profil", "profile", "string"),
        ModelField::new(b"root__", "root", "string"),
    ];
    let path = if selector == CHECKER_REFLECTION_SELECTOR {
        fields.push(ModelField::new(
            SIGNATURE_REFLECTION_FIELD,
            "signature_reflections",
            "list<tuple<string,binary>>",
        ));
        CHECKER_REFLECTION_SCHEMA
    } else {
        CHECKER_SCHEMA
    };
    model_description(selector, path, &fields)
}

/// Require one logical Crumb byte-string value.
fn binary_value(value: &Value) -> Result<Vec<u8>, CodecFault> {
    match value {
        Value::Binary(data) => Ok(data.clone()),
        _ => Err(Malformed),
    }
}

/// Describe one graph-selected checked owner while retaining Body IR as opaque kernel bytes.
fn graph_body_description() -> Description {
    model_description(
        GRAPH_BODY_SELECTOR,
        "incan.checker-graph-body/1",
        &[
            ModelField::new(b"bodyir", "body_ir", "binary"),
            ModelField::new(b"final_", "final", "binary"),
            ModelField::new(b"ident_", "identity", "string"),
            ModelField::new(b"item__", "item", "binary"),
            ModelField::new(b"local_", "local", "binary"),
        ],
    )
}

/// A settled checking pair permits Body IR production from the current graph revision.
fn graph_checking_description() -> Description {
    model_description(
        GRAPH_CHECKING_SELECTOR,
        "incan.checker-graph-pair/1",
        &[
            ModelField::new(b"final_", "final", "binary"),
            ModelField::new(b"ident_", "identity", "string"),
            ModelField::new(b"local_", "local", "binary"),
        ],
    )
}

/// Describe a checked namespace and the fields known to the selected wire version.
fn graph_namespace_description(version: i64) -> Description {
    let mut fields = vec![ModelField::new(b"bodyir", "body_ir", "binary")];
    if version >= 3 {
        fields.push(ModelField::new(
            b"calls_",
            "call_reads",
            "list<tuple<string,string,string>>",
        ));
    }
    fields.extend([
        ModelField::new(b"iface_", "interface", "binary"),
        ModelField::new(b"inputs", "lowering_inputs", "list<string>"),
        ModelField::new(b"module", "module", "string"),
        ModelField::new(b"roots_", "package_roots", "list<string>"),
    ]);
    if version >= 7 {
        fields.insert(5, ModelField::new(b"paths_", "package_paths", "list<binary>"));
        fields.extend([
            ModelField::new(b"stores", "stored_callable_evidence", "binary"),
            ModelField::new(b"warn__", "warnings", "binary"),
            ModelField::new(b"zproof", "identity_proof", "binary"),
        ]);
        if version == 8 {
            fields.insert(
                fields.len() - 1,
                ModelField::new(b"xexit_", "invalid_exit_status", "option<i64>"),
            );
            return model_description(
                ENTRY_GRAPH_NAMESPACE_SELECTOR,
                "incan.checker-graph-namespace/10/entry-status",
                &fields,
            );
        }
        return model_description(
            PATHS_GRAPH_NAMESPACE_SELECTOR,
            "incan.checker-graph-namespace/10/package-paths",
            &fields,
        );
    }
    match version {
        2 => model_description(
            PRIOR_GRAPH_NAMESPACE_SELECTOR,
            "incan.checker-graph-namespace/2",
            &fields,
        ),
        3 => model_description(
            CALLS_GRAPH_NAMESPACE_SELECTOR,
            "incan.checker-graph-namespace/3",
            &fields,
        ),
        4 => {
            fields.push(ModelField::new(b"zproof", "identity_proof", "binary"));
            model_description(
                PROOF_GRAPH_NAMESPACE_SELECTOR,
                "incan.checker-graph-namespace/4",
                &fields,
            )
        }
        _ => {
            if version == 6 {
                fields.push(ModelField::new(b"stores", "stored_callable_evidence", "binary"));
            }
            fields.push(ModelField::new(b"warn__", "warnings", "binary"));
            fields.push(ModelField::new(b"zproof", "identity_proof", "binary"));
            if version == 6 {
                model_description(
                    STORED_GRAPH_NAMESPACE_SELECTOR,
                    "incan.checker-graph-namespace/10/stored-callables",
                    &fields,
                )
            } else {
                model_description(
                    GRAPH_NAMESPACE_SELECTOR,
                    "incan.checker-graph-namespace/10/warnings",
                    &fields,
                )
            }
        }
    }
}

/// Reject unknown capabilities and duplicate/unsorted fields; an empty supported family remains explicit.
pub(crate) fn validate(record: &CheckedRecord) -> Result<(), CodecFault> {
    if record.profile != CHECKER_PROFILE {
        return Err(ProfileMismatch);
    }
    if record.owner.is_empty() || !full_digest(&record.root) {
        return Err(Malformed);
    }
    if record.fields.len() > MAX_FIELDS {
        return Err(Limit);
    }
    let mut allocation_count = -1;
    let mut largest_binding_scope = -1;
    let mut previous: (&str, &str, &str) = ("", "", "");
    for field in &record.fields {
        // Field names are versioned schema vocabulary, never native field offsets or Debug spellings.
        if !FAMILIES.contains(&field.family.as_str()) {
            return Err(Unsupported(field.family.clone()));
        }
        let (family, node, selector) = (field.family.as_str(), field.node.as_str(), field.selector.as_str());
        if family < previous.0
            || (family == previous.0 && node < previous.1)
            || (family == previous.0 && node == previous.1 && selector <= previous.2)
            || field.values.len() > MAX_FIELDS
        {
            return Err(Malformed);
        }
        validate_field(field)?;
        if family == "scope" {
            if record.family == CheckedFamily::Declaration {
                return Err(Malformed);
            }
            allocation_count = allocated_scope_index(field)?;
        } else if family == "binding" && field.values.len() == 2 {
            largest_binding_scope = largest_binding_scope.max(allocated_scope_index(field)?);
        }
        previous = (family, node, selector);
    }
    if largest_binding_scope > allocation_count {
        return Err(Malformed);
    }
    if record.reflections.len() > MAX_FIELDS - record.fields.len() {
        return Err(Limit);
    }
    held_stores::validate(&record.held)?;
    let mut previous = "";
    for reflection in &record.reflections {
        if reflection.node.as_str() <= previous || reflection.record.is_empty() {
            return Err(Malformed);
        }
        previous = &reflection.node;
    }
    native_layouts::validate(
        &record.native_layouts,
        MAX_FIELDS - record.fields.len() - record.reflections.len(),
    )?;
    native_callbacks::validate(
        &record.native_callbacks,
        MAX_FIELDS - record.fields.len() - record.reflections.len() - record.native_layouts.len(),
    )?;
    Ok(())
}

/// The persistent stage tag is independent of compiler enum discriminants.
fn family_name(family: CheckedFamily) -> &'static str {
    match family {
        CheckedFamily::Declaration => "declaration",
        CheckedFamily::Local => "local",
        CheckedFamily::Final => "final",
    }
}

/// Unknown stage tags require a new admitted codec profile.
fn read_family(value: &str) -> Result<CheckedFamily, CodecFault> {
    match value {
        "declaration" => Ok(CheckedFamily::Declaration),
        "local" => Ok(CheckedFamily::Local),
        "final" => Ok(CheckedFamily::Final),
        _ => Err(Unsupported(value.to_owned())),
    }
}

/// Split native rows of at least four primitives into canonical fields.
fn native_rows(rows: &[Vec<String>]) -> Result<Vec<CanonicalField>, CodecFault> {
    rows.iter()
        .map(|row| {
            if row.len() < 4 {
                return Err(Malformed);
            }
            Ok(CanonicalField {
                family: row[0].clone(),
                node: row[1].clone(),
                selector: row[2].clone(),
                values: row[3..].to_vec(),
            })
        })
        .collect()
}

/// Convert native field primitives into the schema; this boundary never accepts native dump bytes.
pub fn from_native_fields(rows: &[Vec<String>]) -> Result<CheckedRecord, CodecFault> {
    from_headed_fields(rows, Vec::new(), Vec::new(), Vec::new(), Vec::new())
}

/// Read rows whose header names their family, with the reflections that travel beside them, and validate them once.
fn from_headed_fields(
    rows: &[Vec<String>],
    reflections: Vec<CheckedReflection>,
    native_layouts: Vec<CheckedNativeLayout>,
    native_callbacks: Vec<CheckedNativeCallback>,
    held: Vec<CheckedHeldStore>,
) -> Result<CheckedRecord, CodecFault> {
    let Some(header) = rows.first() else {
        return Err(Malformed);
    };
    if header.len() != 5 || header[0] != "header" {
        return Err(Malformed);
    }
    let fields = native_rows(&rows[1..])?;
    let record = CheckedRecord {
        profile: header[4].clone(),
        owner: header[1].clone(),
        root: header[2].clone(),
        family: read_family(&header[3])?,
        fields,
        reflections,
        native_layouts,
        native_callbacks,
        held,
    };
    validate(&record)?;
    Ok(record)
}

/// Assign the schema-owned pending family to native owner/root/profile metadata and canonical field primitives.
pub fn from_native_local_fields(rows: &[Vec<String>]) -> Result<CheckedRecord, CodecFault> {
    from_family_fields(
        rows,
        CheckedFamily::Local,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    )
}

/// Assign the schema-owned settled family to native owner/root/profile metadata and canonical field primitives.
pub fn from_native_final_fields(rows: &[Vec<String>]) -> Result<CheckedRecord, CodecFault> {
    from_family_fields(
        rows,
        CheckedFamily::Final,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    )
}

/// Attach or verify one family on fresh producer rows or a decoded graph value retained for re-publication.
fn from_family_fields(
    rows: &[Vec<String>],
    family: CheckedFamily,
    reflections: Vec<CheckedReflection>,
    native_layouts: Vec<CheckedNativeLayout>,
    native_callbacks: Vec<CheckedNativeCallback>,
    held: Vec<CheckedHeldStore>,
) -> Result<CheckedRecord, CodecFault> {
    let Some(header) = rows.first() else {
        return Err(Malformed);
    };
    if header.is_empty() || header[0] != "header" {
        return Err(Malformed);
    }
    let profile = match header.len() {
        4 => header[3].clone(),
        5 if header[3] == family_name(family) => header[4].clone(),
        _ => return Err(Malformed),
    };
    let fields = native_rows(&rows[1..])?;
    let record = CheckedRecord {
        profile,
        owner: header[1].clone(),
        root: header[2].clone(),
        family,
        fields,
        reflections,
        native_layouts,
        native_callbacks,
        held,
    };
    validate(&record)?;
    Ok(record)
}

/// Project a record's positional fields as rows, retaining every field and ordered value. Its typed reflections
/// travel beside the rows in [`checker_fields`].
fn native_fields(record: &CheckedRecord) -> Vec<Vec<String>> {
    let mut rows = vec![vec![
        "header".to_owned(),
        record.owner.clone(),
        record.root.clone(),
        family_name(record.family).to_owned(),
        record.profile.clone(),
    ]];
    for field in &record.fields {
        let mut row = vec![field.family.clone(), field.node.clone(), field.selector.clone()];
        row.extend(field.values.iter().cloned());
        rows.push(row);
    }
    rows
}

/// Convert one checker record's transient native form into the schema for its family. The rows say every positional
/// field; typed reflections and value-held dependencies travel beside them unchanged.
pub fn from_checker_fields(fields: &CheckerFields, family: CheckedFamily) -> Result<CheckedRecord, CodecFault> {
    let reflections = fields.reflections.clone();
    let native_layouts = fields.native_layouts.clone();
    let native_callbacks = fields.native_callbacks.clone();
    let record = match family {
        CheckedFamily::Declaration => from_headed_fields(
            &fields.rows,
            reflections,
            native_layouts,
            native_callbacks,
            fields.held.clone(),
        )?,
        CheckedFamily::Local | CheckedFamily::Final => from_family_fields(
            &fields.rows,
            family,
            reflections,
            native_layouts,
            native_callbacks,
            fields.held.clone(),
        )?,
    };
    if record.family != family {
        return Err(Malformed);
    }
    Ok(record)
}

/// Validate one record, then project its positional rows, typed reflections and holder dependencies.
pub fn checker_fields(record: &CheckedRecord) -> Result<CheckerFields, CodecFault> {
    validate(record)?;
    Ok(decoded_checker_fields(record))
}

/// Project a record that one of this codec's decoders returned, which validated it already.
pub fn decoded_checker_fields(record: &CheckedRecord) -> CheckerFields {
    CheckerFields {
        rows: native_fields(record),
        reflections: record.reflections.clone(),
        native_layouts: record.native_layouts.clone(),
        native_callbacks: record.native_callbacks.clone(),
        held: record.held.clone(),
    }
}

/// Restore the scalar capture producer's original implicit local/final header after validating its typed family.
pub fn callable_checker_fields(record: &CheckedRecord) -> Result<CheckerFields, CodecFault> {
    let mut fields = checker_fields(record)?;
    if record.family != CheckedFamily::Declaration {
        fields.rows[0] = vec![
            "header".to_owned(),
            record.owner.clone(),
            record.root.clone(),
            record.profile.clone(),
        ];
    }
    Ok(fields)
}

/// Encode graph-selected body pairs independently of the unit description and callable-body product cache.
///
/// Each pair is decoded before framing, so an owner mismatch, changed body root or crossed local/final family
/// cannot enter the transport. Strict owner order gives equivalent selections one canonical byte representation.
pub fn encode_graph_body_values(values: &[GraphBodyValue]) -> Result<Vec<u8>, CodecFault> {
    if values.len() > MAX_FIELDS {
        return Err(Limit);
    }
    let mut rows = Vec::with_capacity(values.len());
    let mut previous = "";
    for value in values {
        if value.identity.is_empty() || value.identity.as_str() <= previous {
            return Err(Malformed);
        }
        validate_graph_body_value(value)?;
        rows.push(RowRecord {
            key: GRAPH_BODY_SELECTOR.to_vec(),
            value: Value::Record(vec![
                required_value(b"bodyir", Value::Binary(value.body_ir.clone())),
                required_value(b"final_", Value::Binary(value.r#final.clone())),
                required_value(b"ident_", Value::Text(value.identity.clone())),
                required_value(b"item__", Value::Binary(value.item.clone())),
                required_value(b"local_", Value::Binary(value.local.clone())),
            ]),
        });
        previous = &value.identity;
    }
    encode_rows(&graph_body_description(), rows, MAX_CHECKER_ROW_BYTES).map_err(|_| Limit)
}

/// Publish completed checking work as one typed input for an independent Body IR evaluation.
pub fn encode_graph_checking_pair(identity: &str, local: &[u8], r#final: &[u8]) -> Result<Vec<u8>, CodecFault> {
    checked_pair(identity, local, r#final)?;
    encode_graph_row(
        GRAPH_CHECKING_SELECTOR,
        &graph_checking_description(),
        vec![
            required_value(b"final_", Value::Binary(r#final.to_vec())),
            required_value(b"ident_", Value::Text(identity.to_owned())),
            required_value(b"local_", Value::Binary(local.to_vec())),
        ],
    )
    .map_err(CodecFault::Encoding)
}

/// Accept only a complete graph body or one separately typed settled pair ready for Body IR.
pub fn decode_graph_checking_inputs(encoded: &[u8]) -> Result<Vec<GraphBodyFields>, CodecFault> {
    if let Ok(complete) = decode_graph_body_values(encoded) {
        return Ok(complete);
    }
    let fields =
        decode_graph_row(encoded, GRAPH_CHECKING_SELECTOR, &graph_checking_description(), 3).map_err(|_| Malformed)?;
    let identity = text_value(&fields[1].value)?;
    let [local, settled] = checked_pair(
        &identity,
        &binary_value(&fields[2].value)?,
        &binary_value(&fields[0].value)?,
    )?;
    Ok(vec![GraphBodyFields {
        identity,
        local: decoded_checker_fields(&local),
        final_fields: decoded_checker_fields(&settled),
        body_ir: Vec::new(),
        item: Vec::new(),
    }])
}

/// Decode and authenticate every selected body pair before projecting its canonical native field primitives.
pub fn decode_graph_body_values(encoded: &[u8]) -> Result<Vec<GraphBodyFields>, CodecFault> {
    let rows = decode_rows(encoded, &vec![graph_body_description()], MAX_CHECKER_ROW_BYTES).map_err(|_| Malformed)?;
    if rows.len() > MAX_FIELDS {
        return Err(Limit);
    }
    let mut selected = Vec::with_capacity(rows.len());
    let mut previous = String::new();
    for row in rows {
        if row.key != GRAPH_BODY_SELECTOR {
            return Err(Malformed);
        }
        let Value::Record(fields) = &row.value else {
            return Err(Malformed);
        };
        if fields.len() != 5 {
            return Err(Malformed);
        }
        let value = GraphBodyValue {
            identity: text_value(&fields[2].value)?,
            local: binary_value(&fields[4].value)?,
            r#final: binary_value(&fields[1].value)?,
            body_ir: binary_value(&fields[0].value)?,
            item: binary_value(&fields[3].value)?,
        };
        if value.identity.is_empty() || value.identity <= previous {
            return Err(Malformed);
        }
        let mut page = decode_graph_body_page(&value.identity, &value.local, &value.r#final, &value.body_ir)?;
        page.item = value.item;
        selected.push(page);
        previous = value.identity;
    }
    Ok(selected)
}

/// Authenticate one already unframed owner page while the native framing workaround remains removable.
pub fn decode_graph_body_page(
    identity: &str,
    local: &[u8],
    r#final: &[u8],
    body_ir: &[u8],
) -> Result<GraphBodyFields, CodecFault> {
    if body_ir.is_empty() {
        return Err(Malformed);
    }
    let [pending, settled] = checked_pair(identity, local, r#final)?;
    Ok(GraphBodyFields {
        identity: identity.to_owned(),
        local: decoded_checker_fields(&pending),
        final_fields: decoded_checker_fields(&settled),
        body_ir: body_ir.to_vec(),
        item: Vec::new(),
    })
}

/// A namespace publishes the complete, sorted set of package roots observed by its checker.
pub fn validate_package_roots(roots: &[String]) -> Result<(), CodecFault> {
    if roots.len() > MAX_FIELDS {
        return Err(Limit);
    }
    let mut previous = "";
    for root in roots {
        if root.as_str() <= previous {
            return Err(Malformed);
        }
        previous = root;
    }
    Ok(())
}

/// A namespace's package path table: each row one encoded path, none empty, within the record's field bound.
pub fn validate_package_paths(paths: &[Vec<u8>]) -> Result<(), CodecFault> {
    if paths.len() > MAX_FIELDS {
        return Err(Limit);
    }
    if paths.iter().any(Vec::is_empty) {
        return Err(Malformed);
    }
    Ok(())
}

/// Require one logical Crumb list of byte strings.
fn binary_values(value: &Value) -> Result<Vec<Vec<u8>>, CodecFault> {
    match value {
        Value::List(items) => items.iter().map(binary_value).collect(),
        _ => Err(Malformed),
    }
}

/// Encode one checked namespace as one Crumb row while its compiler-owned payloads stay opaque.
pub fn encode_graph_namespace_value(value: &GraphNamespaceValue) -> Result<Vec<u8>, CodecFault> {
    encode_graph_namespace_with_warnings(value, &[])
}

/// Frame the checked namespace together with its ordered diagnostics, opaque to the graph codec.
pub fn encode_graph_namespace_with_warnings(
    value: &GraphNamespaceValue,
    warnings: &[u8],
) -> Result<Vec<u8>, CodecFault> {
    if !value.call_reads_known || value.module.is_empty() || value.interface.is_empty() || value.body_ir.is_empty() {
        return Err(Malformed);
    }
    validate_package_roots(&value.package_roots)?;
    let mut flattened = Vec::with_capacity(value.lowering_inputs.len() * 2);
    let mut previous = "";
    for input in &value.lowering_inputs {
        let [identity, witness] = input.as_slice() else {
            return Err(Malformed);
        };
        if identity.is_empty() || witness.is_empty() || identity.as_str() <= previous {
            return Err(Malformed);
        }
        flattened.extend([Value::Text(identity.clone()), Value::Text(witness.clone())]);
        previous = identity;
    }
    let mut fields = vec![
        required_value(b"bodyir", Value::Binary(value.body_ir.clone())),
        required_value(b"calls_", Value::List(call_read_values(&value.call_reads)?)),
        required_value(b"iface_", Value::Binary(value.interface.clone())),
        required_value(b"inputs", Value::List(flattened)),
        required_value(b"module", Value::Text(value.module.clone())),
        required_value(
            b"roots_",
            Value::List(value.package_roots.iter().cloned().map(Value::Text).collect()),
        ),
    ];
    let (mut version, mut key) = (3, CALLS_GRAPH_NAMESPACE_SELECTOR);
    if value.identity_proof.len() > MAX_PROOF_BYTES || value.stored_callable_evidence.len() > MAX_STORED_EVIDENCE_BYTES
    {
        return Err(Limit);
    }
    validate_package_paths(&value.package_paths)?;
    if !value.package_paths.is_empty() && value.identity_proof.is_empty() {
        return Err(Malformed);
    }
    if value.entry_exit_status_known {
        let paths = value.package_paths.iter().cloned().map(Value::Binary).collect();
        fields.insert(5, required_value(b"paths_", Value::List(paths)));
        fields.extend([
            required_value(b"stores", Value::Binary(value.stored_callable_evidence.clone())),
            required_value(b"warn__", Value::Binary(warnings.to_vec())),
            required_value(
                b"xexit_",
                crate::namespace_headers::encode_exit_status(value.invalid_exit_status),
            ),
            required_value(b"zproof", Value::Binary(value.identity_proof.clone())),
        ]);
        (version, key) = (8, ENTRY_GRAPH_NAMESPACE_SELECTOR);
    } else if !value.package_paths.is_empty() {
        let paths = value.package_paths.iter().cloned().map(Value::Binary).collect();
        fields.insert(5, required_value(b"paths_", Value::List(paths)));
        fields.extend([
            required_value(b"stores", Value::Binary(value.stored_callable_evidence.clone())),
            required_value(b"warn__", Value::Binary(warnings.to_vec())),
            required_value(b"zproof", Value::Binary(value.identity_proof.clone())),
        ]);
        (version, key) = (7, PATHS_GRAPH_NAMESPACE_SELECTOR);
    } else if !value.identity_proof.is_empty() {
        (version, key) = (4, PROOF_GRAPH_NAMESPACE_SELECTOR);
        if !value.stored_callable_evidence.is_empty() {
            if value.stored_callable_evidence.len() > MAX_STORED_EVIDENCE_BYTES {
                return Err(Limit);
            }
            (version, key) = (6, STORED_GRAPH_NAMESPACE_SELECTOR);
            fields.push(required_value(
                b"stores",
                Value::Binary(value.stored_callable_evidence.clone()),
            ));
            fields.push(required_value(b"warn__", Value::Binary(warnings.to_vec())));
        } else if !warnings.is_empty() {
            (version, key) = (5, GRAPH_NAMESPACE_SELECTOR);
            fields.push(required_value(b"warn__", Value::Binary(warnings.to_vec())));
        }
        fields.push(required_value(b"zproof", Value::Binary(value.identity_proof.clone())));
    } else if !warnings.is_empty() || !value.stored_callable_evidence.is_empty() {
        return Err(Malformed);
    }
    let record = RowRecord {
        key: key.to_vec(),
        value: Value::Record(fields),
    };
    encode_rows(
        &graph_namespace_description(version),
        vec![record],
        MAX_CHECKER_ROW_BYTES,
    )
    .map_err(|_| Limit)
}

/// Materialize one validated namespace when the caller requires independently owned payloads.
pub fn decode_graph_namespace_value(encoded: &[u8]) -> Result<GraphNamespaceValue, CodecFault> {
    let value = decode_owned_namespace_view(encoded)?;
    Ok(GraphNamespaceValue {
        entry_exit_status_known: value.entry_exit_status_known,
        invalid_exit_status: value.invalid_exit_status,
        module: value.module,
        interface: view_bytes(&value.interface),
        identity_proof: value.identity_proof,
        stored_callable_evidence: value.stored_callable_evidence,
        body_ir: view_bytes(&value.body_ir),
        lowering_inputs: value.lowering_inputs,
        package_paths: value.package_paths,
        package_roots: value.package_roots,
        call_reads: value.call_reads,
        call_reads_known: value.call_reads_known,
    })
}

/// Admit owned transport bytes while keeping their namespace fields anchored in the same envelope.
pub fn decode_owned_namespace_view(encoded: &[u8]) -> Result<GraphNamespaceView, CodecFault> {
    let owner = mapped_bytes(&encoded.to_vec()).map_err(|_| Malformed)?;
    let view = complete_view(&owner).ok_or(Malformed)?;
    decode_graph_namespace_view(&view)
}

/// Lend just the executable bytes of a current namespace record written by this compiler.
pub fn published_namespace_body(view: &MappedView) -> Result<MappedView, CodecFault> {
    let mut budget = operation_budget(MAX_CHECKER_ROW_BYTES * 4).map_err(|_| Malformed)?;
    let descriptions = vec![
        graph_namespace_description(8),
        graph_namespace_description(7),
        graph_namespace_description(6),
        graph_namespace_description(5),
        graph_namespace_description(4),
        graph_namespace_description(3),
    ];
    let rows = admit_rows_view(view, descriptions, MAX_CHECKER_ROW_BYTES, &mut budget).map_err(|_| Malformed)?;
    let width = match row_key(&rows, 0).as_slice() {
        ENTRY_GRAPH_NAMESPACE_SELECTOR => 11,
        PATHS_GRAPH_NAMESPACE_SELECTOR => 10,
        STORED_GRAPH_NAMESPACE_SELECTOR => 9,
        GRAPH_NAMESPACE_SELECTOR => 8,
        PROOF_GRAPH_NAMESPACE_SELECTOR => 7,
        CALLS_GRAPH_NAMESPACE_SELECTOR => 6,
        _ => return Err(Malformed),
    };
    if row_count(&rows) != 1 || row_field_count(&rows, 0) != width {
        return Err(Malformed);
    }
    binary_field_at(&rows, 0, &b"bodyir".to_vec(), &mut budget).map_err(|_| Malformed)
}

/// Validate the envelope and materialize only the namespace's small logical metadata.
pub fn decode_graph_namespace_view(view: &MappedView) -> Result<GraphNamespaceView, CodecFault> {
    let mut budget = operation_budget(MAX_CHECKER_ROW_BYTES * 4).map_err(|_| Malformed)?;
    let descriptions = vec![
        graph_namespace_description(8),
        graph_namespace_description(7),
        graph_namespace_description(6),
        graph_namespace_description(5),
        graph_namespace_description(4),
        graph_namespace_description(3),
        graph_namespace_description(2),
    ];
    let rows = admit_rows_view(view, descriptions, MAX_CHECKER_ROW_BYTES, &mut budget).map_err(|_| Malformed)?;
    if row_count(&rows) != 1 {
        return Err(Malformed);
    }
    let key = row_key(&rows, 0);
    let entry_exit_status_known = key == ENTRY_GRAPH_NAMESPACE_SELECTOR;
    let has_paths = key == PATHS_GRAPH_NAMESPACE_SELECTOR || entry_exit_status_known;
    let has_storage = has_paths || key == STORED_GRAPH_NAMESPACE_SELECTOR;
    let has_warnings = has_storage || key == GRAPH_NAMESPACE_SELECTOR;
    let has_proof = has_warnings || key == PROOF_GRAPH_NAMESPACE_SELECTOR;
    let current = has_proof || key == CALLS_GRAPH_NAMESPACE_SELECTOR;
    if !current && key != PRIOR_GRAPH_NAMESPACE_SELECTOR {
        return Err(Malformed);
    }
    let width = 5
        + i64::from(current)
        + i64::from(has_proof)
        + i64::from(has_warnings)
        + i64::from(has_storage)
        + i64::from(has_paths)
        + i64::from(entry_exit_status_known);
    if row_field_count(&rows, 0) != width {
        return Err(Malformed);
    }
    let binary = |budget: &mut _, identity: &[u8]| binary_field_at(&rows, 0, &identity.to_vec(), budget);
    let field = |budget: &mut _, identity: &[u8]| read_field_at(&rows, 0, &identity.to_vec(), budget);
    let warnings = if has_warnings {
        let warnings = binary(&mut budget, b"warn__").map_err(|_| Malformed)?;
        if !has_storage && view_len(&warnings) == 0 {
            return Err(Malformed);
        }
        Some(warnings)
    } else {
        None
    };
    let mut proof = Vec::new();
    if has_proof {
        let proof_view = binary(&mut budget, b"zproof").map_err(|_| Malformed)?;
        if (!entry_exit_status_known && view_len(&proof_view) == 0)
            || view_len(&proof_view) > record_length(MAX_PROOF_BYTES)
        {
            return Err(Malformed);
        }
        proof = view_bytes(&proof_view);
    }
    let stored_callable_evidence = if has_storage {
        let evidence = binary(&mut budget, b"stores").map_err(|_| Malformed)?;
        if (!has_paths && view_len(&evidence) == 0) || view_len(&evidence) > record_length(MAX_STORED_EVIDENCE_BYTES) {
            return Err(Malformed);
        }
        view_bytes(&evidence)
    } else {
        Vec::new()
    };
    let body_ir = binary(&mut budget, b"bodyir").map_err(|_| Malformed)?;
    let interface = binary(&mut budget, b"iface_").map_err(|_| Malformed)?;
    let mut call_reads = Vec::new();
    if current {
        let calls = field(&mut budget, b"calls_").map_err(|_| Malformed)?;
        call_reads = decoded_call_reads(&calls)?;
    }
    let flattened = text_values(&field(&mut budget, b"inputs").map_err(|_| Malformed)?)?;
    let module = text_value(&field(&mut budget, b"module").map_err(|_| Malformed)?)?;
    let roots = text_values(&field(&mut budget, b"roots_").map_err(|_| Malformed)?)?;
    validate_package_roots(&roots)?;
    let package_paths = if has_paths {
        let paths = binary_values(&field(&mut budget, b"paths_").map_err(|_| Malformed)?)?;
        if paths.is_empty() && !entry_exit_status_known {
            return Err(Malformed);
        }
        validate_package_paths(&paths)?;
        paths
    } else {
        Vec::new()
    };
    if module.is_empty() || view_len(&interface) == 0 || view_len(&body_ir) == 0 || flattened.len() % 2 != 0 {
        return Err(Malformed);
    }
    let mut lowering_inputs = Vec::with_capacity(flattened.len() / 2);
    let mut previous = "";
    for pair in flattened.chunks_exact(2) {
        let (identity, witness) = (&pair[0], &pair[1]);
        if identity.is_empty() || witness.is_empty() || identity.as_str() <= previous {
            return Err(Malformed);
        }
        lowering_inputs.push(vec![identity.clone(), witness.clone()]);
        previous = identity;
    }
    // A row identity is meaningful only under the proof that binds this namespace's path table.
    if !package_paths.is_empty() && proof.is_empty() {
        return Err(Malformed);
    }
    let invalid_exit_status = if entry_exit_status_known {
        crate::namespace_headers::decode_exit_status(&field(&mut budget, b"xexit_").map_err(|_| Malformed)?)
            .map_err(|_| Malformed)?
    } else {
        None
    };
    Ok(GraphNamespaceView {
        entry_exit_status_known,
        invalid_exit_status,
        module,
        interface,
        identity_proof: proof,
        stored_callable_evidence,
        body_ir,
        lowering_inputs,
        package_roots: roots,
        call_reads,
        call_reads_known: current,
        warnings,
        package_paths,
    })
}

/// Read one validated checker record's position-free semantic root for its logical record key.
pub fn record_root(encoded: &[u8]) -> Result<String, CodecFault> {
    Ok(decoded_record(encoded)?.root)
}

/// The field family whose selectors a publication binds as Rust lookup reads.
const NATIVE_READ_FAMILY: &str = "native-read";
/// The field family that carries an owner's checked Rust calls and argument conversions.
const RUST_ARTIFACT_FAMILY: &str = "artifact-rust";

/// Keep, from one owner's three decoded records, what its publication reads: each root, the Rust lookup reads of the
/// declaration and final records, and the checked Rust calls and signature reflections of the local record.
pub(crate) fn admitted_records(
    declaration: CheckedRecord,
    local: CheckedRecord,
    settled: CheckedRecord,
) -> AdmittedCheckerRecords {
    AdmittedCheckerRecords {
        declaration: admitted(declaration, NATIVE_READ_FAMILY, false),
        local: admitted(local, RUST_ARTIFACT_FAMILY, true),
        r#final: admitted(settled, NATIVE_READ_FAMILY, false),
    }
}

/// Move one record's root, the fields of one family and, when kept, its reflections out of the decoded record.
fn admitted(record: CheckedRecord, family: &str, reflections: bool) -> AdmittedCheckerRecord {
    AdmittedCheckerRecord {
        root: record.root,
        fields: record
            .fields
            .into_iter()
            .filter(|field| field.family == family)
            .collect(),
        reflections: if reflections { record.reflections } else { Vec::new() },
    }
}

/// The admitted record of one family, or a refusal that names the owner and record a value was built without.
fn admitted_record(value: &CompiledBodyValue, family: CheckedFamily) -> Result<&AdmittedCheckerRecord, String> {
    let Some(records) = &value.admitted else {
        return Err(format!(
            "compiled owner {} carries no admitted {family:?} checker record",
            value.identity
        ));
    };
    Ok(match family {
        CheckedFamily::Declaration => &records.declaration,
        CheckedFamily::Local => &records.local,
        CheckedFamily::Final => &records.r#final,
    })
}

/// Read the semantic root of one of an owner's records from the decode that authenticated it.
pub fn admitted_root(value: &CompiledBodyValue, family: CheckedFamily) -> Result<String, String> {
    Ok(admitted_record(value, family)?.root.clone())
}

/// Read the publication-bound fields of one of an owner's records from the decode that authenticated it.
pub fn admitted_fields(value: &CompiledBodyValue, family: CheckedFamily) -> Result<Vec<CanonicalField>, String> {
    Ok(admitted_record(value, family)?.fields.clone())
}

/// Read the signature reflections of an owner's local record from the decode that authenticated it.
pub fn admitted_reflections(value: &CompiledBodyValue) -> Result<Vec<CheckedReflection>, String> {
    Ok(admitted_record(value, CheckedFamily::Local)?.reflections.clone())
}

/// Require a complete checked body transport to supply both the checking pair and executable frame.
fn validate_graph_body_value(value: &GraphBodyValue) -> Result<[CheckedRecord; 2], CodecFault> {
    if value.body_ir.is_empty() {
        return Err(Malformed);
    }
    checked_pair(&value.identity, &value.local, &value.r#final)
}

/// Bind both independently produced stages to one checked identity and semantic syntax root.
fn checked_pair(identity: &str, pending: &[u8], settled: &[u8]) -> Result<[CheckedRecord; 2], CodecFault> {
    let local = decode_owned_record(pending, CHECKER_PROFILE, identity)?;
    let settled = decode_owned_record(settled, CHECKER_PROFILE, identity)?;
    if local.family != CheckedFamily::Local || settled.family != CheckedFamily::Final {
        return Err(Malformed);
    }
    if local.root != settled.root {
        return Err(BodyChanged);
    }
    Ok([local, settled])
}

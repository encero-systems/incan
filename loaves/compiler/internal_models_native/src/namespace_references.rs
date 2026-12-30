//! Pinned store frame references offered by Oven to one compiler request.

use crate::checker_field_grammar::full_digest;
use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{
    KEY_TYPE, decode_graph_row, encode_graph_row, integer, items, key_value, number, read_key, text, tuple_items,
};
use crate::record_lengths::record_length;
use crate::record_scope::{MAX_CHECKER_ROW_BYTES, RecordKey};
use crate::store_record_source::encode_record_key;
use internal_models_bindings::{Description, Value, ValueField, single_row_reference_prefix};
use std::collections::HashSet;

const NAMESPACE_REFERENCE_PAGE: &str = "namespace-references.crumb";
const NAMESPACE_HEADER_REFERENCE_PAGE: &str = "namespace-header-references.crumb";
/// Select namespaces retaining the private entry's producer identity. Older namespace layouts are absent under this
/// identity and are produced again without reading their declaration payloads.
pub const NAMESPACE_IDENTITY_PROFILE: &str = "incan.editable-namespace-crumb/14";
/// Record family for the namespace interface used by checking and lowering.
pub const NAMESPACE_INTERFACE_FAMILY: &str = "namespace-checked-interface";
const LEGACY_ROW: &[u8] = b"nsrefs\x00";
const ROW: &[u8] = b"nsref2\x00";
const FRAMES: &[u8; 6] = b"frames";
const INLINE_VALUES: &[u8; 6] = b"inline";

/// An evaluated namespace in an immutable segment under the request's bakery anchor.
#[derive(Clone, PartialEq, Eq)]
pub struct NamespaceReference {
    pub key: RecordKey,
    pub segment: String,
    pub offset: i64,
    pub length: i64,
    pub frame_digest: Vec<u8>,
    pub value_digest: String,
    /// Whether the store digest covers just the value within the full inline extent.
    pub inline_value: bool,
}
crate::incan_debug::incan_debug!(NamespaceReference {
    key,
    segment,
    offset,
    length,
    frame_digest,
    value_digest,
    inline_value
});

/// Name the one frame inventory in the compiler request directory.
pub fn namespace_reference_filename() -> String {
    NAMESPACE_REFERENCE_PAGE.to_owned()
}

/// Name the inventory of namespace header frames in the compiler request directory.
pub fn namespace_header_reference_filename() -> String {
    NAMESPACE_HEADER_REFERENCE_PAGE.to_owned()
}

/// Name the inventory of checked interface records selected with the namespace headers.
pub fn namespace_interface_reference_filename() -> String {
    "namespace-interface-references.crumb".to_owned()
}

/// A request's offered layout companions. An empty page still requests layout publication.
pub fn namespace_layout_reference_filename() -> String {
    "namespace-layout-references.crumb".to_owned()
}

/// Previously published namespaces used only to bind layout candidates for rechecked modules.
pub fn namespace_layout_candidate_filename() -> String {
    "namespace-layout-candidates.crumb".to_owned()
}

/// Directory of checked layout companion rows beside the compiler's other namespace outputs.
pub fn namespace_layout_output_directory() -> String {
    "namespace-layouts".to_owned()
}

/// Name a checked namespace's layout companion. The context versions the witness and its comparison inputs.
pub fn namespace_layout_key(origin: &str, module: &str) -> RecordKey {
    RecordKey {
        family: "namespace-layout".into(),
        identity_profile: NAMESPACE_IDENTITY_PROFILE.into(),
        origin: origin.to_owned(),
        identity: module.to_owned(),
        facet: "checked".into(),
        context: "layout-witnesses/1".into(),
    }
}

/// Name one namespace header beside its composite namespace, under the same logical source projection.
pub fn namespace_header_key(origin: &str, module: &str) -> RecordKey {
    RecordKey {
        family: "namespace-header".into(),
        identity_profile: NAMESPACE_IDENTITY_PROFILE.into(),
        origin: origin.to_owned(),
        identity: module.to_owned(),
        facet: "checked".into(),
        context: "admission-header".into(),
    }
}

/// Name the checked, positioned interface of an editable namespace.
pub fn namespace_interface_key(origin: &str, module: &str) -> RecordKey {
    RecordKey {
        family: NAMESPACE_INTERFACE_FAMILY.into(),
        identity_profile: NAMESPACE_IDENTITY_PROFILE.into(),
        origin: origin.to_owned(),
        identity: module.to_owned(),
        facet: "checked".into(),
        context: "positioned/1".into(),
    }
}

/// Name one composite editable namespace under its logical source projection.
pub fn namespace_key(origin: &str, module: &str) -> RecordKey {
    RecordKey {
        family: "namespace".into(),
        identity_profile: NAMESPACE_IDENTITY_PROFILE.into(),
        origin: origin.to_owned(),
        identity: module.to_owned(),
        facet: "checked".into(),
        context: "interface-body-ir-plan".into(),
    }
}

/// The released page stores the same frame coordinates. Only the marked page also carries a digest-kind column.
fn description(legacy: bool) -> Description {
    let storage = format!("list<tuple<{KEY_TYPE},string,i64,i64,binary,string>>");
    let mut fields = vec![ModelField::new(FRAMES, "frames", &storage)];
    if legacy {
        model_description(LEGACY_ROW, "incan.compiler.namespace-references/1", &fields)
    } else {
        fields.push(ModelField::new(INLINE_VALUES, "inline_values", "list<boolean>"));
        model_description(ROW, "incan.compiler.namespace-references/2", &fields)
    }
}

/// Admit only a canonical namespace record key and a bounded frame in a content-named segment.
fn validate(reference: &NamespaceReference) -> Result<(), String> {
    let (origin, module) = (&reference.key.origin, &reference.key.identity);
    let key = encode_record_key(&reference.key)?;
    if (reference.key != namespace_key(origin, module)
        && reference.key != namespace_header_key(origin, module)
        && reference.key != namespace_interface_key(origin, module)
        && reference.key != namespace_layout_key(origin, module))
        || !full_digest(&format!("sha256:{}", reference.segment))
        || !full_digest(&format!("sha256:{}", reference.value_digest))
    {
        return Err("invalid namespace frame authority".into());
    }
    let maximum = MAX_CHECKER_ROW_BYTES + record_length(key.len()) + 8;
    if reference.offset < 0
        || reference.length <= maximum - MAX_CHECKER_ROW_BYTES
        || reference.length > maximum
        || reference.frame_digest.len() != 32
    {
        return Err("invalid namespace frame extent or digest".into());
    }
    Ok(())
}

/// Stage one compact Crumb page. Frame payloads remain leased in their bakery segments.
pub fn encode_namespace_references(references: &[NamespaceReference]) -> Result<Vec<u8>, String> {
    let mut rows = Vec::with_capacity(references.len());
    let mut kinds = Vec::with_capacity(references.len());
    for reference in references {
        validate(reference)?;
        rows.push(Value::Tuple(vec![
            key_value(&reference.key),
            Value::Text(reference.segment.clone()),
            integer(reference.offset),
            integer(reference.length),
            Value::Binary(reference.frame_digest.clone()),
            Value::Text(reference.value_digest.clone()),
        ]));
        kinds.push(Value::Boolean(reference.inline_value));
    }
    encode_graph_row(
        ROW,
        &description(false),
        vec![
            required_value(FRAMES, Value::List(rows)),
            required_value(INLINE_VALUES, Value::List(kinds)),
        ],
    )
}

/// Recover unique module addresses before any requested frame can be read.
pub fn decode_namespace_references(encoded: &[u8]) -> Result<Vec<NamespaceReference>, String> {
    let prefix = &encoded[..encoded.len().min(32)];
    let legacy = single_row_reference_prefix(&prefix.to_vec(), &LEGACY_ROW.to_vec());
    let selector = if legacy { LEGACY_ROW } else { ROW };
    let row = decode_graph_row(encoded, selector, &description(legacy), if legacy { 1 } else { 2 })?;
    let frames = items(reference_field(&row, FRAMES)?)?;
    let kinds = if legacy {
        None
    } else {
        let kinds = items(reference_field(&row, INLINE_VALUES)?)?;
        if frames.len() != kinds.len() {
            return Err("namespace reference page has the wrong number of digest kinds".into());
        }
        Some(kinds)
    };

    let mut seen = HashSet::new();
    let mut references = Vec::with_capacity(frames.len());
    for (index, frame) in frames.iter().enumerate() {
        let inline_value = match kinds {
            // Every v1 row selects an inline full-frame digest, including after relocation.
            None => false,
            Some(kinds) => match kinds.get(index) {
                Some(Value::Boolean(inline_value)) => *inline_value,
                _ => return Err("namespace frame has no digest kind".into()),
            },
        };
        let fields = tuple_items(frame, 6)?;
        let reference = decode_reference(fields, inline_value)?;
        validate(&reference)?;
        if !seen.insert(reference.key.identity.clone()) {
            return Err("duplicate selected namespace frame".into());
        }
        references.push(reference);
    }
    Ok(references)
}

/// Select a field by its admitted identity, independent of record declaration order.
fn reference_field<'a>(fields: &'a [ValueField], identity: &[u8]) -> Result<&'a Value, String> {
    fields
        .iter()
        .find(|field| field.identity == identity)
        .map(|field| &field.value)
        .ok_or_else(|| "missing namespace reference field".into())
}

/// Convert the six admitted coordinate fields and their selected digest kind into an inline frame address.
fn decode_reference(fields: &[Value], inline_value: bool) -> Result<NamespaceReference, String> {
    let [key, segment, offset, length, Value::Binary(digest), value_digest] = fields else {
        return Err("namespace frame has no binary digest".into());
    };
    Ok(NamespaceReference {
        key: read_key(key)?,
        segment: text(segment)?,
        offset: number(offset)?,
        length: number(length)?,
        frame_digest: digest.clone(),
        value_digest: text(value_digest)?,
        inline_value,
    })
}

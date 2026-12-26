//! The native frontend's typed checked namespace projection, framed by the public Crumb row codec.

mod extensions;

use crate::callable_schema::{CALLABLE_PRODUCT, callable_descriptions, callable_result_export_description};
use crate::crumb_rows::{field_value, operation_budget, required_value};
use crate::graph_crumb_fields::{graph_read_budget, graph_read_budget_at_depth, items, text};
use crate::namespace_schema::{
    API_METHOD_DESCRIPTION, CALLABLE_RESULT_DEPENDENCY, CHECKED_SCALAR_KEYS, METHOD_READ_DECORATORS,
    NAMESPACE_INTERFACE_DESCRIPTION, NAMESPACE_MODULE_NAME, NAMESPACE_MODULE_PATH, NAMESPACE_SCHEMA,
    NEWTYPE_CONSTRAINT_KEY_DESCRIPTION, REGISTRY_SUBJECTS, SIGNATURE_PARAM, callable_result_api_descriptions,
    checked_namespace_interface_description, checked_scalar_key_description, decorated_method_description,
    namespace_descriptions_for_signature, namespace_field_is_canonical, namespace_root, rich_type_ref_description,
};
use crate::plan_wire_rows::{PreparedWireReader, wire_field, write_wire, write_wire_with_budget};
use crate::record_lengths::record_length;
use internal_models_bindings::{
    AbsentPolicy, Budget, Description, IntegerValue, MapEntry, MappedView, Projection, RowAdmission, RowRead,
    RowRequest, Value, ValueField, binary_message, build_value, codec_allowance, crumb_message, depth_allowance,
    refusal, settle, value_hash, view_len, view_request,
};
use std::sync::{Arc, LazyLock, OnceLock};

/// One identity-addressed field of a namespace record or alternative.
#[derive(Clone, PartialEq)]
pub struct NamespaceField {
    pub identity: u64,
    pub value: NamespaceAtom,
}
crate::incan_debug::incan_debug!(NamespaceField { identity, value });

/// One key and value of a namespace mapping.
#[derive(Clone, PartialEq)]
pub struct NamespaceEntry {
    pub key: NamespaceAtom,
    pub value: NamespaceAtom,
}
crate::incan_debug::incan_debug!(NamespaceEntry { key, value });

/// Logical ABI between the Rust-owned checker declarations and their storage contract.
#[derive(Clone, Debug, PartialEq)]
pub enum NamespaceAtom {
    Text(String),
    Binary(Vec<u8>),
    Flag(bool),
    Signed(i64),
    Unsigned(u64),
    /// A signed logical integer outside the narrow checked declaration domain.
    WideSigned(i128),
    /// An unsigned logical integer outside the narrow checked declaration domain.
    WideUnsigned(u128),
    Real(f64),
    Missing,
    Present(Vec<NamespaceAtom>),
    Items(Vec<NamespaceAtom>),
    TupleItems(Vec<NamespaceAtom>),
    Mapping(Vec<NamespaceEntry>),
    Fields(Vec<NamespaceField>),
    Alternative(u64, Vec<NamespaceField>),
}

const INVALID_CELL: &str = "invalid logical cell in a checked namespace";

// A single Body IR edge can cross a collection, a typed cell and a nominal record.
const EXECUTABLE_DEPTH: i64 = 512;

/// Encode a member identity as its six big-endian selector bytes, refusing a number wider than 48 bits.
fn selector(number: u64) -> Result<Vec<u8>, String> {
    if number > 0xffff_ffff_ffff {
        return Err("namespace member identity exceeds six bytes".into());
    }
    Ok(number.to_be_bytes()[2..].to_vec())
}

/// Decode six big-endian selector bytes into a member identity, refusing any other length.
fn selector_number(value: &[u8]) -> Result<u64, String> {
    if value.len() != 6 {
        return Err("namespace member identity must have six bytes".into());
    }
    Ok(value
        .iter()
        .fold(0_u64, |result, byte| (result << 8) | u64::from(*byte)))
}

/// Convert compiler fields into Crumb value fields, marking the reserved documentation and coordinate selectors
/// noncanonical.
fn fields(values: &[NamespaceField], shape: &mut NamespaceShape) -> Result<Vec<ValueField>, String> {
    values
        .iter()
        .map(|field| {
            let key = selector(field.identity)?;
            let canonical = namespace_field_is_canonical(&key);
            let mut projected = field_value(&key, logical_with_shape(&field.value, shape)?, canonical);
            if field.identity == METHOD_READ_DECORATORS {
                shape.method_reads = true;
                projected.absent = AbsentPolicy::Empty;
            } else if field.identity == CALLABLE_RESULT_DEPENDENCY {
                shape.result_dependencies = true;
                projected.absent = AbsentPolicy::Empty;
            } else if field.identity == REGISTRY_SUBJECTS {
                shape.registries = true;
                projected.absent = AbsentPolicy::Empty;
            }
            Ok(projected)
        })
        .collect()
}

/// Convert compiler cells into the logical values required by the declared Crumb shape.
fn logical(cell: &NamespaceAtom) -> Result<Value, String> {
    logical_with_shape(cell, &mut NamespaceShape::default())
}

/// Declaration extensions selected by actual checked values during their existing traversal.
#[derive(Default)]
struct NamespaceShape {
    rich: bool,
    method_reads: bool,
    result_dependencies: bool,
    registries: bool,
    check_known_scalars: bool,
}

/// Detect declared extensions during projection so ordinary namespaces retain their exact byte format.
fn logical_with_shape(cell: &NamespaceAtom, shape: &mut NamespaceShape) -> Result<Value, String> {
    Ok(match cell {
        NamespaceAtom::Text(s) => Value::Text(s.clone()),
        NamespaceAtom::Binary(data) => Value::Binary(data.clone()),
        NamespaceAtom::Flag(flag) => Value::Boolean(*flag),
        NamespaceAtom::Signed(number) => Value::Integer(IntegerValue::Signed(i128::from(*number))),
        NamespaceAtom::Unsigned(number) => Value::Integer(IntegerValue::Unsigned(u128::from(*number))),
        NamespaceAtom::WideSigned(number) => Value::Integer(IntegerValue::Signed(*number)),
        NamespaceAtom::WideUnsigned(number) => Value::Integer(IntegerValue::Unsigned(*number)),
        NamespaceAtom::Real(number) => Value::Float(64, number.to_bits().to_be_bytes().to_vec()),
        NamespaceAtom::Missing => Value::NoneValue,
        NamespaceAtom::Present(items) => match items.as_slice() {
            [item] => Value::Some(vec![logical_with_shape(item, shape)?]),
            _ => return Err("namespace option needs one value".into()),
        },
        NamespaceAtom::Items(items) => Value::List(
            items
                .iter()
                .map(|item| logical_with_shape(item, shape))
                .collect::<Result<_, _>>()?,
        ),
        NamespaceAtom::TupleItems(items) => Value::Tuple(
            items
                .iter()
                .map(|item| logical_with_shape(item, shape))
                .collect::<Result<_, _>>()?,
        ),
        NamespaceAtom::Mapping(pairs) => Value::Map(
            pairs
                .iter()
                .map(|entry| {
                    Ok(MapEntry {
                        key: logical_with_shape(&entry.key, shape)?,
                        value: logical_with_shape(&entry.value, shape)?,
                    })
                })
                .collect::<Result<_, String>>()?,
        ),
        NamespaceAtom::Fields(items) => Value::Record(fields(items, shape)?),
        NamespaceAtom::Alternative(identity, items) => {
            shape.rich |= *identity == SIGNATURE_PARAM;
            shape.check_known_scalars |= CHECKED_SCALAR_KEYS
                .iter()
                .any(|(key, _)| *key == &identity.to_be_bytes()[2..]);
            Value::Enum(selector(*identity)?, fields(items, shape)?)
        }
    })
}

/// Reconstruct compiler fields from admitted value fields, decoding each six-byte identity.
fn read_fields(values: &[ValueField]) -> Result<Vec<NamespaceField>, String> {
    values
        .iter()
        .map(|field| {
            Ok(NamespaceField {
                identity: selector_number(&field.identity)?,
                value: atom(&field.value)?,
            })
        })
        .collect()
}

/// Read eight big-endian bytes as an `f64`, or `None` for any other length.
fn float_bits(data: &[u8]) -> Option<f64> {
    let bytes: [u8; 8] = data.try_into().ok()?;
    Some(f64::from_bits(u64::from_be_bytes(bytes)))
}

/// Keep the ordinary namespace ABI for narrow values and retain exact bits for full-width constants.
fn signed(number: i128) -> NamespaceAtom {
    i64::try_from(number).map_or(NamespaceAtom::WideSigned(number), NamespaceAtom::Signed)
}

/// Keep the ordinary namespace ABI for narrow values and retain exact bits for full-width constants.
fn unsigned(number: u128) -> NamespaceAtom {
    u64::try_from(number).map_or(NamespaceAtom::WideUnsigned(number), NamespaceAtom::Unsigned)
}

/// Reconstruct the compiler ABI from an admitted logical value, retaining full-width integers.
fn atom(value: &Value) -> Result<NamespaceAtom, String> {
    Ok(match value {
        Value::Text(s) => NamespaceAtom::Text(s.clone()),
        Value::Binary(data) => NamespaceAtom::Binary(data.clone()),
        Value::Boolean(flag) => NamespaceAtom::Flag(*flag),
        Value::Integer(IntegerValue::Signed(number)) => signed(*number),
        Value::Integer(IntegerValue::Unsigned(number)) => unsigned(*number),
        Value::Float(64, data) => NamespaceAtom::Real(float_bits(data).ok_or_else(|| INVALID_CELL.to_owned())?),
        Value::NoneValue => NamespaceAtom::Missing,
        Value::Some(items) if items.len() == 1 => NamespaceAtom::Present(vec![atom(&items[0])?]),
        Value::List(items) => NamespaceAtom::Items(items.iter().map(atom).collect::<Result<_, _>>()?),
        Value::Tuple(items) => NamespaceAtom::TupleItems(items.iter().map(atom).collect::<Result<_, _>>()?),
        Value::Map(entries) => NamespaceAtom::Mapping(
            entries
                .iter()
                .map(|entry| {
                    Ok(NamespaceEntry {
                        key: atom(&entry.key)?,
                        value: atom(&entry.value)?,
                    })
                })
                .collect::<Result<_, String>>()?,
        ),
        Value::Record(items) => NamespaceAtom::Fields(read_fields(items)?),
        Value::Enum(identity, items) => NamespaceAtom::Alternative(selector_number(identity)?, read_fields(items)?),
        _ => return Err(INVALID_CELL.into()),
    })
}

/// Decode the compiler field projection from the validated Crumb node stream.
fn atom_fields(nodes: &mut RowRead, count: i64) -> Result<Vec<NamespaceField>, String> {
    let mut fields = Vec::new();
    for _ in 0..count {
        if nodes.next() != 18 {
            return Err("invalid field in a checked namespace".into());
        }
        let identity = selector_number(&nodes.bytes())?;
        if !matches!(nodes.text().as_str(), "required" | "none" | "empty") {
            return Err("invalid absent policy in a checked namespace".into());
        }
        fields.push(NamespaceField {
            identity,
            value: read_atom(nodes)?,
        });
    }
    Ok(fields)
}

/// Build the compiler carrier directly from one settled Crumb record in preorder.
fn read_atom(nodes: &mut RowRead) -> Result<NamespaceAtom, String> {
    let code = nodes.next();
    let invalid = || INVALID_CELL.to_owned();
    Ok(match code {
        0 => NamespaceAtom::Missing,
        1 => NamespaceAtom::Present(vec![read_atom(nodes)?]),
        2 => NamespaceAtom::Flag(nodes.flag()),
        3 => signed(nodes.signed()),
        4 => unsigned(nodes.unsigned()),
        5 => {
            let data = nodes.bytes();
            if nodes.number() != 64 {
                return Err(invalid());
            }
            NamespaceAtom::Real(float_bits(&data).ok_or_else(invalid)?)
        }
        7 => NamespaceAtom::Text(nodes.text()),
        8 => NamespaceAtom::Binary(nodes.bytes()),
        10 | 11 => {
            let mut values = Vec::new();
            for _ in 0..nodes.count() {
                values.push(read_atom(nodes)?);
            }
            if code == 10 {
                NamespaceAtom::Items(values)
            } else {
                NamespaceAtom::TupleItems(values)
            }
        }
        13 => {
            let mut entries = Vec::new();
            for _ in 0..nodes.count() {
                let key = read_atom(nodes)?;
                entries.push(NamespaceEntry {
                    key,
                    value: read_atom(nodes)?,
                });
            }
            NamespaceAtom::Mapping(entries)
        }
        14 => {
            let count = nodes.count();
            NamespaceAtom::Fields(atom_fields(nodes, count)?)
        }
        15 => {
            let identity = selector_number(&nodes.bytes())?;
            let count = nodes.count();
            NamespaceAtom::Alternative(identity, atom_fields(nodes, count)?)
        }
        _ => return Err(invalid()),
    })
}

/// The immutable encoded compiler descriptions shared by namespace reads in one driver process.
#[derive(Clone)]
pub struct PreparedNamespaceReader {
    pub(crate) reader: PreparedWireReader,
}
crate::incan_debug::incan_debug!(PreparedNamespaceReader { reader });

static NAMESPACE_WIRE: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
    let descriptions = namespace_descriptions_for_signature(false, false, false, false, false, true);
    let mut reader = revision_reader(
        &namespace_root(),
        &descriptions,
        descriptions.len() - 1,
        "checked namespace",
    )?
    .with_revision(API_METHOD_DESCRIPTION, decorated_method_description())?
    .with_revision(
        NAMESPACE_INTERFACE_DESCRIPTION,
        checked_namespace_interface_description(true, true),
    )?
    .with_revision(NEWTYPE_CONSTRAINT_KEY_DESCRIPTION, checked_scalar_key_description())?;
    for (slot, description) in callable_result_api_descriptions() {
        reader = reader.with_revision(slot, description)?;
    }
    Ok(reader)
});
static NAMESPACE_WRITERS: [OnceLock<Result<PreparedWireReader, String>>; 32] = [const { OnceLock::new() }; 32];

/// Prepare each of the finite namespace dictionaries once for all writes of that shape.
fn namespace_writer(shape: &NamespaceShape) -> Result<&'static PreparedWireReader, String> {
    let index = usize::from(shape.rich)
        | (usize::from(shape.method_reads) << 1)
        | (usize::from(shape.result_dependencies) << 2)
        | (usize::from(shape.registries) << 3)
        | (usize::from(shape.check_known_scalars) << 4);
    if index == 0 {
        return NAMESPACE_WIRE.as_ref().map_err(Clone::clone);
    }
    NAMESPACE_WRITERS[index]
        .get_or_init(|| {
            let descriptions = namespace_descriptions_for_signature(
                shape.rich,
                shape.method_reads,
                shape.result_dependencies,
                shape.registries,
                shape.check_known_scalars,
                true,
            );
            PreparedWireReader::create(&namespace_root(), &descriptions, "checked namespace")
        })
        .as_ref()
        .map_err(Clone::clone)
}

impl PreparedNamespaceReader {
    /// Share the namespace's immutable dictionary with other readers and the writer.
    pub fn create() -> Result<Self, String> {
        Ok(Self {
            reader: NAMESPACE_WIRE.as_ref().map_err(Clone::clone)?.clone(),
        })
    }

    /// Decode owned namespace bytes.
    pub fn decode(&self, encoded: &[u8]) -> Result<NamespaceAtom, String> {
        let mut budget = graph_read_budget()?;
        let row = self.reader.admit(encoded, &mut budget, &mut Vec::new())?;
        decode_admitted(&row, &mut budget)
    }

    /// Decode the namespace in place through the same referenced dictionary.
    pub fn decode_view(&self, view: &MappedView) -> Result<NamespaceAtom, String> {
        let mut budget = graph_read_budget()?;
        let row = self.reader.admit_view(view, &mut budget)?;
        decode_admitted(&row, &mut budget)
    }

    /// Read only the advertised identity fields of owned bytes.
    pub fn identity(&self, encoded: &[u8], schema: u32) -> Result<NamespaceIdentity, String> {
        let mut budget = graph_read_budget()?;
        let row = self.reader.admit(encoded, &mut budget, &mut Vec::new())?;
        identity_admitted(&row, schema, &mut budget)
    }

    /// Recover the exact identity from an older namespace envelope already held by a mapped view.
    pub fn identity_view(&self, view: &MappedView, schema: u32) -> Result<NamespaceIdentity, String> {
        let mut budget = graph_read_budget()?;
        let row = self.reader.admit_view(view, &mut budget)?;
        identity_admitted(&row, schema, &mut budget)
    }
}

/// Admit the original type shape or the published extension used by a rich signature.
fn revision_reader(
    root: &[u8],
    descriptions: &[Description],
    type_ref: usize,
    name: &str,
) -> Result<PreparedWireReader, String> {
    PreparedWireReader::create(root, descriptions, name)?.with_revision(type_ref, rich_type_ref_description())
}

/// Project the admitted namespace into the frontend's cells under the remaining allowance.
fn decode_admitted(row: &RowAdmission, budget: &mut Budget) -> Result<NamespaceAtom, String> {
    let (remaining_bytes, remaining_elements) = codec_allowance(budget);
    let decoded = row.read_record(0, remaining_bytes, remaining_elements, depth_allowance(budget));
    settle(&decoded, budget).map_err(|error| binary_message(&error))?;
    restore_admitted_atoms(decoded)
}

/// Materialize a validated row from its preorder cursor.
fn restore_admitted_atoms(mut decoded: RowRead) -> Result<NamespaceAtom, String> {
    let root = read_atom(&mut decoded)?;
    if decoded.next() != -1 {
        return Err("checked namespace row has trailing logical cells".into());
    }
    Ok(root)
}

/// Require the namespace schema version the reader expects.
fn check_schema(version: &Value, schema: u32) -> Result<(), String> {
    match version {
        Value::Integer(IntegerValue::Unsigned(number)) if *number != u128::from(schema) => {
            Err("unsupported checked namespace schema".into())
        }
        Value::Integer(IntegerValue::Unsigned(_)) => Ok(()),
        _ => Err("invalid checked namespace schema".into()),
    }
}

/// Read the module path segments of a namespace identity.
fn module_path(segments: &Value) -> Result<Vec<String>, String> {
    items(segments)?.iter().map(text).collect()
}

/// Read only the advertised identity fields and verify the frontend schema.
fn identity_admitted(row: &RowAdmission, schema: u32, budget: &mut Budget) -> Result<NamespaceIdentity, String> {
    let name = text(&wire_field(row, NAMESPACE_MODULE_NAME, budget)?)?;
    check_schema(&wire_field(row, NAMESPACE_SCHEMA, budget)?, schema)?;
    let path = module_path(&wire_field(row, NAMESPACE_MODULE_PATH, budget)?)?;
    Ok(NamespaceIdentity { name, path })
}

/// Prepare the shared namespace reader.
pub fn prepare_namespace_reader() -> Result<PreparedNamespaceReader, String> {
    PreparedNamespaceReader::create()
}

/// Decode owned namespace bytes through a prepared reader.
pub fn decode_prepared_namespace(reader: &PreparedNamespaceReader, encoded: &[u8]) -> Result<NamespaceAtom, String> {
    reader.decode(encoded)
}

/// Read a namespace identity from owned bytes through a prepared reader.
pub fn identify_prepared_namespace(
    reader: &PreparedNamespaceReader,
    encoded: &[u8],
    schema: u32,
) -> Result<NamespaceIdentity, String> {
    reader.identity(encoded, schema)
}

/// Decode a bounded interface directly from an immutable view.
pub fn decode_prepared_namespace_view(
    reader: &PreparedNamespaceReader,
    view: &MappedView,
) -> Result<NamespaceAtom, String> {
    reader.decode_view(view)
}

/// Read the identity from a mapped interface when the caller has no separate proof.
pub fn identify_prepared_namespace_view(
    reader: &PreparedNamespaceReader,
    view: &MappedView,
    schema: u32,
) -> Result<NamespaceIdentity, String> {
    reader.identity_view(view, schema)
}

/// Encode a checked namespace interface.
pub fn encode_namespace_interface(root: &NamespaceAtom) -> Result<Vec<u8>, String> {
    let mut shape = NamespaceShape::default();
    let mut value = logical_with_shape(root, &mut shape)?;
    extensions::complete(&mut value, &shape)?;
    namespace_writer(&shape)?.write(value, &mut graph_read_budget()?)
}

/// Decode a checked namespace interface without a prepared reader.
pub fn decode_namespace_interface(encoded: &[u8]) -> Result<NamespaceAtom, String> {
    PreparedNamespaceReader::create()?.decode(encoded)
}

/// Encode compiler logical cells using the caller's exact Crumb root and reference closure.
pub fn encode_checked_projection(
    root: &[u8],
    descriptions: &[internal_models_bindings::Description],
    value: &NamespaceAtom,
) -> Result<Vec<u8>, String> {
    write_wire_with_budget(
        root,
        descriptions,
        logical(value)?,
        &mut graph_read_budget_at_depth(EXECUTABLE_DEPTH)?,
    )
}

/// Write a checked executable using the same prepared root and dictionary as its reader.
pub fn encode_prepared_checked_projection(
    reader: &PreparedWireReader,
    value: &NamespaceAtom,
) -> Result<Vec<u8>, String> {
    reader.write(logical(value)?, &mut graph_read_budget_at_depth(EXECUTABLE_DEPTH)?)
}

/// Write a Loaf publication whose fixed dictionary includes all checked callable and API method fields.
pub(crate) fn encode_complete_checked_projection(
    reader: &PreparedWireReader,
    value: &NamespaceAtom,
) -> Result<Vec<u8>, String> {
    let mut shape = NamespaceShape {
        method_reads: true,
        result_dependencies: true,
        ..NamespaceShape::default()
    };
    let mut value = logical_with_shape(value, &mut shape)?;
    extensions::complete(&mut value, &shape)?;
    reader.write(value, &mut graph_read_budget_at_depth(EXECUTABLE_DEPTH)?)
}

/// Admit the exact authored root and reference closure before restoring the compiler's logical cells.
pub fn decode_checked_projection(
    root: &[u8],
    descriptions: &[internal_models_bindings::Description],
    encoded: &[u8],
) -> Result<NamespaceAtom, String> {
    let reader = PreparedWireReader::create(root, descriptions, "checked executable")?;
    decode_prepared_checked_projection(&reader, encoded)
}

/// Authenticate owned executable bytes using a dictionary already prepared by the compiler process.
pub fn decode_prepared_checked_projection(
    reader: &PreparedWireReader,
    encoded: &[u8],
) -> Result<NamespaceAtom, String> {
    let mut budget = graph_read_budget_at_depth(EXECUTABLE_DEPTH)?;
    let row = reader.admit(encoded, &mut budget, &mut Vec::new())?;
    decode_admitted_executable(&row)
}

/// Reuse the admitted tree under the work already charged for this envelope.
fn decode_admitted_executable(row: &RowAdmission) -> Result<NamespaceAtom, String> {
    let decoded = row.read_record(0, row.bytes_charged, row.elements_charged, EXECUTABLE_DEPTH);
    if !decoded.succeeded() {
        return Err(binary_message(&refusal(
            decoded.category,
            decoded.offset,
            decoded.field,
            decoded.variant,
            decoded.cause,
        )));
    }
    restore_admitted_atoms(decoded)
}

/// Authenticate a mapped compiler root and materialize only the requested named fields.
pub fn checked_projection_fields(
    reader: &PreparedWireReader,
    view: &MappedView,
    identities: &[Vec<u8>],
) -> Result<Vec<NamespaceAtom>, String> {
    let mut budget = graph_read_budget_at_depth(EXECUTABLE_DEPTH)?;
    let row = reader.admit_view(view, &mut budget)?;
    identities
        .iter()
        .map(|identity| atom(&wire_field(&row, identity, &mut budget)?))
        .collect()
}

/// Open a fully needed executable value in its authenticated mapped backing.
pub fn decode_checked_projection_view(reader: &PreparedWireReader, view: &MappedView) -> Result<NamespaceAtom, String> {
    let mut budget = graph_read_budget_at_depth(EXECUTABLE_DEPTH)?;
    let row = reader.admit_view(view, &mut budget)?;
    decode_admitted_executable(&row)
}

/// Index a list beside an already indexed one, under the same decode allowances.
///
/// `indexed_sibling!(rows, name, bytes, elements, depth)` evaluates to `Result<IndexedCheckedItems, String>` whose
/// items and item fields are read from `rows`' backing.
macro_rules! indexed_sibling {
    ($rows:expr, $name:expr, $bytes:expr, $elements:expr, $depth:expr) => {
        $rows
            .index_sibling($name, $bytes, $elements, $depth)
            .map_err(indexed_row_error)
            .map(|index| {
                let index = Arc::new(index);
                let fields = Arc::clone(&index);
                IndexedCheckedItems {
                    count: index.len(),
                    item: Box::new(move |position| {
                        restore_indexed_cell(index.read_item(position, $bytes, $elements, $depth))
                    }),
                    item_field: Box::new(move |position, field| {
                        restore_indexed_cell(fields.read_item_field(position, field, $bytes, $elements, $depth))
                    }),
                }
            })
    };
}

/// One bounded list and its enclosing fields in an authenticated checked projection.
pub struct IndexedCheckedList {
    count: usize,
    field: Box<dyn Fn(bool, &[u8]) -> Result<NamespaceAtom, String> + Send + Sync>,
    item: Box<dyn Fn(usize) -> Result<NamespaceAtom, String> + Send + Sync>,
    item_field: Box<dyn Fn(usize, &[u8]) -> Result<NamespaceAtom, String> + Send + Sync>,
    sibling: Box<dyn Fn(&[u8]) -> Result<IndexedCheckedItems, String> + Send + Sync>,
}

impl IndexedCheckedList {
    /// Validate the referenced descriptions and record ranges without decoding any list elements.
    pub fn open(reader: &PreparedWireReader, view: &MappedView, record: &[u8], list: &[u8]) -> Result<Self, String> {
        if view_len(view) > super::plan_wire_rows::MAX_WIRE_BYTES {
            return Err(format!("{} exceeds its byte limit", reader.name));
        }
        let budget = graph_read_budget_at_depth(EXECUTABLE_DEPTH)?;
        Self::admit(reader, view_request(view, false, true), record, list, budget)
    }

    /// Admit a byte slice when the producer has not yet put it in a mapped extent.
    pub fn open_bytes(reader: &PreparedWireReader, bytes: &[u8], record: &[u8], list: &[u8]) -> Result<Self, String> {
        if record_length(bytes.len()) > super::plan_wire_rows::MAX_WIRE_BYTES {
            return Err(format!("{} exceeds its byte limit", reader.name));
        }
        let budget = graph_read_budget_at_depth(EXECUTABLE_DEPTH)?;
        Self::admit(
            reader,
            RowRequest::new(bytes.to_vec(), false, true),
            record,
            list,
            budget,
        )
    }

    /// Prepare a root and indexed field once, regardless of how its bytes were supplied.
    fn admit(
        reader: &PreparedWireReader,
        mut request: RowRequest,
        record: &[u8],
        list: &[u8],
        budget: Budget,
    ) -> Result<Self, String> {
        reader.supply_dictionary(&mut request);
        let (bytes, elements) = codec_allowance(&budget);
        let depth = depth_allowance(&budget);
        request.allow(bytes, elements, depth);
        let rows = Arc::new(
            request
                .index_record_list(&reader.root, record, list)
                .map_err(indexed_row_error)?,
        );
        let fields = Arc::clone(&rows);
        let items = Arc::clone(&rows);
        let item_fields = Arc::clone(&rows);
        Ok(Self {
            count: rows.len(),
            field: Box::new(move |nested, name| {
                restore_indexed_cell(fields.read_field(nested, name, bytes, elements, depth))
            }),
            item: Box::new(move |position| restore_indexed_cell(items.read_item(position, bytes, elements, depth))),
            item_field: Box::new(move |position, field| {
                restore_indexed_cell(item_fields.read_item_field(position, field, bytes, elements, depth))
            }),
            sibling: Box::new(move |name| indexed_sibling!(rows, name, bytes, elements, depth)),
        })
    }

    /// Number of independently selectable list elements.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Whether the admitted list has any addressed items.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Read one field of the root or the list's enclosing record.
    pub fn field(&self, nested: bool, identity: &[u8]) -> Result<NamespaceAtom, String> {
        (self.field)(nested, identity)
    }

    /// Restore one list element through its indexed range.
    pub fn item(&self, position: usize) -> Result<NamespaceAtom, String> {
        (self.item)(position)
    }

    /// Restore one field of the selected record element without decoding its other fields.
    pub fn item_field(&self, position: usize, field: &[u8]) -> Result<NamespaceAtom, String> {
        (self.item_field)(position, field)
    }

    /// Open an independently indexed list from the record that owns this list.
    pub fn sibling(&self, field: &[u8]) -> Result<IndexedCheckedItems, String> {
        (self.sibling)(field)
    }
}

/// Item ranges for a sibling list in the same authenticated checked projection.
pub struct IndexedCheckedItems {
    count: usize,
    item: Box<dyn Fn(usize) -> Result<NamespaceAtom, String> + Send + Sync>,
    item_field: Box<dyn Fn(usize, &[u8]) -> Result<NamespaceAtom, String> + Send + Sync>,
}

impl IndexedCheckedItems {
    /// Number of independently selectable items in the sibling list.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Whether this directory has any addressed items.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Restore the selected sibling item under the existing checked projection's limits.
    pub fn item(&self, position: usize) -> Result<NamespaceAtom, String> {
        (self.item)(position)
    }

    /// Restore one field of the selected record item without decoding its other fields.
    pub fn item_field(&self, position: usize, field: &[u8]) -> Result<NamespaceAtom, String> {
        (self.item_field)(position, field)
    }
}

/// One authenticated executable namespace whose body list is indexed inside the original Crumb bytes.
pub struct ExecutableBodyRows {
    /// Number of original executable frames in this namespace.
    pub body_count: usize,
    read_body: Box<dyn Fn(usize) -> Result<NamespaceAtom, String> + Send + Sync>,
    open_sibling: Box<dyn Fn(&[u8]) -> Result<IndexedCheckedItems, String> + Send + Sync>,
    statics: OnceLock<Result<IndexedCheckedItems, String>>,
    decorators: OnceLock<Result<IndexedCheckedItems, String>>,
    applications: OnceLock<Result<IndexedCheckedItems, String>>,
}

/// The metadata admitted beside the indexed bodies, in the same immutable namespace frame.
pub struct ExecutableBodyDirectory {
    /// Source name at the namespace root.
    pub source: NamespaceAtom,
    /// Module identity next to the executable list.
    pub module: NamespaceAtom,
    /// Digest for each first-use scope slot.
    pub scopes: NamespaceAtom,
    /// Scope slot for each body and layout in declaration order.
    pub slots: NamespaceAtom,
}

impl ExecutableBodyRows {
    /// Restore the selected body cell under a new bounded decode allowance.
    pub fn body(&self, position: usize) -> Result<NamespaceAtom, String> {
        (self.read_body)(position)
    }

    /// Select only the initializer field of the named static declaration, preserving its typed alternative.
    pub fn static_initializer(&self, position: usize) -> Result<NamespaceAtom, String> {
        self.sibling(&self.statics, b"\x96\x95\xe4\x9e\x53\xd4")?
            .item_field(position, b"\xac\x1b\x5c\x09\x61\xa7")
    }

    /// Index the published decorated bindings once; the caller reads their fields one at a time.
    pub fn decorators(&self) -> Result<&IndexedCheckedItems, String> {
        self.sibling(&self.decorators, b"\x68\xa7\x53\xa7\x1d\x25")
    }

    /// Index the distinct decorator applications the decorated bindings point at; the caller reads one at a time.
    pub fn decorator_applications(&self) -> Result<&IndexedCheckedItems, String> {
        self.sibling(&self.applications, b"\xec\x8c\xb9\x0e\x59\x96")
    }

    /// Index one sibling list of the body list at its first demand.
    fn sibling<'a>(
        &self,
        cached: &'a OnceLock<Result<IndexedCheckedItems, String>>,
        list: &[u8],
    ) -> Result<&'a IndexedCheckedItems, String> {
        cached
            .get_or_init(|| (self.open_sibling)(list))
            .as_ref()
            .map_err(Clone::clone)
    }
}

/// Open the exact graph executable namespace schema over an independently authenticated backing.
pub fn index_executable_body_rows(
    reader: &PreparedWireReader,
    view: &MappedView,
) -> Result<(ExecutableBodyRows, ExecutableBodyDirectory), String> {
    if view_len(view) > super::plan_wire_rows::MAX_WIRE_BYTES {
        return Err(format!("{} exceeds its byte limit", reader.name));
    }
    let budget = graph_read_budget_at_depth(EXECUTABLE_DEPTH)?;
    let mut request = view_request(view, false, true);
    reader.supply_dictionary(&mut request);
    let (bytes, elements) = codec_allowance(&budget);
    let depth = depth_allowance(&budget);
    request.allow(bytes, elements, depth);
    let rows = request
        .index_record_list(&reader.root, b"bodyir", b"\x29\xa7\x11\x63\xaa\x38")
        .map_err(indexed_row_error)?;
    let field = |nested, name: &[u8]| restore_indexed_cell(rows.read_field(nested, name, bytes, elements, depth));
    let directory = ExecutableBodyDirectory {
        source: field(false, b"source")?,
        module: field(true, b"\xbf\x1d\xfa\xc8\xe8\xf0")?,
        scopes: field(false, b"scopes")?,
        slots: field(false, b"slots_")?,
    };
    let rows = Arc::new(rows);
    let siblings = Arc::clone(&rows);
    let bodies = ExecutableBodyRows {
        body_count: rows.len(),
        read_body: Box::new(move |position| restore_indexed_cell(rows.read_item(position, bytes, elements, depth))),
        open_sibling: Box::new(move |list| indexed_sibling!(siblings, list, bytes, elements, depth)),
        statics: OnceLock::new(),
        decorators: OnceLock::new(),
        applications: OnceLock::new(),
    };
    Ok((bodies, directory))
}

/// Interpret an indexed cell using the same logical cursor as a complete checked namespace.
fn restore_indexed_cell(read: RowRead) -> Result<NamespaceAtom, String> {
    if !read.succeeded() {
        return Err(indexed_row_error(read));
    }
    restore_admitted_atoms(read)
}

/// Render a structured codec refusal at the module consumer's usual diagnostic boundary.
fn indexed_row_error(read: RowRead) -> String {
    binary_message(&refusal(
        read.category,
        read.offset,
        read.field,
        read.variant,
        read.cause,
    ))
}

/// The module name and path a checked namespace advertises.
#[derive(Clone, PartialEq, Eq)]
pub struct NamespaceIdentity {
    pub name: String,
    pub path: Vec<String>,
}
crate::incan_debug::incan_debug!(NamespaceIdentity { name, path });

/// Read the checked namespace identity without constructing declarations for an unused lookup table.
pub fn namespace_identity(encoded: &[u8], schema: u32) -> Result<NamespaceIdentity, String> {
    PreparedNamespaceReader::create()?.identity(encoded, schema)
}

/// The full installable namespace and its RFC 124 canonical logical-value digest.
#[derive(Clone, PartialEq, Eq)]
pub struct NamespacePublication {
    pub interface: Vec<u8>,
    pub semantic_interface: Vec<u8>,
}
crate::incan_debug::incan_debug!(NamespacePublication {
    interface,
    semantic_interface
});

/// Hash the same checked rows the compiler emits; canonical field selection preserves expansion identity.
pub fn publish_namespace_interface(root: &NamespaceAtom) -> Result<NamespacePublication, String> {
    let mut shape = NamespaceShape::default();
    let mut value = logical_with_shape(root, &mut shape)?;
    extensions::complete(&mut value, &shape)?;
    let interface = namespace_writer(&shape)?.write(value.clone(), &mut graph_read_budget()?)?;
    let mut budget = operation_budget(0)?;
    let semantic = value_hash(value, &Projection::Canonical, &mut budget, false).map_err(|e| crumb_message(&e))?;
    Ok(NamespacePublication {
        interface,
        semantic_interface: semantic.digest,
    })
}

/// Keep the full checked product and its integrity witness in the same schema-bound Crumb row.
pub fn encode_callable_inventory(root: &NamespaceAtom) -> Result<Vec<u8>, String> {
    let mut shape = NamespaceShape::default();
    let mut value = logical_with_shape(root, &mut shape)?;
    extensions::complete(&mut value, &shape)?;
    let mut budget = operation_budget(0)?;
    let checksum = value_hash(value.clone(), &Projection::Object, &mut budget, false).map_err(|e| crumb_message(&e))?;
    let envelope = Value::Record(vec![
        required_value(b"digest", Value::Binary(checksum.digest)),
        required_value(b"produc", value),
    ]);
    let (descriptions, _) = callable_descriptions(shape.rich, shape.result_dependencies);
    write_wire(CALLABLE_PRODUCT, &descriptions, envelope)
}

/// Authenticate all fields, including the current source positions, before rebuilding any callable.
pub fn decode_callable_inventory(encoded: &[u8]) -> Result<NamespaceAtom, String> {
    let (descriptions, type_ref) = callable_descriptions(false, false);
    let reader = revision_reader(CALLABLE_PRODUCT, &descriptions, type_ref, "callable publication")?
        .with_revision(descriptions.len() - 2, callable_result_export_description())?;
    let mut budget = graph_read_budget()?;
    let row = reader.admit(encoded, &mut budget, &mut Vec::new())?;
    let (bytes, elements) = codec_allowance(&budget);
    let decoded = row.read_record(0, bytes, elements, depth_allowance(&budget));
    settle(&decoded, &mut budget).map_err(|error| binary_message(&error))?;
    let envelope = build_value(decoded).map_err(|error| binary_message(&error))?;
    let Value::Record(fields) = envelope else {
        return Err("invalid callable publication".into());
    };
    if fields.len() != 2 || fields[0].identity != b"digest" || fields[1].identity != b"produc" {
        return Err("invalid callable publication fields".into());
    }
    let mut budget = operation_budget(0)?;
    let checksum =
        value_hash(fields[1].value.clone(), &Projection::Object, &mut budget, false).map_err(|e| crumb_message(&e))?;
    match &fields[0].value {
        Value::Binary(stored) if *stored != checksum.digest => {
            return Err("callable publication checksum differs".into());
        }
        Value::Binary(_) => {}
        _ => return Err("missing callable publication checksum".into()),
    }
    atom(&fields[1].value)
}

#[cfg(test)]
mod executable_depth_tests {
    use super::{
        EXECUTABLE_DEPTH, NAMESPACE_WIRE, NamespaceAtom, NamespaceField, PreparedNamespaceReader, PreparedWireReader,
        checked_projection_fields, codec_allowance, crumb_message, decode_admitted, decode_admitted_executable,
        decode_checked_projection, decode_checked_projection_view, encode_checked_projection,
        encode_prepared_checked_projection, graph_read_budget_at_depth, logical, selector_number, write_wire,
    };
    use crate::crumb_rows::{ModelField, model_description};
    use internal_models_bindings::{complete_view, create_budget, mapped_bytes};

    const ROOT: &[u8] = b"nestd_\0";
    const CHILDREN: &[u8] = b"child_";
    const LABEL: &[u8] = b"label_";

    /// Independent namespace readers reuse the writer's encoded dictionary allocation.
    #[test]
    fn checked_namespace_readers_share_the_writers_dictionary() -> Result<(), String> {
        let first = PreparedNamespaceReader::create()?;
        let second = PreparedNamespaceReader::create()?;
        let writer = NAMESPACE_WIRE.as_ref().map_err(Clone::clone)?;
        assert!(first.reader.shares_dictionary_with(writer));
        assert!(second.reader.shares_dictionary_with(writer));
        Ok(())
    }

    /// Build a finite chain in a recursive model, mirroring the named scopes in deeply nested Body IR.
    fn nested_value(depth: usize) -> Result<NamespaceAtom, String> {
        let children = selector_number(CHILDREN)?;
        let label = selector_number(LABEL)?;
        let node = |child| {
            NamespaceAtom::Fields(vec![
                NamespaceField {
                    identity: children,
                    value: NamespaceAtom::Items(child),
                },
                NamespaceField {
                    identity: label,
                    value: NamespaceAtom::Unsigned(7),
                },
            ])
        };
        Ok((0..depth).fold(node(Vec::new()), |child, _| node(vec![child])))
    }

    /// A deeper executable value must round-trip through both admission paths under the same finite budget.
    #[test]
    fn executable_projection_round_trips_nested_records() -> Result<(), String> {
        let descriptions = vec![model_description(
            ROOT,
            "DeepExecutableFixture",
            &[
                ModelField::new(CHILDREN, "children", "list<record@6e657374645f>"),
                ModelField::new(LABEL, "label", "u64"),
            ],
        )];
        let expected = nested_value(60)?;
        let encoded = encode_checked_projection(ROOT, &descriptions, &expected)?;
        assert_eq!(decode_checked_projection(ROOT, &descriptions, &encoded)?, expected);

        let reader = PreparedWireReader::create(ROOT, &descriptions, "deep executable fixture")?;
        assert_eq!(encoded, encode_prepared_checked_projection(&reader, &expected)?);
        let mapped = mapped_bytes(&encoded)?;
        let view = complete_view(&mapped).ok_or("deep executable fixture has no complete mapped view")?;
        assert_eq!(
            checked_projection_fields(&reader, &view, &[LABEL.to_vec()])?,
            [NamespaceAtom::Unsigned(7)]
        );
        assert_eq!(decode_checked_projection_view(&reader, &view)?, expected);

        let admitted = reader.admit_view(&view, &mut graph_read_budget_at_depth(EXECUTABLE_DEPTH)?)?;
        let mut exact = create_budget(admitted.bytes_charged, admitted.elements_charged, EXECUTABLE_DEPTH)
            .map_err(|error| crumb_message(&error))?;
        let paid = reader.admit_view(&view, &mut exact)?;
        assert_eq!(codec_allowance(&exact), (0, 0));
        assert!(decode_admitted(&paid, &mut exact).is_err());
        assert_eq!(decode_admitted_executable(&paid)?, expected);

        assert!(write_wire(ROOT, &descriptions, logical(&expected)?).is_err());
        let refused = encode_checked_projection(ROOT, &descriptions, &nested_value(176)?)
            .err()
            .ok_or("an over-depth executable frame was accepted")?;
        assert!(refused.contains("depth"), "{refused}");
        Ok(())
    }
}

//! The native frontend's typed checked namespace projection, framed by the public Crumb row codec.

mod extensions;

use crate::callable_schema::{CALLABLE_PRODUCT, callable_descriptions, callable_result_export_description};
use crate::crumb_rows::{field_value, required_value};
use crate::graph_crumb_fields::{graph_read_budget, graph_read_budget_at_depth, items, text};
use crate::namespace_schema::{
    API_METHOD_DESCRIPTION, CALLABLE_RESULT_DEPENDENCY, CHECKED_SCALAR_KEYS, METHOD_READ_DECORATORS,
    NAMESPACE_INTERFACE_DESCRIPTION, NAMESPACE_MODULE_NAME, NAMESPACE_MODULE_PATH, NAMESPACE_SCHEMA,
    NEWTYPE_CONSTRAINT_KEY_DESCRIPTION, REGISTRY_SUBJECTS, SIGNATURE_PARAM, callable_result_api_descriptions,
    checked_namespace_interface_description, checked_scalar_key_description, decorated_method_description,
    namespace_descriptions_for_signature, namespace_field_is_canonical, namespace_root, rich_type_ref_description,
};
#[cfg(test)]
use crate::plan_wire_rows::write_wire;
use crate::plan_wire_rows::{PreparedWireReader, wire_field, write_wire_with_budget};
use crate::record_lengths::record_length;
use internal_models_bindings::{
    AbsentPolicy, Budget, CompilerRecordWork, Description, IntegerValue, MapEntry, MappedView, Projection,
    RowAdmission, RowRead, RowRequest, Value, ValueField, binary_message, codec_allowance, crumb_message,
    depth_allowance, encoded_record_budget, record_work_child, record_work_container, record_work_entry,
    record_work_field, record_work_finish, record_work_hash_budget, record_work_leaf, record_work_refusal,
    record_work_wire_budget, refusal, settle, value_hash, view_len, view_request,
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

/// Convert fields with their canonical policies and transfer child metrics into an optional parent record metric.
fn fields(
    values: &[NamespaceField],
    shape: &mut NamespaceShape,
    mut work: Option<&mut CompilerRecordWork>,
) -> Result<Vec<ValueField>, String> {
    values
        .iter()
        .map(|field| {
            let key = selector(field.identity)?;
            let canonical = namespace_field_is_canonical(&key);
            let mut projected = field_value(&key, logical_with_shape(&field.value, shape)?, canonical);
            if let Some(work) = work.as_deref_mut() {
                record_work_field(work, &shape.take_work()?)?;
            }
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
    /// Only namespace and callable aggregate boundaries request metrics during their existing projection.
    track_work: bool,
    /// The latest projected child's scalar metrics; its parent takes them before visiting another child.
    last_work: Option<CompilerRecordWork>,
}

impl NamespaceShape {
    /// Start aggregate metering without changing extension selection or any executable-item caller.
    fn tracked() -> Self {
        Self {
            track_work: true,
            ..Self::default()
        }
    }

    /// Transfer the latest child's metrics to its parent without retaining a parallel metric tree.
    fn take_work(&mut self) -> Result<CompilerRecordWork, String> {
        self.last_work
            .take()
            .ok_or_else(|| "compiler record projection has no completed work metric".to_owned())
    }
}

/// Detect declared extensions and optionally collect scalar metrics during the same value projection.
fn logical_with_shape(cell: &NamespaceAtom, shape: &mut NamespaceShape) -> Result<Value, String> {
    let mut work = if shape.track_work { Some(atom_work(cell)?) } else { None };
    let value = match cell {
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
            [item] => Value::Some(project_items(std::slice::from_ref(item), shape, &mut work)?),
            _ => return Err("namespace option needs one value".into()),
        },
        NamespaceAtom::Items(items) => Value::List(project_items(items, shape, &mut work)?),
        NamespaceAtom::TupleItems(items) => Value::Tuple(project_items(items, shape, &mut work)?),
        NamespaceAtom::Mapping(pairs) => Value::Map(
            pairs
                .iter()
                .map(|entry| {
                    let key = logical_with_shape(&entry.key, shape)?;
                    let key_work = if shape.track_work {
                        Some(shape.take_work()?)
                    } else {
                        None
                    };
                    let value = logical_with_shape(&entry.value, shape)?;
                    if let (Some(work), Some(key_work)) = (work.as_mut(), key_work) {
                        record_work_entry(work, &key_work, &shape.take_work()?)?;
                    }
                    Ok(MapEntry { key, value })
                })
                .collect::<Result<_, String>>()?,
        ),
        NamespaceAtom::Fields(items) => Value::Record(fields(items, shape, work.as_mut())?),
        NamespaceAtom::Alternative(identity, items) => {
            shape.rich |= *identity == SIGNATURE_PARAM;
            shape.check_known_scalars |= CHECKED_SCALAR_KEYS
                .iter()
                .any(|(key, _)| *key == &identity.to_be_bytes()[2..]);
            Value::Enum(selector(*identity)?, fields(items, shape, work.as_mut())?)
        }
    };
    if let Some(work) = work.as_mut() {
        record_work_finish(work)?;
    }
    shape.last_work = work;
    Ok(value)
}

/// Start the Incan policy's scalar or container metric using only this node's already available shape and length.
fn atom_work(cell: &NamespaceAtom) -> Result<CompilerRecordWork, String> {
    match cell {
        NamespaceAtom::Text(value) => record_work_leaf(7, record_length(value.len())),
        NamespaceAtom::Binary(value) => record_work_leaf(8, record_length(value.len())),
        NamespaceAtom::Flag(_) => record_work_leaf(2, 0),
        NamespaceAtom::Signed(_) | NamespaceAtom::WideSigned(_) => record_work_leaf(3, 0),
        NamespaceAtom::Unsigned(_) | NamespaceAtom::WideUnsigned(_) => record_work_leaf(4, 0),
        NamespaceAtom::Real(_) => record_work_leaf(5, 0),
        NamespaceAtom::Missing => record_work_leaf(0, 0),
        NamespaceAtom::Present(_) => record_work_container(1),
        NamespaceAtom::Items(_) => record_work_container(10),
        NamespaceAtom::TupleItems(_) => record_work_container(11),
        NamespaceAtom::Mapping(_) => record_work_container(13),
        NamespaceAtom::Fields(_) => record_work_container(14),
        NamespaceAtom::Alternative(_, _) => record_work_container(15),
    }
}

/// Project sequence children and transfer each completed metric before the next child reuses the scalar slot.
fn project_items(
    items: &[NamespaceAtom],
    shape: &mut NamespaceShape,
    work: &mut Option<CompilerRecordWork>,
) -> Result<Vec<Value>, String> {
    items
        .iter()
        .map(|item| {
            let value = logical_with_shape(item, shape)?;
            if let Some(work) = work.as_mut() {
                record_work_child(work, &shape.take_work()?)?;
            }
            Ok(value)
        })
        .collect()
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

    /// Decode one bounded owned namespace with an allowance derived from this envelope's actual length.
    pub fn decode(&self, encoded: &[u8]) -> Result<NamespaceAtom, String> {
        let record = "checked_namespace.CheckedNamespaceInterface";
        let mut budget = record_input_budget(record, record_length(encoded.len()))?;
        let row = record_phase(record, "admit", &mut budget, |budget| {
            self.reader.admit(encoded, budget, &mut Vec::new())
        })?;
        record_phase(record, "decode", &mut budget, |budget| decode_admitted(&row, budget))
    }

    /// Decode the mapped namespace through the same dictionary and encoded-length work policy as owned bytes.
    pub fn decode_view(&self, view: &MappedView) -> Result<NamespaceAtom, String> {
        let record = "checked_namespace.CheckedNamespaceInterface";
        let mut budget = record_input_budget(record, view_len(view))?;
        let row = record_phase(record, "admit", &mut budget, |budget| {
            self.reader.admit_view(view, budget)
        })?;
        record_phase(record, "decode", &mut budget, |budget| decode_admitted(&row, budget))
    }

    /// Admit owned bytes under their own extent allowance and materialize only the advertised identity fields.
    pub fn identity(&self, encoded: &[u8], schema: u32) -> Result<NamespaceIdentity, String> {
        let record = "checked_namespace.CheckedNamespaceInterface";
        let mut budget = record_input_budget(record, record_length(encoded.len()))?;
        let row = record_phase(record, "admit", &mut budget, |budget| {
            self.reader.admit(encoded, budget, &mut Vec::new())
        })?;
        record_phase(record, "identity", &mut budget, |budget| {
            identity_admitted(&row, schema, budget)
        })
    }

    /// Recover mapped identity fields under the same encoded-length allowance and current revisions as owned bytes.
    pub fn identity_view(&self, view: &MappedView, schema: u32) -> Result<NamespaceIdentity, String> {
        let record = "checked_namespace.CheckedNamespaceInterface";
        let mut budget = record_input_budget(record, view_len(view))?;
        let row = record_phase(record, "admit", &mut budget, |budget| {
            self.reader.admit_view(view, budget)
        })?;
        record_phase(record, "identity", &mut budget, |budget| {
            identity_admitted(&row, schema, budget)
        })
    }
}

/// Derive an independent admission allowance from bounded encoded bytes, naming a refusal before a budget exists.
fn record_input_budget(record: &str, length: i64) -> Result<Budget, String> {
    record_setup(record, "prepare read", encoded_record_budget(length))
}

/// Locate projection or budget-construction errors that occur before any Crumb request spends an allowance.
fn record_setup<T>(record: &str, phase: &str, result: Result<T, String>) -> Result<T, String> {
    result.map_err(|reason| format!("INCAN-I0114: {record}: {phase}: {reason}"))
}

/// Run one existing codec phase and pass its original/remaining counters to the Incan diagnostic policy on refusal.
fn record_phase<T>(
    record: &str,
    phase: &str,
    budget: &mut Budget,
    operation: impl FnOnce(&mut Budget) -> Result<T, String>,
) -> Result<T, String> {
    let (bytes, elements) = codec_allowance(budget);
    operation(budget)
        .map_err(|reason| record_work_refusal(&record.to_owned(), &phase.to_owned(), &reason, budget, bytes, elements))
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

/// Encode a namespace with work measured during its existing projection; extension completion retains its byte form.
pub fn encode_namespace_interface(root: &NamespaceAtom) -> Result<Vec<u8>, String> {
    let record = "checked_namespace.CheckedNamespaceInterface";
    let mut shape = NamespaceShape::tracked();
    let mut value = record_setup(record, "project", logical_with_shape(root, &mut shape))?;
    extensions::complete(&mut value, &shape)?;
    let work = shape.take_work()?;
    let mut budget = record_setup(record, "prepare encode", record_work_wire_budget(&work))?;
    record_phase(record, "encode", &mut budget, |budget| {
        namespace_writer(&shape)?.write(value, budget)
    })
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

/// Write one checked declaration as a bare item of the reader's dictionary, on the allowance of one stored write.
pub fn encode_prepared_checked_item(
    reader: &PreparedWireReader,
    root: &[u8],
    value: &NamespaceAtom,
) -> Result<Vec<u8>, String> {
    reader.write_item(
        root,
        logical(value)?,
        &mut graph_read_budget_at_depth(EXECUTABLE_DEPTH)?,
    )
}

/// Admit one bare item of root `root` under the reader's dictionary and restore its logical cells.
pub fn decode_prepared_checked_item(
    reader: &PreparedWireReader,
    root: &[u8],
    encoded: &[u8],
) -> Result<NamespaceAtom, String> {
    let mut budget = graph_read_budget_at_depth(EXECUTABLE_DEPTH)?;
    let row = reader.admit_item(root, encoded, &mut budget)?;
    decode_admitted_executable(&row)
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

/// Publish the same checked rows and canonical digest with independent measured write/hash allowances.
pub fn publish_namespace_interface(root: &NamespaceAtom) -> Result<NamespacePublication, String> {
    let record = "checked_namespace.CheckedNamespaceInterface";
    let mut shape = NamespaceShape::tracked();
    let mut value = record_setup(record, "project", logical_with_shape(root, &mut shape))?;
    extensions::complete(&mut value, &shape)?;
    let work = shape.take_work()?;
    let mut write_budget = record_setup(record, "prepare encode", record_work_wire_budget(&work))?;
    let interface = record_phase(record, "encode", &mut write_budget, |budget| {
        // The writer and canonical hash consume independent owned logical values, as before.
        namespace_writer(&shape)?.write(value.clone(), budget)
    })?;
    let mut budget = record_setup(record, "prepare canonical hash", record_work_hash_budget(&work))?;
    let semantic = record_phase(record, "canonical hash", &mut budget, |budget| {
        value_hash(value, &Projection::Canonical, budget, false).map_err(|error| crumb_message(&error))
    })?;
    Ok(NamespacePublication {
        interface,
        semantic_interface: semantic.digest,
    })
}

/// Keep the existing product/checksum envelope while measuring each aggregate's work during its normal projection.
pub fn encode_callable_inventory(root: &NamespaceAtom) -> Result<Vec<u8>, String> {
    let record = "callable_products.CallableInventory";
    let mut shape = NamespaceShape::tracked();
    let mut value = record_setup(record, "project", logical_with_shape(root, &mut shape))?;
    extensions::complete(&mut value, &shape)?;
    let work = shape.take_work()?;
    let mut budget = record_setup(record, "prepare object hash", record_work_hash_budget(&work))?;
    let checksum = record_phase(record, "object hash", &mut budget, |budget| {
        value_hash(value.clone(), &Projection::Object, budget, false).map_err(|error| crumb_message(&error))
    })?;
    let mut envelope_work = record_work_container(14)?;
    record_work_field(
        &mut envelope_work,
        &record_work_leaf(8, record_length(checksum.digest.len()))?,
    )?;
    record_work_field(&mut envelope_work, &work)?;
    record_work_finish(&mut envelope_work)?;
    let envelope = Value::Record(vec![
        required_value(b"digest", Value::Binary(checksum.digest)),
        required_value(b"produc", value),
    ]);
    let (descriptions, _) = callable_descriptions(shape.rich, shape.result_dependencies);
    let mut budget = record_setup(record, "prepare encode", record_work_wire_budget(&envelope_work))?;
    record_phase(record, "encode", &mut budget, |budget| {
        write_wire_with_budget(CALLABLE_PRODUCT, &descriptions, envelope, budget)
    })
}

/// Restore the admitted product once, then hash its normal projection without cloning its complete logical tree.
pub fn decode_callable_inventory(encoded: &[u8]) -> Result<NamespaceAtom, String> {
    let record = "callable_products.CallableInventory";
    let (descriptions, type_ref) = callable_descriptions(false, false);
    let reader = revision_reader(CALLABLE_PRODUCT, &descriptions, type_ref, "callable publication")?
        .with_revision(descriptions.len() - 2, callable_result_export_description())?;
    let mut budget = record_input_budget(record, record_length(encoded.len()))?;
    let row = record_phase(record, "admit", &mut budget, |budget| {
        reader.admit(encoded, budget, &mut Vec::new())
    })?;
    let envelope = record_phase(record, "decode", &mut budget, |budget| decode_admitted(&row, budget))?;
    let (stored, product) = callable_product(envelope)?;
    let mut shape = NamespaceShape::tracked();
    let value = record_setup(record, "project checksum", logical_with_shape(&product, &mut shape))?;
    let work = shape.take_work()?;
    let mut budget = record_setup(record, "prepare object hash", record_work_hash_budget(&work))?;
    let checksum = record_phase(record, "object hash", &mut budget, |budget| {
        value_hash(value, &Projection::Object, budget, false).map_err(|error| crumb_message(&error))
    })?;
    if stored != checksum.digest {
        return Err("callable publication checksum differs".into());
    }
    Ok(product)
}

/// Transfer the authenticated envelope's digest and product out of their fields without copying either payload.
fn callable_product(envelope: NamespaceAtom) -> Result<(Vec<u8>, NamespaceAtom), String> {
    let NamespaceAtom::Fields(fields) = envelope else {
        return Err("invalid callable publication".into());
    };
    let [digest, product] =
        <[NamespaceField; 2]>::try_from(fields).map_err(|_| "invalid callable publication fields".to_owned())?;
    if digest.identity != selector_number(b"digest")? || product.identity != selector_number(b"produc")? {
        return Err("invalid callable publication fields".into());
    }
    let NamespaceAtom::Binary(stored) = digest.value else {
        return Err("missing callable publication checksum".into());
    };
    Ok((stored, product.value))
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

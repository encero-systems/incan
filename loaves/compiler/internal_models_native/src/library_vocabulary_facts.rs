//! Typed library vocabulary records and their predecessor publication projection.

mod schema;

use std::collections::BTreeMap;
use std::sync::LazyLock;

use internal_models_bindings::{Description, Metadata, MetadataEntry, Value, crumb_message, description_hash};

use crate::crumb_rows::{ModelField, model_description, operation_budget, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use crate::library_declaration_cells::{read_frame, write_length};
use crate::namespace_rows::{
    NamespaceAtom, NamespaceField, decode_prepared_checked_projection, encode_prepared_checked_projection,
};
use crate::plan_wire_rows::PreparedWireReader;

use schema::{BODY, VOCABULARY};

const SELECTOR: &[u8] = b"libvoc\0";
const CONTENT: &[u8] = b"conten";
const CRUMB_REFERENCE: &[u8] = b"CRMB\x01\x01\x00";

static ARCHIVE_SCHEMA: LazyLock<Result<(Description, Vec<u8>), String>> = LazyLock::new(|| {
    // The archive description version binds the complete inner vocabulary description contract.
    let description = model_description(
        SELECTOR,
        "compiler.library.vocabulary/1",
        &[ModelField::new(CONTENT, "vocabulary", "binary")],
    );
    let hash = description_hash(&description.metadata, &mut operation_budget(0)?, false)
        .map_err(|error| crumb_message(&error))?
        .digest;
    Ok((description, hash))
});

struct Codec {
    reader: PreparedWireReader,
    dictionary: Vec<u8>,
}

static CODEC: LazyLock<Result<Codec, String>> = LazyLock::new(Codec::prepare);

impl Codec {
    /// Prepare the nested description closure only when a consumer writes or selects a vocabulary.
    fn prepare() -> Result<Self, String> {
        let descriptions = schema::descriptions();
        let reader = PreparedWireReader::create(BODY, &descriptions, "compiled Loaf vocabulary")
            .map_err(|error| format!("vocabulary descriptions: {error}"))?;
        let empty = reader
            .empty_envelope(&mut operation_budget(0)?)
            .map_err(|error| format!("vocabulary reference dictionary: {error}"))?;
        let (count, dictionary) = payload(&empty)?.split_last().ok_or("missing vocabulary dictionary")?;
        if *count != 0 {
            return Err("invalid vocabulary description envelope".into());
        }
        Ok(Self {
            reader,
            dictionary: dictionary.to_vec(),
        })
    }

    /// Keep the typed vocabulary fields in the archive once. The fixed reference dictionary belongs to the codec.
    fn encode(&self, value: &NamespaceAtom) -> Result<Vec<u8>, String> {
        let wire = encode_prepared_checked_projection(&self.reader, value)
            .map_err(|error| format!("typed vocabulary fields: {error}"))?;
        let checked = payload(&wire)?
            .strip_prefix(self.dictionary.as_slice())
            .ok_or("vocabulary differs from the admitted dictionary")?;
        let (description, hash) = ARCHIVE_SCHEMA.as_ref().map_err(Clone::clone)?;
        let row = encode_graph_row(
            SELECTOR,
            description,
            vec![required_value(CONTENT, Value::Binary(checked.to_vec()))],
        )
        .map_err(|error| format!("vocabulary archive envelope: {error}"))?;
        let mut bytes = hash.clone();
        bytes.extend(row);
        Ok(bytes)
    }

    /// Restore the fixed descriptions without fetching a second archive range.
    fn decode(&self, bytes: &[u8]) -> Result<NamespaceAtom, String> {
        let (description, _) = ARCHIVE_SCHEMA.as_ref().map_err(Clone::clone)?;
        let mut fields = decode_graph_row(bytes, SELECTOR, description, 1)?;
        let Some(Value::Binary(body)) = fields.pop().map(|field| field.value) else {
            return Err("invalid vocabulary record body".into());
        };
        let mut envelope = CRUMB_REFERENCE.to_vec();
        write_length(&mut envelope, self.dictionary.len() + body.len());
        envelope.extend_from_slice(&self.dictionary);
        envelope.extend(body);
        decode_prepared_checked_projection(&self.reader, &envelope)
    }
}

/// Admit the bounded reference payload before supplying the checked vocabulary's shared dictionary.
fn payload(bytes: &[u8]) -> Result<&[u8], String> {
    let mut envelope = bytes
        .strip_prefix(CRUMB_REFERENCE)
        .ok_or("invalid vocabulary reference envelope")?;
    let payload = read_frame(&mut envelope)?;
    if !envelope.is_empty() {
        return Err("trailing bytes in vocabulary reference envelope".into());
    }
    Ok(payload)
}

/// Return the exact typed vocabulary scheme authorized by the archive directory.
pub fn vocabulary_schema() -> Result<(&'static [u8], &'static [u8]), String> {
    let (_, hash) = ARCHIVE_SCHEMA.as_ref().map_err(Clone::clone)?;
    Ok((hash.as_slice(), SELECTOR))
}

/// Store the checked grammar and exclusive producer authority using the vocabulary model's field identities.
pub fn encode(value: Metadata) -> Result<Vec<u8>, String> {
    let Metadata::Map(mut fields) = value else {
        return Err("expected a compiled vocabulary export".into());
    };
    let native = remove(&mut fields, "unit_identity");
    let checked = remove(&mut fields, "checked_source");
    let provenance = match (native, checked) {
        (Some(native), None) => Metadata::Map(vec![entry("Native", native)]),
        (None, Some(Metadata::Map(mut checked))) => {
            let Some(digest) = remove(&mut checked, "export_digest") else {
                return Err("missing checked vocabulary digest".into());
            };
            if !checked.is_empty() {
                return Err("unknown checked vocabulary provenance field".into());
            }
            Metadata::Map(vec![entry("CheckedSource", digest)])
        }
        _ => return Err("compiled vocabulary needs exactly one producer authority".into()),
    };
    fields.push(entry("provenance", provenance));
    CODEC
        .as_ref()
        .map_err(Clone::clone)?
        .encode(&VOCABULARY.lower(Metadata::Map(fields))?)
}

/// Project a selected typed grammar into the original fields used by manifest admission and semantic digests.
pub(crate) fn decode(bytes: &[u8]) -> Result<Option<Metadata>, String> {
    let (_, hash) = ARCHIVE_SCHEMA.as_ref().map_err(Clone::clone)?;
    let Some(row) = bytes.strip_prefix(hash.as_slice()) else {
        return Ok(None);
    };
    let codec = CODEC.as_ref().map_err(Clone::clone)?;
    let Metadata::Map(mut fields) = VOCABULARY.restore(codec.decode(row)?)? else {
        return Err("invalid compiled vocabulary record".into());
    };
    let Some(Metadata::Map(provenance)) = remove(&mut fields, "provenance") else {
        return Err("missing compiled vocabulary provenance".into());
    };
    let Ok([authority]) = <[MetadataEntry; 1]>::try_from(provenance) else {
        return Err("invalid compiled vocabulary provenance alternative".into());
    };
    match authority.key.as_str() {
        "Native" => fields.push(entry("unit_identity", authority.value)),
        "CheckedSource" => fields.push(entry(
            "checked_source",
            Metadata::Map(vec![entry("export_digest", authority.value)]),
        )),
        _ => return Err("unknown compiled vocabulary provenance alternative".into()),
    }
    Ok(Some(Metadata::Map(fields)))
}

/// Move one temporary compatibility field into its typed projection.
fn remove(fields: &mut Vec<MetadataEntry>, name: &str) -> Option<Metadata> {
    fields
        .iter()
        .position(|field| field.key == name)
        .map(|index| fields.remove(index).value)
}

/// Build one field of a transient predecessor projection.
fn entry(key: &str, value: Metadata) -> MetadataEntry {
    MetadataEntry {
        key: key.to_owned(),
        value,
    }
}

/// The declared field domain used to project a library value through its typed model.
#[derive(Clone, Copy)]
enum Cell {
    Text,
    Flag,
    Unsigned(&'static str),
    Digest,
    List(&'static Cell),
    Option(&'static Cell),
    Tuple(&'static [Cell]),
    Named(&'static Model),
}

type Fields = &'static [(&'static str, Cell)];

/// A nested record or closed sum has its own nominal identity even when it is reached recursively.
struct Model {
    key: &'static [u8],
    path: &'static str,
    shape: ModelShape,
}

#[derive(Clone, Copy)]
enum ModelShape {
    Record(Fields),
    Enum(&'static [Variant]),
}

struct Variant {
    name: &'static str,
    payload: VariantPayload,
}

enum VariantPayload {
    Unit,
    Single(Cell),
    Named(Fields),
    Tuple(&'static [Cell]),
}

impl Cell {
    /// Supply the concrete Crumb field selector without expanding recursive nominal references.
    fn selector(self) -> String {
        match self {
            Self::Text => "string".into(),
            Self::Flag => "boolean".into(),
            Self::Unsigned(storage) => storage.into(),
            Self::Digest => "binary".into(),
            Self::List(item) => format!("list<{}>", item.selector()),
            Self::Option(item) => format!("option<{}>", item.selector()),
            Self::Tuple(items) => format!(
                "tuple<{}>",
                items.iter().map(|item| item.selector()).collect::<Vec<_>>().join(",")
            ),
            Self::Named(model) => {
                let kind = match model.shape {
                    ModelShape::Record(_) => "record",
                    ModelShape::Enum(_) => "enum",
                };
                format!("{kind}@{}", crate::hex_text::hexlify(&model.key[..6]))
            }
        }
    }

    /// Convert one already identified fact to the value selected by its exact field description.
    fn lower(self, source: Metadata) -> Result<NamespaceAtom, String> {
        match (self, source) {
            (Self::Text, Metadata::Text(text)) => Ok(NamespaceAtom::Text(text)),
            (Self::Flag, Metadata::Boolean(flag)) => Ok(NamespaceAtom::Flag(flag)),
            (Self::Unsigned(_), Metadata::Integer(number)) => u64::try_from(number)
                .map(NamespaceAtom::Unsigned)
                .map_err(|error| error.to_string()),
            (Self::Digest, Metadata::Text(digest)) => {
                let bytes = crate::hex_text::unhexlify(&digest)?;
                if bytes.len() != 32 || crate::hex_text::hexlify(&bytes) != digest {
                    return Err("invalid compiled vocabulary SHA-256 digest".into());
                }
                Ok(NamespaceAtom::Binary(bytes))
            }
            (Self::List(item), Metadata::List(items)) => items
                .into_iter()
                .map(|value| item.lower(value))
                .collect::<Result<Vec<_>, _>>()
                .map(NamespaceAtom::Items),
            (Self::Option(_), Metadata::Null) => Ok(NamespaceAtom::Missing),
            (Self::Option(item), value) => Ok(NamespaceAtom::Present(vec![item.lower(value)?])),
            (Self::Tuple(items), Metadata::List(values)) if items.len() == values.len() => items
                .iter()
                .zip(values)
                .map(|(item, value)| item.lower(value))
                .collect::<Result<Vec<_>, _>>()
                .map(NamespaceAtom::TupleItems),
            (Self::Named(model), value) => model.lower(value),
            _ => Err("value disagrees with its compiled vocabulary field type".into()),
        }
    }

    /// Restore one checked typed cell to its predecessor's transient publication value.
    fn restore(self, source: NamespaceAtom) -> Result<Metadata, String> {
        match (self, source) {
            (Self::Text, NamespaceAtom::Text(text)) => Ok(Metadata::Text(text)),
            (Self::Flag, NamespaceAtom::Flag(flag)) => Ok(Metadata::Boolean(flag)),
            (Self::Unsigned(_), NamespaceAtom::Unsigned(number)) => Ok(Metadata::Integer(i128::from(number))),
            (Self::Digest, NamespaceAtom::Binary(bytes)) if bytes.len() == 32 => {
                Ok(Metadata::Text(crate::hex_text::hexlify(&bytes)))
            }
            (Self::List(item), NamespaceAtom::Items(items)) => items
                .into_iter()
                .map(|value| item.restore(value))
                .collect::<Result<Vec<_>, _>>()
                .map(Metadata::List),
            (Self::Option(_), NamespaceAtom::Missing) => Ok(Metadata::Null),
            (Self::Option(item), NamespaceAtom::Present(values)) => {
                let Ok([value]) = <[NamespaceAtom; 1]>::try_from(values) else {
                    return Err("invalid compiled vocabulary option field".into());
                };
                item.restore(value)
            }
            (Self::Tuple(items), NamespaceAtom::TupleItems(values)) if items.len() == values.len() => items
                .iter()
                .zip(values)
                .map(|(item, value)| item.restore(value))
                .collect::<Result<Vec<_>, _>>()
                .map(Metadata::List),
            (Self::Named(model), value) => model.restore(value),
            _ => Err("invalid typed compiled vocabulary cell".into()),
        }
    }
}

impl Model {
    /// Persist the exact record fields or the selected alternative of a registered vocabulary model.
    fn lower(&self, value: Metadata) -> Result<NamespaceAtom, String> {
        match self.shape {
            ModelShape::Record(fields) => lower_fields(fields, value).map(NamespaceAtom::Fields),
            ModelShape::Enum(variants) => {
                let (name, value) = match value {
                    Metadata::Text(name) => (name, None),
                    Metadata::Map(fields) => {
                        let Ok([field]) = <[MetadataEntry; 1]>::try_from(fields) else {
                            return Err(format!("invalid {} vocabulary enum shape", self.path));
                        };
                        (field.key, Some(field.value))
                    }
                    _ => return Err(format!("invalid {} vocabulary alternative", self.path)),
                };
                let (slot, variant) = variants
                    .iter()
                    .enumerate()
                    .find(|(_, variant)| variant.name == name)
                    .ok_or_else(|| format!("unknown {} vocabulary alternative {name}", self.path))?;
                let fields = variant.payload.lower(value)?;
                Ok(NamespaceAtom::Alternative(identity(slot), fields))
            }
        }
    }

    /// Restore a nominal record without accepting fields from an inactive variant.
    fn restore(&self, value: NamespaceAtom) -> Result<Metadata, String> {
        match (self.shape, value) {
            (ModelShape::Record(shape), NamespaceAtom::Fields(fields)) => restore_fields(shape, fields),
            (ModelShape::Enum(variants), NamespaceAtom::Alternative(identity, fields)) => {
                let variant = variants
                    .iter()
                    .enumerate()
                    .find(|(slot, _)| self::identity(*slot) == identity)
                    .map(|(_, variant)| variant)
                    .ok_or_else(|| format!("unknown {} vocabulary variant identity", self.path))?;
                let restored = variant.payload.restore(fields)?;
                if let Some(value) = restored {
                    Ok(Metadata::Map(vec![entry(variant.name, value)]))
                } else {
                    Ok(Metadata::Text(variant.name.into()))
                }
            }
            _ => Err(format!("invalid {} vocabulary record", self.path)),
        }
    }
}

impl VariantPayload {
    /// Map only the fields of the explicitly selected variant into its Crumb payload.
    fn lower(&self, value: Option<Metadata>) -> Result<Vec<NamespaceField>, String> {
        match (self, value) {
            (Self::Unit, None) => Ok(Vec::new()),
            (Self::Single(cell), Some(value)) => Ok(vec![NamespaceField {
                identity: identity(0),
                value: cell.lower(value)?,
            }]),
            (Self::Named(fields), Some(value)) => lower_fields(fields, value),
            (Self::Tuple(cells), Some(Metadata::List(values))) if cells.len() == values.len() => cells
                .iter()
                .zip(values)
                .enumerate()
                .map(|(slot, (cell, value))| {
                    Ok(NamespaceField {
                        identity: identity(slot),
                        value: cell.lower(value)?,
                    })
                })
                .collect(),
            _ => Err("invalid vocabulary alternative payload".into()),
        }
    }

    /// Decode the variant's exact payload while preserving its historical serde shape at the API boundary.
    fn restore(&self, fields: Vec<NamespaceField>) -> Result<Option<Metadata>, String> {
        match self {
            Self::Unit if fields.is_empty() => Ok(None),
            Self::Single(cell) => {
                let Ok([field]) = <[NamespaceField; 1]>::try_from(fields) else {
                    return Err("invalid vocabulary alternative's single field".into());
                };
                cell.restore(field.value).map(Some)
            }
            Self::Named(shape) => restore_fields(shape, fields).map(Some),
            Self::Tuple(cells) if cells.len() == fields.len() => cells
                .iter()
                .zip(fields)
                .map(|(cell, field)| cell.restore(field.value))
                .collect::<Result<Vec<_>, _>>()
                .map(Metadata::List)
                .map(Some),
            _ => Err("invalid typed vocabulary alternative fields".into()),
        }
    }
}

/// Bind fields from the predecessor projection to the model's declared storage identities.
fn lower_fields(shape: Fields, value: Metadata) -> Result<Vec<NamespaceField>, String> {
    let Metadata::Map(fields) = value else {
        return Err("vocabulary model requires named fields".into());
    };
    let mut fields = fields
        .into_iter()
        .map(|field| (field.key, field.value))
        .collect::<BTreeMap<_, _>>();
    if fields.len() != shape.len() {
        return Err(format!(
            "vocabulary model expected {} fields, got {}",
            shape.len(),
            fields.len()
        ));
    }
    shape
        .iter()
        .enumerate()
        .map(|(slot, (name, cell))| {
            let value = fields
                .remove(*name)
                .ok_or_else(|| format!("missing vocabulary field {name}"))?;
            Ok(NamespaceField {
                identity: identity(slot),
                value: cell.lower(value)?,
            })
        })
        .collect()
}

/// Return fields under the existing vocabulary API's names after verifying their stable model slots.
fn restore_fields(shape: Fields, fields: Vec<NamespaceField>) -> Result<Metadata, String> {
    if fields.len() != shape.len() {
        return Err("typed vocabulary fields differ from the selected model".into());
    }
    shape
        .iter()
        .zip(fields)
        .enumerate()
        .map(|(slot, ((name, cell), field))| {
            if field.identity != identity(slot) {
                return Err(format!("invalid vocabulary field identity for {name}"));
            }
            Ok(entry(name, cell.restore(field.value)?))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Metadata::Map)
}

/// Model-local member identities are numbered in the declared order starting at one.
fn identity(slot: usize) -> u64 {
    slot as u64 + 1
}

/// Make the fixed model-local field identity explicit in each description.
fn model_fields(shape: &[(&str, Cell)]) -> Vec<ModelField> {
    shape
        .iter()
        .enumerate()
        .map(|(slot, (name, cell))| {
            let key = identity(slot).to_be_bytes();
            ModelField::new(&key[2..], name, &cell.selector())
        })
        .collect()
}

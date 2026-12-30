//! Typed, independently addressed sharing pools for the kernel's concrete checked record kinds.

mod binding;
mod reading;
mod schema;

use std::collections::BTreeMap;

use incan_crumb_codec::crumb::hash::{Binary, Field, Value};
use incan_crumb_codec::crumb::row_items::{read_item, write_item};
use incan_crumb_codec::crumb::rows::Meta;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

use super::checked_bodies::BodyCatalog;
use super::crumb_projection::{self, Kind};
use super::module_codec::TraitFieldBindingRef;
use super::{Body, BodyIrModule, ExecutableDeclaration, ExecutableRepresentationError, SurfaceIndex, malformed};
use binding::{Binding, reference};

/// Only compiler-owned checked types may reach the stored executable writer.
pub(super) enum Record<'a> {
    Index(&'a SurfaceIndex),
    Declaration(
        &'a ExecutableDeclaration,
        Option<&'a [u8]>,
        Option<&'a (String, String)>,
        Vec<TraitFieldBindingRef<'a>>,
    ),
    Body(&'a Body),
    Catalog(&'a BodyCatalog<'a>),
    Module(&'a BodyIrModule, Vec<TraitFieldBindingRef<'a>>),
}

impl Record<'_> {
    /// Project the concrete checked owner once, before the existing sharing pass assigns typed slots.
    fn project(self) -> Result<(Kind, Meta), ExecutableRepresentationError> {
        let (kind, projected) = match self {
            Self::Index(value) => (Kind::Index, crumb_projection::project_checked(value)),
            Self::Declaration(value, _, witness, fields) => (
                Kind::Declaration,
                crumb_projection::project_checked(&(value, witness, fields)),
            ),
            Self::Body(value) => (Kind::CheckedBody, crumb_projection::project_checked(value)),
            Self::Catalog(value) => (Kind::BodyCatalog, crumb_projection::project_checked(value)),
            Self::Module(value, fields) => (Kind::Module, crumb_projection::project_checked(&(value, fields))),
        };
        Ok((kind, projected?))
    }
}

/// Encode one concrete record; the former unrestricted `Serialize` writer has no production entry point.
pub(super) fn write(record: Record<'_>) -> Result<Vec<u8>, ExecutableRepresentationError> {
    let source = match &record {
        Record::Declaration(_, source, _, _) => *source,
        _ => None,
    };
    let (kind, projection) = record.project()?;
    encode(kind, projection, source)
}

/// Bind and encode the selected checked projection in the same one sharing traversal the former table used.
fn encode(kind: Kind, projection: Meta, source: Option<&[u8]>) -> Result<Vec<u8>, ExecutableRepresentationError> {
    let models = schema::models()?;
    let root = root_type(kind)?;
    let mut binding = Binding {
        models,
        pools: BTreeMap::new(),
    };
    let root = binding.select(&root, projection)?;
    let mut budget = schema::budget();
    let mut groups = Vec::with_capacity(binding.pools.len());
    let mut payload = Vec::new();
    for (name, pool) in binding.pools {
        let storage = models
            .storage
            .get(&name)
            .ok_or_else(|| malformed("missing checked pool model"))?;
        let mut values = (0..pool.nodes.len()).map(|_| Value::Absent).collect::<Vec<_>>();
        for (node, slot) in pool.nodes {
            let index = usize::try_from(slot).map_err(|error| malformed(error.to_string()))?;
            values[index] = binding::value(node, storage, &name, models)?;
        }
        let count = values.len();
        let value = Value::Record(vec![field(b"values", Value::List(values))]);
        let bytes = write_item(storage.slot, &value, &models.dictionary, &models.closures, &mut budget)
            .map_err(|error| malformed(error.to_string()))?;
        groups.push(Value::Tuple(vec![
            Value::Binary(Binary::from(storage.key.clone())),
            unsigned(payload.len())?,
            unsigned(bytes.len())?,
            unsigned(count)?,
        ]));
        payload.extend(bytes);
    }
    let source = match source {
        None => Value::Absent,
        Some(source) => {
            let extent = Value::Tuple(vec![unsigned(payload.len())?, unsigned(source.len())?]);
            // Source geometry was encoded once per file; copy its typed sibling row directly into this fragment.
            payload.extend_from_slice(source);
            Value::Some(Box::new(extent))
        }
    };
    let catalog = Value::Record(vec![
        field(b"root__", reference(root)),
        field(b"groups", Value::List(groups)),
        field(b"source", source),
    ]);
    let catalog = write_item(
        root_slot(kind)?,
        &catalog,
        &models.dictionary,
        &models.closures,
        &mut budget,
    )
    .map_err(|error| malformed(error.to_string()))?;
    let mut body = form(kind)?.to_vec();
    frame_length(&mut body, catalog.len());
    body.extend(catalog);
    body.extend(payload);
    crumb_projection::frame(&body)
}

/// Restore one selected current record through the existing checked serde boundary after typed pool admission.
pub(super) fn read<T: DeserializeOwned>(kind: Kind, bytes: &[u8]) -> Result<T, ExecutableRepresentationError> {
    let opened = open(kind, bytes)?;
    if opened.source.is_some() {
        return Err(malformed("source coordinates require the selected declaration reader"));
    }
    crumb_projection::restore_checked(opened.expand()?)
}

/// A selected record owns only its admitted pool values; the shared immutable dictionary remains generation-owned.
pub(super) struct Opened<'a> {
    pub kind: Kind,
    pub root: u32,
    pub pools: BTreeMap<String, Vec<Value>>,
    pub source: Option<&'a [u8]>,
}

/// Admit the fixed catalog once, then each bounded group once, before the checked reader follows any references.
fn open(kind: Kind, bytes: &[u8]) -> Result<Opened<'_>, ExecutableRepresentationError> {
    let (record, rest) = crumb_projection::split(bytes, 1_073_741_824)?;
    if !rest.is_empty() {
        return Err(malformed("trailing checked pool record bytes"));
    }
    let mut body = crumb_projection::body(record)?;
    let expected = form(kind)?;
    if body.get(..32) != Some(expected.as_slice()) {
        return Err(malformed(format!(
            "{} form {} differs from selected form {}",
            kind.label(),
            hex::encode(&body[..body.len().min(32)]),
            hex::encode(expected)
        )));
    }
    body = &body[32..];
    let catalog = take_frame(&mut body)?;
    let models = schema::models()?;
    let mut budget = schema::budget();
    let catalog = read_item(catalog, &models.dictionary, &models.closures, None, &mut budget).map_err(|error| {
        malformed(format!(
            "{} catalog: {} at {}",
            kind.label(),
            error.category,
            error.offset
        ))
    })?;
    if catalog.slot != root_slot(kind)? {
        return Err(malformed(format!("{} has another selected root form", kind.label())));
    }
    let (root, groups, source) = catalog_fields(catalog.value)?;
    let mut pools = BTreeMap::new();
    let mut next = 0;
    for group in groups {
        let Value::Tuple(group) = group else {
            return Err(malformed("checked group is not a tuple"));
        };
        let [Value::Binary(key), offset, length, count]: [Value; 4] =
            group.try_into().map_err(|_| malformed("checked group arity"))?
        else {
            return Err(malformed("checked group has no model selector"));
        };
        let offset = read_usize(&offset)?;
        let length = read_usize(&length)?;
        let count = read_usize(&count)?;
        if offset != next || length == 0 {
            return Err(malformed("checked groups overlap or contain gaps"));
        }
        next = offset
            .checked_add(length)
            .ok_or_else(|| malformed("checked group extent overflow"))?;
        let selected = body
            .get(offset..next)
            .ok_or_else(|| malformed("checked group exceeds record"))?;
        let name = models
            .by_key
            .get(key.as_ref())
            .ok_or_else(|| malformed("undeclared checked pool selector"))?;
        let storage = models
            .storage
            .get(name)
            .ok_or_else(|| malformed("missing selected checked pool"))?;
        let item = read_item(selected, &models.dictionary, &models.closures, None, &mut budget)
            .map_err(|error| malformed(format!("checked pool {name}: {} at {}", error.category, error.offset)))?;
        if item.slot != storage.slot {
            return Err(malformed("checked group selects another typed pool"));
        }
        let Value::Record(fields) = item.value else {
            return Err(malformed("checked pool is not a record"));
        };
        let [
            Field {
                value: Value::List(values),
                ..
            },
        ]: [Field; 1] = fields.try_into().map_err(|_| malformed("checked pool field count"))?
        else {
            return Err(malformed("checked pool has no values"));
        };
        if values.len() != count || count == 0 {
            return Err(malformed("checked pool count differs from its catalog"));
        }
        if pools.insert(name.clone(), values).is_some() {
            return Err(malformed("duplicate checked pool group"));
        }
    }
    let source = source_extent(kind, source, body, &mut next)?;
    if next != body.len() {
        return Err(malformed("checked pool catalog omits record bytes"));
    }
    Ok(Opened {
        kind,
        root,
        pools,
        source,
    })
}

/// Extract the fixed directory fields after their standard typed admission, without visiting any pool payload.
fn catalog_fields(value: Value) -> Result<(u32, Vec<Value>, Value), ExecutableRepresentationError> {
    let Value::Record(fields) = value else {
        return Err(malformed("checked catalog is not a record"));
    };
    let (mut root, mut groups, mut source) = (None, None, None);
    for field in fields {
        match field.identity.as_slice() {
            b"root__" => root = Some(read_slot(&field.value)?),
            b"groups" => {
                let Value::List(value) = field.value else {
                    return Err(malformed("checked groups are not a list"));
                };
                groups = Some(value);
            }
            b"source" => source = Some(field.value),
            _ => return Err(malformed("unknown checked catalog field")),
        }
    }
    Ok((
        root.ok_or_else(|| malformed("checked catalog has no root"))?,
        groups.ok_or_else(|| malformed("checked catalog has no groups"))?,
        source.ok_or_else(|| malformed("checked catalog has no source extent"))?,
    ))
}

/// Borrow the sibling source row by its bounded directory extent. It is never a binary field or a pool value.
fn source_extent<'a>(
    kind: Kind,
    value: Value,
    body: &'a [u8],
    next: &mut usize,
) -> Result<Option<&'a [u8]>, ExecutableRepresentationError> {
    let Value::Some(value) = value else {
        return if matches!(value, Value::Absent) {
            Ok(None)
        } else {
            Err(malformed("invalid source extent"))
        };
    };
    if !matches!(kind, Kind::Declaration) {
        return Err(malformed("source extent has no declaration owner"));
    }
    let Value::Tuple(values) = *value else {
        return Err(malformed("source extent is not a tuple"));
    };
    let [offset, length]: [Value; 2] = values.try_into().map_err(|_| malformed("source extent arity"))?;
    let offset = read_usize(&offset)?;
    let length = read_usize(&length)?;
    if offset != *next || length == 0 {
        return Err(malformed("source extent overlaps or omits checked bytes"));
    }
    *next = offset
        .checked_add(length)
        .ok_or_else(|| malformed("source extent overflow"))?;
    body.get(offset..*next)
        .map(Some)
        .ok_or_else(|| malformed("source extent exceeds checked fragment"))
}

/// The selected declaration owns its checked facts and source geometry after independent model admission.
pub(super) struct Declaration {
    pub declaration: ExecutableDeclaration,
    pub source: Option<super::PublishedSource>,
    pub layout: Option<(String, String)>,
    pub fields: Vec<super::TraitFieldBindings>,
}

/// Restore the declaration pools and its sibling source row once each, without an encoded-payload serde carrier.
pub(super) fn declaration_parts(bytes: &[u8]) -> Result<Declaration, ExecutableRepresentationError> {
    let opened = open(Kind::Declaration, bytes)?;
    let (declaration, layout, fields) = crumb_projection::restore_checked(opened.expand()?)?;
    let source = opened.source.map(super::source_records::decode).transpose()?;
    Ok(Declaration {
        declaration,
        source,
        layout,
        fields,
    })
}

/// The exact registered root type for one concrete record kind.
pub(super) fn root_type(kind: Kind) -> Result<String, ExecutableRepresentationError> {
    incan_publication_codec::checked_pool_root(&kind.label().to_owned()).map_err(malformed)
}

/// The record-kind form binds both the full logical edge contract and every physical pool declaration.
fn form(kind: Kind) -> Result<[u8; 32], ExecutableRepresentationError> {
    let mut hash = Sha256::new_with_prefix(b"compiler.library.typed-checked-record/1\0");
    hash.update(schema::models()?.digest);
    hash.update(kind.label());
    Ok(hash.finalize().into())
}

/// Select the concrete directory model without constructing or inspecting any record value.
fn root_slot(kind: Kind) -> Result<usize, ExecutableRepresentationError> {
    let models = schema::models()?;
    let key = incan_publication_codec::record_selector(&kind.label().to_owned())
        .map_err(|error| malformed(error.to_string()))?;
    models
        .dictionary
        .binary_search_by(|entry| entry.key.cmp(&key))
        .map_err(|_| malformed("missing checked directory model"))
}

/// Bind one required fixed catalog or pool field to the identity declared in Incan.
fn field(identity: &[u8], value: Value) -> Field {
    Field {
        identity: identity.to_vec(),
        canonical: true,
        absent: 'r',
        value,
    }
}

/// Convert native collection extents into their declared unsigned wire domain without truncation.
fn unsigned(value: usize) -> Result<Value, ExecutableRepresentationError> {
    let value = u64::try_from(value).map_err(|error| malformed(error.to_string()))?;
    Ok(Value::Integer(false, u128::from(value)))
}

/// Refuse negative or over-wide extents before allocating or selecting any group payload.
fn read_usize(value: &Value) -> Result<usize, ExecutableRepresentationError> {
    let Value::Integer(false, value) = value else {
        return Err(malformed("checked extent is not unsigned"));
    };
    usize::try_from(*value).map_err(|error| malformed(error.to_string()))
}

/// Every checked edge addresses a u32 slot in its field's declared pool.
pub(super) fn read_slot(value: &Value) -> Result<u32, ExecutableRepresentationError> {
    u32::try_from(read_usize(value)?).map_err(|error| malformed(error.to_string()))
}

/// Write the standard bounded unsigned length framing used by the executable envelope and its catalog.
pub(super) fn frame_length(output: &mut Vec<u8>, length: usize) {
    incan_crumb_codec::crumb::hash::unsigned(output, incan_crumb_codec::crumb::wide_count(length));
}

/// Select a catalog frame without copying its payload or admitting an over-wide/noncanonical length.
fn take_frame<'a>(input: &mut &'a [u8]) -> Result<&'a [u8], ExecutableRepresentationError> {
    let mut length = 0_u64;
    for index in 0..10 {
        let (&byte, rest) = input
            .split_first()
            .ok_or_else(|| malformed("truncated checked catalog length"))?;
        *input = rest;
        if index == 9 && byte > 1 {
            return Err(malformed("checked catalog length overflow"));
        }
        length |= u64::from(byte & 127) << (index * 7);
        if byte < 128 {
            if index > 0 && byte == 0 {
                return Err(malformed("noncanonical checked catalog length"));
            }
            let length = usize::try_from(length).map_err(|error| malformed(error.to_string()))?;
            let (value, rest) = input
                .split_at_checked(length)
                .ok_or_else(|| malformed("truncated checked catalog"))?;
            *input = rest;
            return Ok(value);
        }
    }
    Err(malformed("checked catalog length exceeds u64"))
}

/// Verify sharing in the physical declared string pool, without decoding adjacent records.
#[cfg(test)]
pub(super) fn assert_distinct_body_slots(bytes: &[u8], name: &str) -> Result<(), ExecutableRepresentationError> {
    let opened = open(Kind::CheckedBody, bytes)?;
    let strings = opened
        .pools
        .get("string")
        .ok_or_else(|| malformed("missing checked string pool"))?;
    for (index, value) in strings.iter().enumerate() {
        let Value::Text(value) = value else {
            return Err(malformed("nontext string pool slot"));
        };
        assert!(
            !strings[..index]
                .iter()
                .any(|previous| matches!(previous, Value::Text(previous) if previous == value)),
            "duplicate typed string slot"
        );
    }
    assert_eq!(
        strings
            .iter()
            .filter(|value| matches!(value, Value::Text(value) if value == name))
            .count(),
        1
    );
    Ok(())
}

/// Encode a concrete declaration without optional producer-side attachments for focused semantic fixtures.
#[cfg(test)]
pub(super) fn declaration(value: &ExecutableDeclaration) -> Result<Vec<u8>, ExecutableRepresentationError> {
    write(Record::Declaration(value, None, None, Vec::new()))
}

/// Restore a concrete declaration from a fixture using the same fixed declaration publication root.
#[cfg(test)]
pub(super) fn read_declaration(bytes: &[u8]) -> Result<ExecutableDeclaration, ExecutableRepresentationError> {
    Ok(declaration_parts(bytes)?.declaration)
}

/// Validate one concrete record for existing corruption fixtures without adding a production inspection route.
#[cfg(test)]
pub(super) fn validate(kind: Kind, bytes: &[u8]) -> Result<(), ExecutableRepresentationError> {
    let opened = open(kind, bytes)?;
    opened.expand()?;
    if let Some(source) = opened.source {
        super::source_records::decode(source)?;
    }
    Ok(())
}

/// The registered primitive types preserve the serializer's exact unsigned and IEEE domains.
#[cfg(test)]
pub(super) fn assert_scalar_boundaries() -> Result<(), ExecutableRepresentationError> {
    use incan_crumb_codec::crumb::rows::Meta;
    let models = schema::models()?;
    for (name, value) in [
        ("u128", Meta::Binary(u128::MAX.to_le_bytes().to_vec())),
        ("i128", Meta::Integer(i128::MIN)),
        ("u64", Meta::Integer(i128::from((-0.0_f64).to_bits()))),
    ] {
        let mut binding = Binding {
            models,
            pools: BTreeMap::new(),
        };
        let slot = binding.select(name, value.clone())?;
        let mut pools = BTreeMap::new();
        for (name, pool) in binding.pools {
            let storage = models
                .storage
                .get(&name)
                .ok_or_else(|| malformed("missing scalar model"))?;
            let mut values = (0..pool.nodes.len()).map(|_| Value::Absent).collect::<Vec<_>>();
            for (node, slot) in pool.nodes {
                values[usize::try_from(slot).map_err(|error| malformed(error.to_string()))?] =
                    binding::value(node, storage, &name, models)?;
            }
            pools.insert(name, values);
        }
        let opened = Opened {
            kind: Kind::CheckedBody,
            root: slot,
            pools,
            source: None,
        };
        assert_eq!(reading::scalar_fixture(&opened, name)?, value);
    }
    Ok(())
}

/// Verify that cached source bytes occupy their declared sibling extent and no encoded-payload pool cell.
#[cfg(test)]
pub(super) fn assert_source_row(bytes: &[u8], source: &[u8]) -> Result<(), ExecutableRepresentationError> {
    let opened = open(Kind::Declaration, bytes)?;
    assert_eq!(opened.source, Some(source));
    if let Some(values) = opened.pools.get("binary") {
        assert!(
            !values
                .iter()
                .any(|value| matches!(value, Value::Binary(value) if value.as_ref() == source))
        );
    }
    let mut truncated = bytes.to_vec();
    truncated.pop();
    assert!(declaration_parts(&truncated).is_err());
    Ok(())
}

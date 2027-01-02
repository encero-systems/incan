//! Language-neutral declaration records, addressed by kind and declaration identity.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::LazyLock;

use internal_models_bindings::{Description, Projection, Value, ValueField, description_hash, value_hash};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::crumb_rows::{ModelField, field_value, model_description, operation_budget, required_value};
use crate::graph_crumb_fields::{encode_graph_row, graph_read_budget};
use crate::library_declaration_cells::{read_frame, read_length};
use crate::plan_wire_rows::PreparedWireReader;

pub mod archive;

const LANGUAGE: &[u8] = b"lang__";
const LIBRARY: &[u8] = b"lib___";
const EXPORTED: &[u8] = b"pub___";
const SIGNATURE: &[u8] = b"sig___";
const SIGNATURE_POSITIONS: &[u8] = b"source";
const REFERENCES: &[u8] = b"refs__";
const BODY: &[u8] = b"body__";
const IDENTITY: &[u8] = b"ident_";
const STORAGE: &[u8] = b"stor__";

/// Declaration kinds shared by the Incan and Rust library facts producers.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum LibraryDeclarationKind {
    Alias,
    Partial,
    Model,
    Class,
    Function,
    Trait,
    Enum,
    TypeAlias,
    Newtype,
    Const,
    Static,
    MadePrivateType,
    /// A native trait implementation referenced by its trait and self type.
    TraitImplementation,
}

use LibraryDeclarationKind::{
    Alias, Class, Const, Enum, Function, MadePrivateType, Model, Newtype, Partial, Static, Trait, TypeAlias,
};

/// Stable key for one declaration in a library or one of its dependency libraries.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct LibraryDeclarationKey {
    pub kind: LibraryDeclarationKind,
    pub identity: String,
}

/// An admitted declaration value. The signature uses the compiler's ordinary checked fact projection.
/// The body digest authenticates separately demanded native or checked executable content.
pub struct LibraryDeclarationRow {
    pub language: String,
    pub library: String,
    pub exported: bool,
    pub signature: Vec<u8>,
    /// Sparse producer locations that restore the source projection without repeating the checked signature.
    pub signature_positions: Option<Vec<u8>>,
    pub references: Vec<LibraryDeclarationKey>,
    /// Signature-side information about private or dependent layout slots.
    pub storage: Option<Vec<u8>>,
    pub body_digest: Option<Vec<u8>>,
}

/// Stable model slots used by the declaration set's storage profiles.
pub const LIBRARY_DECLARATION_KINDS: [LibraryDeclarationKind; 13] = [
    Alias,
    Partial,
    Model,
    Class,
    Function,
    Trait,
    Enum,
    TypeAlias,
    Newtype,
    Const,
    Static,
    MadePrivateType,
    LibraryDeclarationKind::TraitImplementation,
];

impl LibraryDeclarationKind {
    /// Find a registered declaration kind by its language-independent wire name.
    pub fn from_name(name: &str) -> Option<Self> {
        LIBRARY_DECLARATION_KINDS.into_iter().find(|kind| kind.name() == name)
    }

    /// Stable nonzero slot for this kind. Zero is reserved for source path projections.
    pub fn slot(self) -> usize {
        self as usize + 1
    }

    /// Resolve a storage slot without decoding a declaration value.
    pub fn from_slot(slot: usize) -> Option<Self> {
        LIBRARY_DECLARATION_KINDS.get(slot.checked_sub(1)?).copied()
    }

    /// The registered name shared by the record key and model description.
    pub fn name(self) -> &'static str {
        match self {
            Alias => "alias",
            Partial => "partial",
            Model => "model",
            Class => "class",
            Function => "function",
            Trait => "trait",
            Enum => "enum",
            TypeAlias => "type-alias",
            Newtype => "newtype",
            Const => "const",
            Static => "static",
            MadePrivateType => "made-private-type",
            Self::TraitImplementation => "trait-implementation",
        }
    }
}

/// Prepare the language-independent Crumb model and its full description digest for each registered kind.
struct DeclarationSchema {
    selector: [u8; 7],
    description: Description,
    reader: PreparedWireReader,
    hash: Vec<u8>,
}

static SCHEMAS: LazyLock<Result<BTreeMap<LibraryDeclarationKind, DeclarationSchema>, String>> = LazyLock::new(|| {
    let fields = [
        ModelField::new(BODY, "body_digest", "option<binary>"),
        ModelField::new(IDENTITY, "identity", "string"),
        ModelField::new(LANGUAGE, "language", "string"),
        ModelField::new(LIBRARY, "defining_library", "string"),
        ModelField::new(EXPORTED, "exported", "boolean"),
        ModelField::new(REFERENCES, "references", "list<list<string>>"),
        ModelField::new(SIGNATURE, "signature", "binary"),
        ModelField::non_canonical(SIGNATURE_POSITIONS, "signature_positions", "option<binary>"),
        ModelField::new(STORAGE, "storage", "option<binary>"),
    ];
    LIBRARY_DECLARATION_KINDS
        .into_iter()
        .map(|kind| {
            let name = kind.name();
            let path = format!("compiler.library.{name}/5");
            let mut selector = [0; 7];
            selector[..6].copy_from_slice(&Sha256::digest(path.as_bytes())[..6]);
            let description = model_description(&selector, &path, &fields);
            let mut budget = operation_budget(0)?;
            let hash = description_hash(&description.metadata, &mut budget, false)
                .map_err(|error| internal_models_bindings::crumb_message(&error))?
                .digest;
            let reader = PreparedWireReader::create(&selector, std::slice::from_ref(&description), &path)?;
            Ok((
                kind,
                DeclarationSchema {
                    selector,
                    description,
                    reader,
                    hash,
                },
            ))
        })
        .collect()
});

/// Encode a canonical declaration row and bind it to its full model description digest.
pub fn encode_library_declaration(key: &LibraryDeclarationKey, row: LibraryDeclarationRow) -> Result<Vec<u8>, String> {
    let schema = declaration_schema(key.kind)?;
    let fields = row.into_fields(&key.identity);
    let mut encoded = schema.hash.clone();
    encoded.extend(encode_graph_row(&schema.selector, &schema.description, fields)?);
    Ok(encoded)
}

/// An admitted producer row with borrowed Crumb framing and its selected cells.
pub(crate) struct EmittedDeclaration<'a> {
    payload: &'a [u8],
    row: EmittedCells<'a>,
    origin: usize,
}

impl<'a> EmittedDeclaration<'a> {
    /// Open the exact single-row envelope emitted by the declaration producer.
    pub(crate) fn new(payload: &'a [u8]) -> Result<Self, String> {
        let mut frame = payload;
        if read_length(&mut frame)? != 1 || read_length(&mut frame)? != 0 {
            return Err("invalid emitted library declaration envelope".into());
        }
        let row = read_frame(&mut frame)?;
        if !frame.is_empty() {
            return Err("trailing emitted library declaration bytes".into());
        }
        Ok(Self {
            payload,
            row: EmittedCells::new(row, 9)?,
            origin: payload.len() - row.len(),
        })
    }

    /// Borrow the exact original payload used to reconstruct the publication.
    pub(crate) fn payload(&self) -> &'a [u8] {
        self.payload
    }

    /// Select the signature cell and retain its range in the original payload.
    pub(crate) fn signature_cell(&self) -> Result<Range<usize>, String> {
        let (cell, offset) = self.row.cell(6)?;
        let start = self.origin + offset;
        Ok(start..start + cell.len())
    }

    /// Select the declaration and reference identity texts without opening storage, signature or body values.
    fn identities(&self) -> Result<Vec<Range<usize>>, String> {
        let row = &self.row;
        let row_origin = self.origin;
        // The declaration schema has nine required fields in identity order.
        let (own, own_start) = row.cell(1)?;
        let (mut references, refs_start) = row.cell(5)?;
        let refs_len = references.len();
        let count = read_length(&mut references)?;
        let refs_origin = row_origin + refs_start + refs_len - references.len();
        let references = EmittedCells::new(references, count)?;
        let mut identities = Vec::with_capacity(count + 1);
        identities.push(text_range(own, row_origin + own_start)?);
        for index in 0..count {
            let (mut pair, start) = references.cell(index)?;
            let pair_len = pair.len();
            if read_length(&mut pair)? != 2 {
                return Err("invalid emitted library declaration reference".into());
            }
            let pair_origin = refs_origin + start + pair_len - pair.len();
            let (identity, start) = EmittedCells::new(pair, 2)?.cell(1)?;
            identities.push(text_range(identity, pair_origin + start)?);
        }
        Ok(identities)
    }
}

/// Select a text's bytes while leaving its original Crumb length in the row.
fn text_range(mut cell: &[u8], origin: usize) -> Result<Range<usize>, String> {
    let end = origin + cell.len();
    let text = read_frame(&mut cell)?;
    if !cell.is_empty() || text.is_empty() {
        return Err("invalid emitted library declaration identity".into());
    }
    Ok(end - text.len()..end)
}

/// A borrowed Crumb cell table used only on producer bytes. Only the offsets of selected cells are read.
struct EmittedCells<'a> {
    offsets: &'a [u8],
    data: &'a [u8],
    width: usize,
}

impl<'a> EmittedCells<'a> {
    /// Locate the offset table and bound its count before any lookup or allocation.
    fn new(frame: &'a [u8], count: usize) -> Result<Self, String> {
        let (&width, rest) = frame.split_first().ok_or("missing emitted declaration cell width")?;
        let width = usize::from(width);
        if !matches!(width, 1 | 2 | 4 | 8) {
            return Err("invalid emitted declaration cell width".into());
        }
        let size = count.checked_add(1).and_then(|count| count.checked_mul(width));
        let (offsets, data) = size
            .and_then(|length| rest.split_at_checked(length))
            .ok_or("truncated emitted declaration cell table")?;
        Ok(Self { offsets, data, width })
    }

    /// Read two offsets and select their checked cell without decoding any value in it.
    fn cell(&self, index: usize) -> Result<(&'a [u8], usize), String> {
        let offset = index
            .checked_mul(self.width)
            .ok_or("declaration cell offset overflow")?;
        let offsets = self.offsets.get(offset..).ok_or("missing declaration cell offsets")?;
        let (start, remaining) = offsets
            .split_at_checked(self.width)
            .ok_or("missing declaration cell start")?;
        let end = remaining.get(..self.width).ok_or("missing declaration cell end")?;
        let start = cell_offset(start)?;
        let end = cell_offset(end)?;
        let cell = self
            .data
            .get(start..end)
            .ok_or("invalid emitted declaration cell extent")?;
        Ok((cell, 1 + self.offsets.len() + start))
    }
}

/// Read a little-endian offset of the exact width already selected by the cell table.
fn cell_offset(bytes: &[u8]) -> Result<usize, String> {
    let mut expanded = [0; 8];
    expanded[..bytes.len()].copy_from_slice(bytes);
    usize::try_from(u64::from_le_bytes(expanded)).map_err(|error| error.to_string())
}

/// Admit one record only. Schema mismatch diagnostics carry both digests before its fields are decoded.
pub fn decode_library_declaration(
    key: &LibraryDeclarationKey,
    encoded: &[u8],
) -> Result<LibraryDeclarationRow, String> {
    let (identity, row) = decode_library_declaration_kind(key.kind, &key.identity, encoded)?;
    if identity != key.identity {
        return Err(format!(
            "library declaration `{identity}` does not match `{}`",
            key.identity
        ));
    }
    Ok(row)
}

/// Read a declaration of the requested kind from an ordered library export index. The index knows the diagnostic
/// name while the record supplies the full span-free declaration identity.
pub fn decode_library_declaration_kind(
    kind: LibraryDeclarationKind,
    name: &str,
    encoded: &[u8],
) -> Result<(String, LibraryDeclarationRow), String> {
    LibraryDeclarationRow::from_fields(declaration_fields(kind, name, encoded)?)
}

/// Hash one admitted declaration value under the exact shared description for either projection.
pub fn library_declaration_hash(
    kind: LibraryDeclarationKind,
    name: &str,
    encoded: &[u8],
    canonical: bool,
) -> Result<(&'static [u8], Vec<u8>), String> {
    library_declaration_hash_with_projection(kind, name, encoded, canonical, None)
}

/// Use the frontend's checked semantic projection for typed Incan signatures without changing the enclosing model.
pub fn library_declaration_hash_with_projection(
    kind: LibraryDeclarationKind,
    name: &str,
    encoded: &[u8],
    canonical: bool,
    project: Option<fn(LibraryDeclarationKind, &str, &[u8]) -> Result<Vec<u8>, String>>,
) -> Result<(&'static [u8], Vec<u8>), String> {
    let mut fields = declaration_fields(kind, name, encoded)?;
    if canonical {
        canonicalize_signature(kind, name, &mut fields, project)?;
    }
    let projection = if canonical {
        Projection::Canonical
    } else {
        Projection::Object
    };
    let hash = value_hash(Value::Record(fields), &projection, &mut operation_budget(0)?, false)
        .map_err(|error| internal_models_bindings::crumb_message(&error))?;
    Ok((library_declaration_schema_hash(kind)?, hash.digest))
}

/// Normalize only the selected declaration's canonical value, independent of how its signature was stored.
fn canonicalize_signature(
    kind: LibraryDeclarationKind,
    address: &str,
    fields: &mut [ValueField],
    project: Option<fn(LibraryDeclarationKind, &str, &[u8]) -> Result<Vec<u8>, String>>,
) -> Result<(), String> {
    let rust = fields
        .iter()
        .any(|field| field.identity == LANGUAGE && matches!(&field.value, Value::Text(language) if language == "rust"));
    let spelling = kind == LibraryDeclarationKind::Alias
        && fields.iter().any(|field| {
            field.identity == IDENTITY
                && matches!(&field.value, Value::Text(identity)
                if identity.contains(crate::library_trait_implementation::TYPED_SPELLING_SUFFIX))
        });
    let Some(field) = fields.iter_mut().find(|field| field.identity == SIGNATURE) else {
        return Err("missing library declaration signature field".into());
    };
    let Value::Binary(bytes) = &mut field.value else {
        return Err("invalid library declaration signature field".into());
    };
    if bytes.is_empty() || spelling {
        return Ok(());
    }
    if !rust {
        *bytes = if let Some(project) = project {
            project(kind, address, bytes)?
        } else if bytes.starts_with(crate::library_signature_wire::ROOT_SIGNATURE) {
            crate::library_root_signature::canonical_digest(bytes)?
        } else {
            crate::library_checked_signature::canonical_digest(bytes)?
        };
        return Ok(());
    }
    if !bytes.starts_with(b"CRMB\x01") && !crate::library_native_macro_signature::matches(bytes) {
        return Ok(());
    }
    let typed = std::mem::take(bytes);
    let value = match kind {
        LibraryDeclarationKind::Function => crate::library_native_function::read_metadata(typed)?,
        LibraryDeclarationKind::Const | LibraryDeclarationKind::Static => {
            crate::library_native_constant::read_metadata(typed)?
        }
        LibraryDeclarationKind::TraitImplementation => crate::library_trait_implementation::read_metadata(typed)?,
        LibraryDeclarationKind::Trait => crate::library_native_trait::read_metadata(typed)?,
        LibraryDeclarationKind::Alias => crate::library_native_binding::read_metadata(typed)?,
        LibraryDeclarationKind::Class | LibraryDeclarationKind::Enum | LibraryDeclarationKind::TypeAlias => {
            crate::library_native_type::read_metadata(typed, kind)?
        }
        _ => return Err("unregistered typed library declaration signature".into()),
    };
    *bytes = crate::library_fact_values::canonical_field_bytes(&value)?;
    Ok(())
}

/// Return the exact admitted declaration fields and model to the COMIC view.
pub fn inspect_library_declaration(
    kind: LibraryDeclarationKind,
    name: &str,
    encoded: &[u8],
) -> Result<(Description, internal_models_bindings::RowRecord), String> {
    let schema = declaration_schema(kind)?;
    Ok((
        schema.description.clone(),
        internal_models_bindings::RowRecord {
            key: schema.selector.to_vec(),
            value: Value::Record(declaration_fields(kind, name, encoded)?),
        },
    ))
}

/// Validate the stored schema before reading any facts or moving any fields into compiler projections.
fn declaration_fields(kind: LibraryDeclarationKind, name: &str, encoded: &[u8]) -> Result<Vec<ValueField>, String> {
    let schema = declaration_schema(kind)?;
    let expected = &schema.hash;
    let (actual, encoded) = encoded
        .split_at_checked(expected.len())
        .ok_or_else(|| format!("truncated schema hash for {} {name}", kind.name()))?;
    require_library_declaration_schema(kind, name, actual)?;
    match schema.reader.read(encoded, &mut graph_read_budget()?)? {
        Value::Record(fields) if fields.len() == 9 => Ok(fields),
        _ => Err("library declaration requires nine fields".into()),
    }
}

/// Return the full description hash for a kind's shared logical declaration model.
pub fn library_declaration_schema_hash(kind: LibraryDeclarationKind) -> Result<&'static [u8], String> {
    Ok(&declaration_schema(kind)?.hash)
}

/// Return the selector of the registered description used in a declaration's Crumb reference envelope.
pub fn library_declaration_schema_selector(kind: LibraryDeclarationKind) -> Result<&'static [u8], String> {
    Ok(&declaration_schema(kind)?.selector)
}

/// Verify the hash selected from a record set's schema dictionary before reading the record.
pub fn require_library_declaration_schema(
    kind: LibraryDeclarationKind,
    name: &str,
    actual: &[u8],
) -> Result<(), String> {
    let expected = library_declaration_schema_hash(kind)?;
    if actual != expected {
        return Err(format!(
            "unknown schema for record `{}` ({}): recorded {}, expected {}",
            name,
            kind.name(),
            crate::hex_text::hexlify(actual),
            crate::hex_text::hexlify(expected),
        ));
    }
    Ok(())
}

/// Bind the model description hash and compilation meaning of a declaration projection.
/// Check-only callers supply their signature projection without body or storage facts.
pub fn library_declaration_semantic_digest(
    key: &LibraryDeclarationKey,
    row: LibraryDeclarationRow,
) -> Result<Vec<u8>, String> {
    let schema = declaration_schema(key.kind)?;
    let mut budget = operation_budget(0)?;
    let digest = value_hash(
        Value::Record(row.into_fields(&key.identity)),
        &Projection::Canonical,
        &mut budget,
        false,
    )
    .map_err(|error| internal_models_bindings::crumb_message(&error))?;
    let mut semantic = Sha256::new();
    semantic.update(&schema.hash);
    semantic.update(key.identity.as_bytes());
    semantic.update(digest.digest);
    Ok(semantic.finalize().to_vec())
}

/// Read the cached Crumb description and its schema hash.
fn declaration_schema(kind: LibraryDeclarationKind) -> Result<&'static DeclarationSchema, String> {
    SCHEMAS
        .as_ref()
        .map_err(Clone::clone)?
        .get(&kind)
        .ok_or_else(|| format!("unknown library declaration kind {}", kind.name()))
}

impl LibraryDeclarationRow {
    /// Move the row into its Crumb fields. References are normalized by key and carry no embedded declaration.
    fn into_fields(mut self, identity: &str) -> Vec<ValueField> {
        self.references.sort_unstable();
        self.references.dedup();
        let references = self.references.into_iter().map(|reference| {
            Value::List(vec![
                Value::Text(reference.kind.name().into()),
                Value::Text(reference.identity),
            ])
        });
        vec![
            required_value(
                BODY,
                self.body_digest
                    .map_or(Value::NoneValue, |digest| Value::Some(vec![Value::Binary(digest)])),
            ),
            required_value(IDENTITY, Value::Text(identity.to_owned())),
            required_value(LANGUAGE, Value::Text(self.language)),
            required_value(LIBRARY, Value::Text(self.library)),
            required_value(EXPORTED, Value::Boolean(self.exported)),
            required_value(REFERENCES, Value::List(references.collect())),
            required_value(SIGNATURE, Value::Binary(self.signature)),
            field_value(
                SIGNATURE_POSITIONS,
                self.signature_positions
                    .map_or(Value::NoneValue, |bytes| Value::Some(vec![Value::Binary(bytes)])),
                false,
            ),
            required_value(
                STORAGE,
                self.storage
                    .map_or(Value::NoneValue, |bytes| Value::Some(vec![Value::Binary(bytes)])),
            ),
        ]
    }

    /// Project owned declaration fields once after Crumb admits the row under the shared model.
    fn from_fields(fields: Vec<ValueField>) -> Result<(String, Self), String> {
        let fields: [Value; 9] = fields
            .into_iter()
            .map(|field| field.value)
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| "library declaration has the wrong number of fields")?;
        let [
            body,
            Value::Text(identity),
            Value::Text(language),
            Value::Text(library),
            Value::Boolean(exported),
            Value::List(references),
            Value::Binary(signature),
            signature_positions,
            storage,
        ] = fields
        else {
            return Err("invalid library declaration fields".to_owned());
        };
        let body_digest = optional_bytes(body)?;
        let signature_positions = optional_bytes(signature_positions)?;
        let storage = optional_bytes(storage)?;
        let references = references
            .into_iter()
            .map(decode_reference)
            .collect::<Result<Vec<_>, _>>()?;
        Ok((
            identity,
            Self {
                language,
                library,
                exported,
                signature,
                signature_positions,
                references,
                storage,
                body_digest,
            },
        ))
    }
}

/// Recover a single present Crumb byte string or an absent optional field.
fn optional_bytes(value: Value) -> Result<Option<Vec<u8>>, String> {
    let bytes = match value {
        Value::NoneValue => None,
        Value::Some(mut items) if items.len() == 1 => match items.pop() {
            Some(Value::Binary(bytes)) => Some(bytes),
            _ => return Err("invalid optional declaration bytes".to_owned()),
        },
        _ => return Err("invalid optional declaration bytes".to_owned()),
    };
    Ok(bytes)
}

/// Project a reference key, checking its kind without demanding the referenced value.
fn decode_reference(value: Value) -> Result<LibraryDeclarationKey, String> {
    let Value::List(parts) = value else {
        return Err("invalid library declaration reference".to_owned());
    };
    let Ok([Value::Text(kind), Value::Text(identity)]) = <[Value; 2]>::try_from(parts) else {
        return Err("invalid library declaration reference key".to_owned());
    };
    let kind = LibraryDeclarationKind::from_name(&kind)
        .ok_or_else(|| format!("unknown library declaration kind {kind} in reference to {identity}"))?;
    Ok(LibraryDeclarationKey { kind, identity })
}

/// Borrow the declaration registry's exact root model without opening any checked signature or body.
pub(crate) fn publication_model(kind: LibraryDeclarationKind) -> Result<(&'static [u8], &'static Description), String> {
    let schema = declaration_schema(kind)?;
    Ok((&schema.selector, &schema.description))
}

#[cfg(test)]
mod tests {
    use super::{
        Function, LibraryDeclarationKey, LibraryDeclarationRow, declaration_schema, decode_library_declaration,
        encode_library_declaration, library_declaration_semantic_digest,
    };

    /// Schema errors identify the selected record, and complete declaration meaning includes its observable body.
    #[test]
    fn library_declaration_records_bind_schema_separately_from_body() -> Result<(), String> {
        // A signature names its dictionary by hash, so a moved dictionary makes every published library unreadable
        // until it is built again. This std/system Path alias last moved when callables gained the source identity
        // that reflection reads; namespace publication must not move it.
        let published_alias = crate::hex_text::unhexlify(concat!(
            "494e435349473031778622ed01ce0f4a989a8d28ca15d0a9a9b7f933a2a84986",
            "c769cb7fabcc1b4301305101004e0901004a010001292e2f4142000100162401",
            "0001091100000000000000000000000000000000000d70726f636573733a3a50",
            "61746804506174680003010004070c03737464026673045061746800",
        ))?;
        let alias = crate::library_checked_signature::decode(&published_alias)?;
        assert_eq!(crate::library_checked_signature::encode(alias)?, published_alias);

        let key = LibraryDeclarationKey {
            kind: Function,
            identity: "facet::read_length".into(),
        };
        let row = |body_digest| LibraryDeclarationRow {
            language: "rust".into(),
            library: "facet".into(),
            exported: true,
            signature: b"fn(&str) -> i64".to_vec(),
            signature_positions: None,
            references: Vec::new(),
            storage: None,
            body_digest: Some(vec![body_digest; 32]),
        };
        let mut encoded = encode_library_declaration(&key, row(1))?;
        assert_eq!(encoded, encode_library_declaration(&key, row(1))?);
        assert_eq!(
            decode_library_declaration(&key, &encoded)?.body_digest,
            Some(vec![1; 32])
        );
        assert_ne!(encoded, encode_library_declaration(&key, row(2))?);
        assert_ne!(
            library_declaration_semantic_digest(&key, row(1))?,
            library_declaration_semantic_digest(&key, row(2))?,
        );
        let expected = &declaration_schema(key.kind)?.hash;
        encoded[0] ^= 1;
        let error = decode_library_declaration(&key, &encoded)
            .err()
            .ok_or("unknown schema was accepted")?;
        assert!(error.contains(&key.identity));
        assert!(error.contains(key.kind.name()));
        assert!(error.contains(&crate::hex_text::hexlify(expected)));
        assert!(error.contains(&crate::hex_text::hexlify(&encoded[..expected.len()])));
        Ok(())
    }
}

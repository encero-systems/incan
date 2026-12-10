//! Crumb storage profile for a declaration set with a shared symbol and logical schema dictionary.
//!
//! The payloads are ordinary Crumb record cells. A selected cell can be admitted on its own by restoring its
//! reference envelope. The cache's key and schema tables supply the logical declaration identity and model.

use std::sync::LazyLock;

use internal_models_bindings::{Description, IntegerValue, RowRecord, Value, complete_view, mapped_bytes};

use crate::crumb_rows::{ModelField, encode_rows, field_value, model_description, required_value};
use crate::graph_crumb_fields::{GraphRowInput, MAX_GRAPH_RECORD_BYTES, decode_graph_input};

const ROOT: &[u8] = b"librab\0";
const MAGIC: &[u8] = b"CRMB\x01\x01\x00";
const BODY: &[u8] = b"body__";
const IDENTITY: &[u8] = b"ident_";
const LANGUAGE: &[u8] = b"lang__";
const LIBRARY: &[u8] = b"lib___";
const EXPORTED: &[u8] = b"pub___";
const REFERENCES: &[u8] = b"refs__";
const SIGNATURE: &[u8] = b"sig___";
const STORAGE: &[u8] = b"stor__";

static DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    model_description(
        ROOT,
        "compiler.library.interned_declaration",
        &[
            ModelField::non_canonical(BODY, "body_digest", "option<binary>"),
            ModelField::new(IDENTITY, "identity_symbol", "u32"),
            ModelField::new(LANGUAGE, "language_symbol", "u32"),
            ModelField::new(LIBRARY, "defining_library_symbol", "u32"),
            ModelField::new(EXPORTED, "exported", "boolean"),
            ModelField::new(REFERENCES, "reference_keys", "binary"),
            ModelField::new(SIGNATURE, "signature", "binary"),
            ModelField::new(STORAGE, "storage", "option<binary>"),
        ],
    )
});

static DICTIONARY: LazyLock<Result<Vec<u8>, String>> = LazyLock::new(|| {
    let envelope = encode_rows(&DESCRIPTION, Vec::new(), MAX_GRAPH_RECORD_BYTES)?;
    let payload = envelope_payload(&envelope)?;
    let (count, dictionary) = payload.split_last().ok_or("missing Crumb declaration dictionary")?;
    if *count != 0 {
        return Err("invalid empty Crumb declaration row set".into());
    }
    Ok(dictionary.to_vec())
});

/// One storage cell. Symbol slots and binary projections are local to the authenticated containing record set.
pub struct InternedDeclarationCell {
    pub identity: u32,
    pub language: u32,
    pub library: u32,
    pub exported: bool,
    pub references: Vec<u8>,
    pub signature: Vec<u8>,
    pub storage: Option<Vec<u8>>,
    pub body_digest: Option<Vec<u8>>,
}

/// Use the ordinary Crumb writer for a bounded group of like-shaped cells, retaining only their record frames.
pub fn encode_interned_declarations(cells: Vec<InternedDeclarationCell>) -> Result<Vec<Vec<u8>>, String> {
    let rows = cells
        .into_iter()
        .map(InternedDeclarationCell::into_row)
        .collect::<Vec<_>>();
    let count = rows.len();
    let encoded = encode_rows(&DESCRIPTION, rows, MAX_GRAPH_RECORD_BYTES)?;
    let mut payload = envelope_payload(&encoded)?
        .strip_prefix(dictionary()?)
        .ok_or("unexpected Crumb declaration dictionary")?;
    if read_length(&mut payload)? != count {
        return Err("unexpected Crumb declaration cell count".into());
    }
    let mut cells = Vec::with_capacity(count);
    for _ in 0..count {
        if read_length(&mut payload)? != 0 {
            return Err("unexpected Crumb declaration cell shape".into());
        }
        cells.push(read_frame(&mut payload)?.to_vec());
    }
    if !payload.is_empty() {
        return Err("trailing Crumb declaration cells".into());
    }
    Ok(cells)
}

/// Admit just the selected Crumb cell. Its shared reference envelope carries no neighboring record bytes.
pub fn decode_interned_declaration(cell: &[u8]) -> Result<InternedDeclarationCell, String> {
    let dictionary = dictionary()?;
    let length_groups = (usize::BITS - cell.len().leading_zeros()).max(1).div_ceil(7);
    let payload_length =
        dictionary.len() + cell.len() + 2 + usize::try_from(length_groups).map_err(|error| error.to_string())?;
    let mut envelope = Vec::with_capacity(MAGIC.len() + payload_length + 8);
    envelope.extend_from_slice(MAGIC);
    write_length(&mut envelope, payload_length);
    envelope.extend_from_slice(dictionary);
    envelope.extend_from_slice(&[1, 0]);
    write_length(&mut envelope, cell.len());
    envelope.extend_from_slice(cell);
    let owned = mapped_bytes(&envelope)?;
    let view = complete_view(&owned).ok_or("Crumb declaration row has no complete view")?;
    let fields = decode_graph_input(GraphRowInput::Mapped(&view), ROOT, &DESCRIPTION, 8)?;
    let fields = fields.into_iter().map(|field| field.value).collect::<Vec<_>>();
    let [
        body,
        identity,
        language,
        library,
        Value::Boolean(exported),
        Value::Binary(references),
        Value::Binary(signature),
        storage,
    ] = <[Value; 8]>::try_from(fields).map_err(|_| "invalid Crumb declaration fields")?
    else {
        return Err("invalid Crumb declaration fields".into());
    };
    Ok(InternedDeclarationCell {
        identity: symbol(identity)?,
        language: symbol(language)?,
        library: symbol(library)?,
        exported,
        references,
        signature,
        storage: optional_bytes(storage)?,
        body_digest: optional_bytes(body)?,
    })
}

impl InternedDeclarationCell {
    /// Move the wire fields into one record of the shared physical shape.
    fn into_row(self) -> RowRecord {
        RowRecord {
            key: ROOT.to_vec(),
            value: Value::Record(vec![
                field_value(BODY, optional_value(self.body_digest), false),
                required_value(IDENTITY, unsigned(self.identity)),
                required_value(LANGUAGE, unsigned(self.language)),
                required_value(LIBRARY, unsigned(self.library)),
                required_value(EXPORTED, Value::Boolean(self.exported)),
                required_value(REFERENCES, Value::Binary(self.references)),
                required_value(SIGNATURE, Value::Binary(self.signature)),
                required_value(STORAGE, optional_value(self.storage)),
            ]),
        }
    }
}

/// Return the canonical Crumb dictionary of this cache-generation-bound storage shape.
fn dictionary() -> Result<&'static [u8], String> {
    DICTIONARY.as_ref().map(Vec::as_slice).map_err(Clone::clone)
}

/// Unwrap the envelope produced by the Crumb writer after checking the profile and extent.
fn envelope_payload(encoded: &[u8]) -> Result<&[u8], String> {
    let mut rest = encoded
        .strip_prefix(MAGIC)
        .ok_or("invalid Crumb declaration envelope")?;
    let payload = read_frame(&mut rest)?;
    if !rest.is_empty() {
        return Err("trailing Crumb declaration envelope bytes".into());
    }
    Ok(payload)
}

/// Take a frame emitted by Crumb's row writer.
pub(crate) fn read_frame<'a>(input: &mut &'a [u8]) -> Result<&'a [u8], String> {
    let length = read_length(input)?;
    let (frame, remaining) = input
        .split_at_checked(length)
        .ok_or("truncated Crumb declaration frame")?;
    *input = remaining;
    Ok(frame)
}

/// Read a Crumb length from a generated envelope without allocating a row value.
pub(crate) fn read_length(input: &mut &[u8]) -> Result<usize, String> {
    let mut length = 0usize;
    for shift in (0..usize::BITS).step_by(7) {
        let (&byte, rest) = input.split_first().ok_or("missing Crumb declaration length")?;
        *input = rest;
        let group = usize::from(byte & 0x7f);
        if group > usize::MAX >> shift {
            return Err("Crumb declaration length overflow".into());
        }
        length |= group << shift;
        if byte & 0x80 == 0 {
            if shift != 0 && group == 0 {
                return Err("nonminimal Crumb declaration length".into());
            }
            return Ok(length);
        }
    }
    Err("invalid Crumb declaration length".into())
}

/// Frame a selected cell using the Crumb row profile's unsigned length groups.
pub(crate) fn write_length(output: &mut Vec<u8>, mut length: usize) {
    while length >= 128 {
        output.push(length.to_le_bytes()[0] | 0x80);
        length >>= 7;
    }
    output.push(length.to_le_bytes()[0]);
}

/// A symbol slot is a precisely bounded Crumb unsigned integer.
fn unsigned(slot: u32) -> Value {
    Value::Integer(IntegerValue::Unsigned(u128::from(slot)))
}

/// Restore a physical symbol slot without guessing at a different integer width.
fn symbol(value: Value) -> Result<u32, String> {
    let Value::Integer(IntegerValue::Unsigned(slot)) = value else {
        return Err("invalid Crumb declaration symbol".into());
    };
    u32::try_from(slot).map_err(|error| error.to_string())
}

/// Wrap a binary cell only when the declaration contains that fact.
fn optional_value(value: Option<Vec<u8>>) -> Value {
    value.map_or(Value::NoneValue, |bytes| Value::Some(vec![Value::Binary(bytes)]))
}

/// Restore an optional binary cell after Crumb has admitted its shape.
fn optional_bytes(value: Value) -> Result<Option<Vec<u8>>, String> {
    match value {
        Value::NoneValue => Ok(None),
        Value::Some(values) => match <[Value; 1]>::try_from(values) {
            Ok([Value::Binary(bytes)]) => Ok(Some(bytes)),
            _ => Err("invalid optional Crumb declaration bytes".into()),
        },
        _ => Err("invalid optional Crumb declaration bytes".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::{InternedDeclarationCell, decode_interned_declaration, encode_interned_declarations};

    /// A cell selected from a group has its own fields even after the writer shares the group's envelope.
    #[test]
    fn interned_declaration_cells_round_trip() -> Result<(), String> {
        let rows = [0u32, 1].map(|index| InternedDeclarationCell {
            identity: index,
            language: 5,
            library: 6,
            exported: index == 1,
            references: Vec::new(),
            signature: vec![5, 6],
            storage: Some(vec![6, 5]),
            body_digest: (index == 1).then(|| vec![4; 32]),
        });
        let encoded = encode_interned_declarations(Vec::from(rows))?;
        assert_eq!(encoded.len(), 2);
        for (index, cell) in encoded.iter().enumerate() {
            let admitted = decode_interned_declaration(cell)?;
            assert_eq!(
                usize::try_from(admitted.identity).map_err(|error| error.to_string())?,
                index
            );
            assert_eq!(admitted.language, 5);
            assert_eq!(admitted.library, 6);
            assert_eq!(admitted.exported, index == 1);
            assert_eq!(admitted.signature, [5, 6]);
            assert_eq!(admitted.storage.as_deref(), Some([6, 5].as_slice()));
            assert_eq!(admitted.body_digest.is_some(), index == 1);
        }
        Ok(())
    }
}

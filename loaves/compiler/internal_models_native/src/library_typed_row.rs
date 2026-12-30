//! Store an archive-selected typed compiler projection with its prepared reference descriptions.

use internal_models_bindings::{Description, Value, complete_view, crumb_message, description_hash, take_mapped_bytes};

use crate::crumb_rows::{ModelField, model_description, operation_budget, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use crate::library_declaration_cells::{read_frame, write_length};
use crate::namespace_rows::{
    NamespaceAtom, checked_projection_fields, decode_prepared_checked_projection, encode_complete_checked_projection,
    encode_prepared_checked_projection,
};
use crate::plan_wire_rows::PreparedWireReader;

const REFERENCE: &[u8] = b"CRMB\x01\x01\x00";

/// One fixed archive envelope. The archive writes the description once in its roster.
pub(crate) struct TypedArchiveRow {
    description: Description,
    digest: Vec<u8>,
    selector: &'static [u8],
    field: &'static [u8],
}

impl TypedArchiveRow {
    /// Bind the independently addressed archive row to its fixed nested field contract.
    pub(crate) fn prepare(
        selector: &'static [u8],
        field: &'static [u8],
        model: &str,
        name: &str,
    ) -> Result<Self, String> {
        let description = model_description(selector, model, &[ModelField::new(field, name, "binary")]);
        let digest = description_hash(&description.metadata, &mut operation_budget(0)?, false)
            .map_err(|error| crumb_message(&error))?
            .digest;
        Ok(Self {
            description,
            digest,
            selector,
            field,
        })
    }

    /// Identify the exact reference row for this archive family.
    pub(crate) fn schema(&self) -> (&[u8], &'static [u8]) {
        (&self.digest, self.selector)
    }

    /// Lend the same outer model used by encoding to publication's borrowed required-field admission.
    pub(crate) fn publication_model(&self) -> (&'static [u8], &Description) {
        (self.selector, &self.description)
    }

    /// Write one archive row whose only field is already validated against its closed typed projection.
    pub(crate) fn encode(&self, body: Vec<u8>) -> Result<Vec<u8>, String> {
        let row = encode_graph_row(
            self.selector,
            &self.description,
            vec![required_value(self.field, Value::Binary(body))],
        )?;
        let mut bytes = self.digest.clone();
        bytes.extend(row);
        Ok(bytes)
    }

    /// Select only this family's exact row; the caller retains predecessor admission.
    pub(crate) fn decode(&self, bytes: &[u8]) -> Result<Option<Vec<u8>>, String> {
        let Some(row) = bytes.strip_prefix(self.digest.as_slice()) else {
            return Ok(None);
        };
        let mut fields = decode_graph_row(row, self.selector, &self.description, 1)?;
        let Some(Value::Binary(body)) = fields.pop().map(|field| field.value) else {
            return Err("invalid typed library fact body".into());
        };
        Ok(Some(body))
    }
}

/// The immutable descriptions shared by every row of one selected projection.
pub(crate) struct TypedLibraryProjection {
    reader: PreparedWireReader,
    dictionary: Vec<u8>,
}

impl TypedLibraryProjection {
    /// Prepare a closed type dictionary once, independently of archive directory admission.
    pub(crate) fn prepare(root: &[u8], descriptions: &[Description], label: &str) -> Result<Self, String> {
        let reader = PreparedWireReader::create(root, descriptions, label)?;
        let empty = reader.empty_envelope(&mut operation_budget(0)?)?;
        let (count, dictionary) = payload(&empty)?
            .split_last()
            .ok_or("missing typed library fact dictionary")?;
        if *count != 0 {
            return Err("invalid typed library fact description envelope".into());
        }
        Ok(Self {
            reader,
            dictionary: dictionary.to_vec(),
        })
    }

    /// Store the selected typed fields once. The codec supplies the exact reference dictionary.
    pub(crate) fn encode(&self, value: &NamespaceAtom) -> Result<Vec<u8>, String> {
        let wire = encode_prepared_checked_projection(&self.reader, value)?;
        self.compact(&wire)
    }

    /// Encode checked declarations under the fixed namespace dictionary, completing its defaulted fields.
    pub(crate) fn encode_checked(&self, value: &NamespaceAtom) -> Result<Vec<u8>, String> {
        let wire = encode_complete_checked_projection(&self.reader, value)?;
        self.compact(&wire)
    }

    /// Copy only the typed payload selected by this projection's fixed dictionary.
    fn compact(&self, wire: &[u8]) -> Result<Vec<u8>, String> {
        payload(wire)?
            .strip_prefix(self.dictionary.as_slice())
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "typed library fact differs from its admitted dictionary".into())
    }

    /// Reopen the selected fields with the prepared dictionary and no additional file read.
    pub(crate) fn decode(&self, body: &[u8]) -> Result<NamespaceAtom, String> {
        decode_prepared_checked_projection(&self.reader, &self.envelope(body))
    }

    /// Decode one root field without materializing its siblings from the selected archive row.
    pub(crate) fn select(&self, body: &[u8], field: &[u8]) -> Result<NamespaceAtom, String> {
        let mut bytes = self.envelope(body);
        let mapping = take_mapped_bytes(&mut bytes)?;
        let view = complete_view(&mapping).ok_or("missing typed library fact view")?;
        checked_projection_fields(&self.reader, &view, &[field.to_vec()])?
            .pop()
            .ok_or_else(|| "missing typed library fact field".into())
    }

    /// Supply the admitted reference dictionary for only the selected typed library fact.
    fn envelope(&self, body: &[u8]) -> Vec<u8> {
        let mut envelope = REFERENCE.to_vec();
        write_length(&mut envelope, self.dictionary.len() + body.len());
        envelope.extend_from_slice(&self.dictionary);
        envelope.extend_from_slice(body);
        envelope
    }
}

/// Verify the bounded frame before comparing its reference dictionary.
fn payload(bytes: &[u8]) -> Result<&[u8], String> {
    let mut envelope = bytes
        .strip_prefix(REFERENCE)
        .ok_or("invalid typed library fact envelope")?;
    let body = read_frame(&mut envelope)?;
    if !envelope.is_empty() {
        return Err("trailing bytes in typed library fact envelope".into());
    }
    Ok(body)
}

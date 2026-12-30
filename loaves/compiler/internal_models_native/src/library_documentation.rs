//! The independent typed documentation record of one checked declaration (RFC 179).
//!
//! Incan owns the record description, encoding and decoding. The native adapter moves checked fields across that
//! boundary; its JSON view exists only in memory to preserve the established documentation-read revision contract.

use std::sync::LazyLock;

use internal_models_bindings::{
    Description, DocumentationRecord, DocumentationSections, Projection, Value, ValueField,
};
use serde::Serialize;

use crate::crumb_rows::operation_budget;
use crate::plan_wire_rows::PreparedWireReader;

const ROOT: &[u8] = b"libdoc\0";
static DESCRIPTION: LazyLock<Description> =
    LazyLock::new(|| crate::incan_call!(internal_models_bindings::documentation_description()));
static WIRE: LazyLock<Result<PreparedWireReader, String>> =
    LazyLock::new(|| PreparedWireReader::create(ROOT, std::slice::from_ref(&DESCRIPTION), "library documentation"));
static SCHEMA: LazyLock<Result<Vec<u8>, String>> = LazyLock::new(|| {
    internal_models_bindings::description_hash(&DESCRIPTION.metadata, &mut operation_budget(0)?, false)
        .map(|hash| hash.digest)
        .map_err(|error| internal_models_bindings::crumb_message(&error))
});

/// One named checked section entry; the JSON spelling is an in-memory public view, never its stored form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryDocstringEntry {
    /// Checked parameter, field, alias or decorator name.
    pub name: String,
    /// Authored prose associated with the checked name.
    pub description: String,
}

/// The return section's optional authored type spelling and its checked prose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryDocstringReturn {
    /// Authored return type spelling, when supplied in the docstring.
    pub ty: Option<String>,
    /// Authored prose for the returned value.
    pub description: String,
}

/// Parsed docstring facts that cross the native/frontend boundary without a serialized document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryDocstring {
    /// Prose before the first recognized section heading.
    pub summary: Option<String>,
    /// Ordered entries from Args or Parameters sections.
    pub params: Vec<LibraryDocstringEntry>,
    /// Parsed Returns section, when present.
    pub returns: Option<LibraryDocstringReturn>,
    /// Ordered entries from Fields sections.
    pub fields: Vec<LibraryDocstringEntry>,
    /// Ordered entries from Aliases sections.
    pub aliases: Vec<LibraryDocstringEntry>,
    /// Ordered entries from Decorators sections.
    pub decorators: Vec<LibraryDocstringEntry>,
}

impl LibraryDocstring {
    /// Render the historical documentation-read view transiently; callers never publish this string as a record.
    pub fn json(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|error| format!("cannot render checked documentation: {error}"))
    }

    /// Move the checked section families into the Incan-owned publication model without copying their prose.
    fn into_binding(self) -> DocumentationSections {
        DocumentationSections {
            summary: self.summary,
            params: binding_entries(self.params),
            returns: self.returns.map(|item| (item.ty, item.description)),
            fields: binding_entries(self.fields),
            aliases: binding_entries(self.aliases),
            decorators: binding_entries(self.decorators),
        }
    }

    /// Restore the frontend's section vocabulary after the Incan reader admitted the exact declared model.
    fn from_binding(value: DocumentationSections) -> Self {
        Self {
            summary: value.summary,
            params: native_entries(value.params),
            returns: value
                .returns
                .map(|(ty, description)| LibraryDocstringReturn { ty, description }),
            fields: native_entries(value.fields),
            aliases: native_entries(value.aliases),
            decorators: native_entries(value.decorators),
        }
    }
}

/// Move named entries into the binding transport; tuple positions belong to the fixed entry contract.
fn binding_entries(entries: Vec<LibraryDocstringEntry>) -> Vec<(String, String)> {
    entries.into_iter().map(|item| (item.name, item.description)).collect()
}

/// Move admitted entry pairs back to their native field names without rereading a section.
fn native_entries(entries: Vec<(String, String)>) -> Vec<LibraryDocstringEntry> {
    entries
        .into_iter()
        .map(|(name, description)| LibraryDocstringEntry { name, description })
        .collect()
}

/// The exact authored and checked documentation of one API declaration or method.
pub struct LibraryDocumentation {
    /// Checked identity of the documented declaration.
    pub anchor: String,
    /// Position in the checked API's documentable declaration order.
    pub position: usize,
    /// Authored documentation, when present.
    pub text: Option<String>,
    /// Parsed fields; an absent docstring is distinct from a present docstring with no sections.
    pub sections: Option<LibraryDocstring>,
}

/// Move one checked documentation record into its fixed Incan writer, prefixed by the full model description hash.
pub fn encode_library_documentation(value: LibraryDocumentation) -> Result<Vec<u8>, String> {
    let record = binding_documentation(value)?;
    let row = crate::incan_call!(internal_models_bindings::documentation_row(record));
    encode_documentation_row(row)
}

/// Encode the row and retain the object digest from its checked value, so the publisher never decodes its own bytes.
pub fn encode_library_documentation_with_hash(value: LibraryDocumentation) -> Result<(Vec<u8>, Vec<u8>), String> {
    let record = binding_documentation(value)?;
    let (row, hash) = crate::incan_call!(internal_models_bindings::prepare_documentation(record))?;
    Ok((encode_documentation_row(row)?, hash))
}

/// Transfer authored and checked section ownership to the fixed Incan documentation model.
fn binding_documentation(value: LibraryDocumentation) -> Result<DocumentationRecord, String> {
    Ok(DocumentationRecord {
        anchor: value.anchor,
        position: u64::try_from(value.position).map_err(|error| error.to_string())?,
        text: value.text,
        sections: value.sections.map(LibraryDocstring::into_binding),
    })
}

/// Use the one prepared compiler description for every documentation row, without rebuilding its metadata.
fn encode_documentation_row(row: internal_models_bindings::RowRecord) -> Result<Vec<u8>, String> {
    let Value::Record(fields) = row.value else {
        return Err("documentation writer produced an invalid row; rebuild the compiler".into());
    };
    let mut encoded = library_documentation_schema_hash()?.to_vec();
    encoded.extend(
        WIRE.as_ref()
            .map_err(Clone::clone)?
            .write(Value::Record(fields), &mut operation_budget(0)?)?,
    );
    Ok(encoded)
}

/// Read the selected current documentation record only; the earlier JSON section schema has no decoder.
pub fn decode_library_documentation(data: &[u8], key: &str) -> Result<LibraryDocumentation, String> {
    let record = crate::incan_call!(internal_models_bindings::restore_documentation(
        internal_models_bindings::RowRecord {
            key: ROOT.to_vec(),
            value: Value::Record(fields(data, key)?)
        }
    ))
    .map_err(|reason| format!("record `{key}` (documentation): {reason}; republish the library"))?;
    Ok(LibraryDocumentation {
        anchor: record.anchor,
        position: usize::try_from(record.position).map_err(|error| error.to_string())?,
        text: record.text,
        sections: record.sections.map(LibraryDocstring::from_binding),
    })
}

/// Return the exact admitted documentation fields and model to the COMIC view.
pub fn inspect_library_documentation(
    data: &[u8],
    key: &str,
) -> Result<(Description, internal_models_bindings::RowRecord), String> {
    Ok((
        DESCRIPTION.clone(),
        internal_models_bindings::RowRecord {
            key: ROOT.to_vec(),
            value: Value::Record(fields(data, key)?),
        },
    ))
}

/// Borrow a selected report row's anchor without decoding the same documentation record a second time.
pub fn documentation_anchor(row: &internal_models_bindings::RowRecord) -> Result<&str, String> {
    if let Value::Record(fields) = &row.value
        && let Some(field) = fields.iter().find(|field| field.identity == b"anchor")
        && let Value::Text(anchor) = &field.value
    {
        return Ok(anchor);
    }
    Err("documentation report row has no anchor; republish the library".into())
}

/// Bind the documentation's model and object hash without adding it to the semantic facts digest.
pub fn library_documentation_hash(data: &[u8], key: &str) -> Result<(&'static [u8], Vec<u8>), String> {
    let hash = internal_models_bindings::value_hash(
        Value::Record(fields(data, key)?),
        &Projection::Object,
        &mut operation_budget(0)?,
        false,
    )
    .map_err(|error| internal_models_bindings::crumb_message(&error))?;
    Ok((library_documentation_schema_hash()?, hash.digest))
}

/// Inspect the current model's ten fixed fields without accepting a binary or string document in their place.
fn fields(data: &[u8], key: &str) -> Result<Vec<ValueField>, String> {
    let value = WIRE
        .as_ref()
        .map_err(Clone::clone)?
        .read(admitted_payload(data, key)?, &mut operation_budget(0)?)?;
    match value {
        Value::Record(fields) if fields.len() == 10 => Ok(fields),
        _ => Err(format!(
            "record `{key}` (documentation) has different fields; republish the library"
        )),
    }
}

/// Authenticate the full declared shape before any checked section or authored text is decoded.
fn admitted_payload<'a>(data: &'a [u8], key: &str) -> Result<&'a [u8], String> {
    let expected = library_documentation_schema_hash()?;
    let (actual, encoded) = data.split_at_checked(expected.len()).ok_or_else(|| {
        format!(
            "truncated schema for record `{key}` (documentation), expected {}; republish the library",
            crate::hex_text::hexlify(expected)
        )
    })?;
    if actual != expected {
        return Err(format!(
            "unknown schema for record `{key}` (documentation): recorded {}, expected {}; republish the library",
            crate::hex_text::hexlify(actual),
            crate::hex_text::hexlify(expected)
        ));
    }
    Ok(encoded)
}

/// Share the description digest across every documentation value.
pub fn library_documentation_schema_hash() -> Result<&'static [u8], String> {
    SCHEMA.as_ref().map(Vec::as_slice).map_err(Clone::clone)
}

/// Return the selector of the documentation description used in a Crumb reference envelope.
pub fn library_documentation_schema_selector() -> &'static [u8] {
    ROOT
}

/// Borrow the registered current root and its exact description for publication field-index admission.
pub(crate) fn publication_model() -> Result<(&'static [u8], &'static Description), String> {
    Ok((ROOT, &DESCRIPTION))
}

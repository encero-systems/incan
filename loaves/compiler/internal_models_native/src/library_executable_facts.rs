//! Typed sidecar descriptors and the bounds of their authenticated executable range sets.

use std::sync::LazyLock;

use internal_models_bindings::{Description, IntegerValue, Metadata, Value, crumb_message, description_hash};
use serde::{Deserialize, Serialize};

use crate::crumb_rows::{ModelField, model_description, operation_budget, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use crate::hex_text::{hexlify, unhexlify};
use crate::library_fact_families::RecordFamily;

const DESCRIPTOR: &[u8] = b"libexe\0";
const HEAD: &[u8] = b"libhed\0";
const DESCRIPTOR_FIELD: &[u8] = b"descrp";
const MANIFEST: &[u8] = b"mnfest";
const FILE: &[u8] = b"extent";
const HEADER: &[u8] = b"header";
const PACKAGE: &[u8] = b"packge";
const PAYLOAD: &[u8] = b"payoff";
const CONTENT: &[u8] = b"conent";
const RECEIVER: &[u8] = b"recvrs";
const VERSION: &[u8] = b"versin";
const RECEIVER_TYPE: &str = "option<tuple<u64,binary,binary>>";
const DESCRIPTOR_TYPE: &str = "tuple<u32,binary,option<tuple<u64,binary,binary>>>";

/// The immutable executable artifact selected by a library manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutableRepresentationExport {
    /// Encoding version, separate from the manifest and package versions.
    pub representation_version: u32,
    /// Lowercase SHA-256 digest naming the complete executable artifact.
    pub content_digest: String,
    /// Independently authenticated ordinary and inherited-receiver sections when both exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receiver_section: Option<ClassReceiverSectionExport>,
}

/// Bounds and digests for a sidecar that separates inherited receiver bodies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassReceiverSectionExport {
    /// Byte offset of the receiver section, after the complete ordinary section.
    pub offset: u64,
    /// SHA-256 digest of the ordinary section.
    pub declaration_digest: String,
    /// SHA-256 digest of the receiver section.
    pub receiver_digest: String,
}

impl ExecutableRepresentationExport {
    /// Identify the authenticated ordinary extent, including when a legacy file has only that section.
    pub fn declarations(&self, file_bytes: u64) -> Result<(u64, &str), &'static str> {
        match &self.receiver_section {
            None => Ok((file_bytes, &self.content_digest)),
            Some(section) if section.offset > 0 && section.offset < file_bytes => {
                Ok((section.offset, &section.declaration_digest))
            }
            Some(_) => Err("invalid inherited receiver section extent"),
        }
    }

    /// Validate executable digests before borrowing the model as three typed fields.
    fn cells(&self) -> Result<[Value; 3], String> {
        let receiver = match &self.receiver_section {
            None => Value::NoneValue,
            Some(section) => Value::Some(vec![Value::Tuple(vec![
                unsigned(section.offset),
                digest(&section.declaration_digest)?,
                digest(&section.receiver_digest)?,
            ])]),
        };
        Ok([
            unsigned(u64::from(self.representation_version)),
            digest(&self.content_digest)?,
            receiver,
        ])
    }

    /// Restore the checked format version, scope and exact byte authorities.
    fn from_cells([version, content, receiver]: [Value; 3]) -> Result<Self, String> {
        let receiver_section = match receiver {
            Value::NoneValue => None,
            Value::Some(values) => {
                let Ok([Value::Tuple(values)]) = <[Value; 1]>::try_from(values) else {
                    return Err("invalid executable receiver section option".into());
                };
                let Ok([offset, declaration, receiver]) = <[Value; 3]>::try_from(values) else {
                    return Err("invalid executable receiver section".into());
                };
                Some(ClassReceiverSectionExport {
                    offset: number(offset)?,
                    declaration_digest: digest_spelling(declaration)?,
                    receiver_digest: digest_spelling(receiver)?,
                })
            }
            _ => return Err("invalid executable receiver field".into()),
        };
        Ok(Self {
            representation_version: u32::try_from(number(version)?).map_err(|error| error.to_string())?,
            content_digest: digest_spelling(content)?,
            receiver_section,
        })
    }
}

/// One executable range-set header, selected once before individual declaration ranges.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RangeHead {
    /// Package bound by the sidecar.
    pub package: String,
    /// Package version in the authenticated manifest.
    pub version: String,
    /// Exact manifest the sidecar belongs to.
    pub manifest_digest: String,
    /// The sidecar's selected encoding and sections.
    pub descriptor: ExecutableRepresentationExport,
    /// Digest of the index and its envelope. Predecessors can omit it.
    #[serde(default)]
    pub header_digest: String,
    /// Complete sidecar byte count.
    pub file_bytes: u64,
    /// Start of ordinary declaration payload.
    pub payload_offset: u64,
}

struct Shape {
    selector: &'static [u8],
    description: Description,
    hash: Vec<u8>,
}

static EXECUTABLE: LazyLock<Result<Shape, String>> = LazyLock::new(|| {
    Shape::new(
        DESCRIPTOR,
        RecordFamily::ExecutableDescriptor,
        &[
            ModelField::new(CONTENT, "content_digest", "binary"),
            ModelField::new(RECEIVER, "receiver_section", RECEIVER_TYPE),
            ModelField::new(VERSION, "representation_version", "u32"),
        ],
    )
});
static RANGE_HEAD: LazyLock<Result<Shape, String>> = LazyLock::new(|| {
    Shape::new(
        HEAD,
        RecordFamily::ExecutableRangeSet,
        &[
            ModelField::new(DESCRIPTOR_FIELD, "descriptor", DESCRIPTOR_TYPE),
            ModelField::new(FILE, "file_bytes", "u64"),
            ModelField::new(HEADER, "header_digest", "option<binary>"),
            ModelField::new(MANIFEST, "manifest_digest", "binary"),
            ModelField::new(PACKAGE, "package", "string"),
            ModelField::new(PAYLOAD, "payload_offset", "u64"),
            ModelField::new(VERSION, "version", "string"),
        ],
    )
});

impl Shape {
    /// Build the complete compiler-owned family description, shared by every row.
    fn new(selector: &'static [u8], family: RecordFamily, fields: &[ModelField]) -> Result<Self, String> {
        let path = format!("compiler.library.{}/1", family.as_str());
        let description = model_description(selector, &path, fields);
        let hash = description_hash(&description.metadata, &mut operation_budget(0)?, false)
            .map_err(|error| crumb_message(&error))?
            .digest;
        Ok(Self {
            selector,
            description,
            hash,
        })
    }

    /// Write one shape-bound value with its schema proof.
    fn encode<const N: usize>(&self, fields: [(&[u8], Value); N]) -> Result<Vec<u8>, String> {
        let cells = fields
            .into_iter()
            .map(|(key, value)| required_value(key, value))
            .collect();
        let mut bytes = self.hash.clone();
        bytes.extend(encode_graph_row(self.selector, &self.description, cells)?);
        Ok(bytes)
    }

    /// Move only the selected typed row's fields in stable identity order.
    fn decode<const N: usize>(&self, row: &[u8]) -> Result<[Value; N], String> {
        let fields = decode_graph_row(row, self.selector, &self.description, N)?
            .into_iter()
            .map(|field| field.value)
            .collect::<Vec<_>>();
        fields
            .try_into()
            .map_err(|_| "invalid executable fact field count".into())
    }
}

/// Select the descriptor or range-header schema without opening a row.
pub fn schema(family: RecordFamily) -> Result<Option<(&'static [u8], &'static [u8])>, String> {
    let shape = match family {
        RecordFamily::ExecutableDescriptor => &*EXECUTABLE,
        RecordFamily::ExecutableRangeSet => &*RANGE_HEAD,
        _ => return Ok(None),
    };
    let shape = shape.as_ref().map_err(Clone::clone)?;
    Ok(Some((&shape.hash, shape.selector)))
}

/// Publish version, artifact digest and optional receiver extent as independently identified fields.
pub fn encode_descriptor(descriptor: &ExecutableRepresentationExport) -> Result<Vec<u8>, String> {
    let [version, content, receiver] = descriptor.cells()?;
    EXECUTABLE
        .as_ref()
        .map_err(Clone::clone)?
        .encode([(CONTENT, content), (RECEIVER, receiver), (VERSION, version)])
}

/// Publish the exact scope and file bounds before independently keyed declaration ranges.
pub fn encode_range_head(head: &RangeHead) -> Result<Vec<u8>, String> {
    let header = if head.header_digest.is_empty() {
        Value::NoneValue
    } else {
        Value::Some(vec![digest(&head.header_digest)?])
    };
    RANGE_HEAD.as_ref().map_err(Clone::clone)?.encode([
        (DESCRIPTOR_FIELD, Value::Tuple(Vec::from(head.descriptor.cells()?))),
        (FILE, unsigned(head.file_bytes)),
        (HEADER, header),
        (MANIFEST, digest(&head.manifest_digest)?),
        (PACKAGE, Value::Text(head.package.clone())),
        (PAYLOAD, unsigned(head.payload_offset)),
        (VERSION, Value::Text(head.version.clone())),
    ])
}

/// Restore the earlier logical field view for existing callers and digest computation.
pub fn decode(bytes: &[u8]) -> Result<Option<Metadata>, String> {
    let executable = EXECUTABLE.as_ref().map_err(Clone::clone)?;
    if let Some(row) = bytes.strip_prefix(executable.hash.as_slice()) {
        let [content, receiver, version] = executable.decode(row)?;
        let value = ExecutableRepresentationExport::from_cells([version, content, receiver])?;
        return crate::library_fact_values::project(&value).map(Some);
    }
    let head = RANGE_HEAD.as_ref().map_err(Clone::clone)?;
    let Some(row) = bytes.strip_prefix(head.hash.as_slice()) else {
        return Ok(None);
    };
    let [
        Value::Tuple(descriptor),
        file,
        header,
        manifest,
        Value::Text(package),
        payload,
        Value::Text(version),
    ] = head.decode(row)?
    else {
        return Err("invalid executable range header fields".into());
    };
    let header_digest = match header {
        Value::NoneValue => String::new(),
        Value::Some(values) => {
            let Ok([value]) = <[Value; 1]>::try_from(values) else {
                return Err("invalid executable header digest option".into());
            };
            digest_spelling(value)?
        }
        _ => return Err("invalid executable header digest field".into()),
    };
    let value = RangeHead {
        package,
        version,
        manifest_digest: digest_spelling(manifest)?,
        descriptor: ExecutableRepresentationExport::from_cells(
            descriptor
                .try_into()
                .map_err(|_| "invalid executable range descriptor")?,
        )?,
        header_digest,
        file_bytes: number(file)?,
        payload_offset: number(payload)?,
    };
    crate::library_fact_values::project(&value).map(Some)
}

/// Store the digest bytes without their textual encoding.
fn digest(spelling: &str) -> Result<Value, String> {
    let bytes = unhexlify(spelling)?;
    if bytes.len() != 32 || hexlify(&bytes) != spelling {
        return Err("invalid executable fact digest".into());
    }
    Ok(Value::Binary(bytes))
}

/// Recover a selected SHA-256 witness and check its domain.
fn digest_spelling(value: Value) -> Result<String, String> {
    match value {
        Value::Binary(bytes) if bytes.len() == 32 => Ok(hexlify(&bytes)),
        _ => Err("invalid executable fact digest bytes".into()),
    }
}

/// Encode a checked file coordinate without decimal spelling.
fn unsigned(value: u64) -> Value {
    Value::Integer(IntegerValue::Unsigned(u128::from(value)))
}

/// Interpret an exact unsigned field in the file coordinate domain.
fn number(value: Value) -> Result<u64, String> {
    match value {
        Value::Integer(IntegerValue::Unsigned(value)) => u64::try_from(value).map_err(|error| error.to_string()),
        _ => Err("invalid executable fact unsigned field".into()),
    }
}

/// Borrow the registered executable descriptor or range-header model without opening a record.
pub(crate) fn publication_model(family: RecordFamily) -> Result<Option<(&'static [u8], &'static Description)>, String> {
    let shape = match family {
        RecordFamily::ExecutableDescriptor => &*EXECUTABLE,
        RecordFamily::ExecutableRangeSet => &*RANGE_HEAD,
        _ => return Ok(None),
    };
    let shape = shape.as_ref().map_err(Clone::clone)?;
    Ok(Some((shape.selector, &shape.description)))
}

#[cfg(test)]
mod tests {
    use super::{
        ClassReceiverSectionExport, ExecutableRepresentationExport, RangeHead, encode_descriptor, encode_range_head,
    };

    /// Bounds and digest authorities round-trip through both formats.
    #[test]
    fn typed_library_executable_facts_preserve_sidecar_authority() -> Result<(), String> {
        let descriptor = ExecutableRepresentationExport {
            representation_version: 7,
            content_digest: "1b".repeat(32),
            receiver_section: Some(ClassReceiverSectionExport {
                offset: 2048,
                declaration_digest: "2b".repeat(32),
                receiver_digest: "3b".repeat(32),
            }),
        };
        let head = RangeHead {
            package: "prices".into(),
            version: "0.1.0".into(),
            manifest_digest: "4b".repeat(32),
            descriptor,
            header_digest: String::new(),
            file_bytes: 4096,
            payload_offset: 256,
        };
        let cases = [
            (
                "executable-descriptor",
                crate::library_fact_values::encode(&head.descriptor)?,
                encode_descriptor(&head.descriptor)?,
            ),
            (
                "executable-range-set",
                crate::library_fact_values::encode(&head)?,
                encode_range_head(&head)?,
            ),
        ];
        for (family, prior, typed) in cases {
            let restored = crate::library_fact_values::read_value(&typed)?;
            assert_eq!(crate::library_fact_values::canonical_bytes(&restored)?, prior);
            println!("{family} logical bytes {} -> {}", prior.len(), typed.len());
        }
        Ok(())
    }
}

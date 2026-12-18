//! The graph's leading Crumb row: its layout and schema versions and the package origins its records name.

use std::io::Read;

use super::super::{GRAPH_ARTIFACT_VERSION, GraphArtifactError, PackageOrigin};
use super::{Budget, MAX_PAYLOAD_BYTES, Value, columns::Cursor, decode_directory, encode_directory};

const MAGIC: &[u8] = b"CRMB\x01\x01\x00";
const ORIGINS: (&[u8], &str) = (b"cgorig\0", "incan.codegraph.package-origins/1");
const ORIGIN_FIELDS: &[(&[u8], &str, &str)] = &[
    (b"layout", "graph_layout_version", "u32"),
    (b"origin", "package_origins", "list<tuple<string,list<string>>>"),
    (b"schema", "graph_schema_version", "u32"),
];
/// Encode the independently readable package origins of one graph.
pub(in crate::artifact) fn encode_origins(
    origins: impl IntoIterator<Item = PackageOrigin>,
) -> Result<Vec<u8>, GraphArtifactError> {
    let rows = origins.into_iter().map(|(library, module)| {
        Value::Tuple(vec![
            Value::Text(library),
            Value::List(module.into_iter().map(Value::Text).collect()),
        ])
    });
    encode_directory(
        ORIGINS.0,
        ORIGINS.1,
        ORIGIN_FIELDS,
        vec![
            unsigned(u64::from(GRAPH_ARTIFACT_VERSION)),
            Value::List(rows.collect()),
            unsigned(u64::from(crate::CODEGRAPH_SCHEMA_VERSION)),
        ],
    )
    .ok_or_else(|| invalid("cannot encode package origins"))
}

/// Read the package origins row without inspecting a record: the origins, the row's length and the graph's layout
/// version, the current one or the earlier one a published Loaf may still carry.
pub(in crate::artifact) fn decode_origins(
    bytes: &[u8],
) -> Result<(Vec<PackageOrigin>, usize, u32), GraphArtifactError> {
    if let Some([version, 0, 0, 0]) = bytes.get(..4) {
        return Err(GraphArtifactError::Version(u32::from(*version)));
    }
    let (fields, consumed) =
        decode_directory(bytes, ORIGINS.0, ORIGINS.1, ORIGIN_FIELDS).map_err(GraphArtifactError::Malformed)?;
    let Ok([version, Value::List(origins), schema]) = <[_; 3]>::try_from(fields) else {
        return Err(invalid("invalid package origins"));
    };
    let version = u32::try_from(number(version)?).map_err(|_| invalid("invalid graph version"))?;
    if version != GRAPH_ARTIFACT_VERSION && version != super::LEGACY_GRAPH_VERSION {
        return Err(GraphArtifactError::Version(version));
    }
    if number(schema)? != u64::from(crate::CODEGRAPH_SCHEMA_VERSION) {
        return Err(invalid("unsupported graph wire schema"));
    }
    let origins = origins
        .into_iter()
        .map(|row| {
            let Value::Tuple(fields) = row else {
                return Err(invalid("invalid package origin"));
            };
            let Ok([Value::Text(library), Value::List(module)]) = <[_; 2]>::try_from(fields) else {
                return Err(invalid("invalid package origin fields"));
            };
            Ok((library, module.into_iter().map(text).collect::<Result<_, _>>()?))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if origins.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(invalid("package origins are duplicated or unordered"));
    }
    Ok((origins, consumed, version))
}

/// Read exactly one bounded Crumb row envelope from a file, using the Crumb length grammar.
pub(in crate::artifact) fn read_first_row(mut source: impl Read) -> Result<Vec<u8>, GraphArtifactError> {
    let mut prefix = [0; 7];
    source
        .read_exact(&mut prefix)
        .map_err(|error| invalid(&error.to_string()))?;
    if prefix[..4] != MAGIC[..4] {
        return Err(GraphArtifactError::Version(u32::from_le_bytes(
            prefix[..4].try_into().map_err(|_| invalid("invalid graph prefix"))?,
        )));
    }
    if prefix != MAGIC {
        return Err(invalid("invalid Crumb graph envelope"));
    }
    let mut bytes = prefix.to_vec();
    for _ in 0..10 {
        let mut octet = [0];
        source
            .read_exact(&mut octet)
            .map_err(|error| invalid(&error.to_string()))?;
        bytes.push(octet[0]);
        if octet[0] < 128 {
            let mut cursor = Cursor::new(&bytes[MAGIC.len()..]);
            let mut budget = Budget::new(64, 16, 1);
            let length = cursor.length(&mut budget).map_err(invalid)?;
            if length > MAX_PAYLOAD_BYTES {
                return Err(invalid("graph row exceeds its byte limit"));
            }
            let start = bytes.len();
            bytes.resize(start + length, 0);
            source
                .read_exact(&mut bytes[start..])
                .map_err(|error| invalid(&error.to_string()))?;
            return Ok(bytes);
        }
    }
    Err(invalid("invalid Crumb envelope length"))
}

/// Put an unsigned directory field in the Crumb integer carrier.
fn unsigned(value: u64) -> Value {
    Value::Integer(false, u128::from(value))
}

/// Take one u64 already admitted under the directory's declared field type.
fn number(value: Value) -> Result<u64, GraphArtifactError> {
    match value {
        Value::Integer(false, value) => u64::try_from(value).map_err(|_| invalid("out of range graph number")),
        _ => Err(invalid("invalid graph number")),
    }
}

/// Take a text value already admitted under the directory's declared field type.
fn text(value: Value) -> Result<String, GraphArtifactError> {
    match value {
        Value::Text(value) => Ok(value),
        _ => Err(invalid("invalid graph text")),
    }
}

/// Describe the directory component that made the entire artifact unreadable.
fn invalid(reason: &str) -> GraphArtifactError {
    GraphArtifactError::Malformed(reason.into())
}

//! Bounded private graph controls. Published graph records keep their separate JSONL representation.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;

use incan_crumb_codec::crumb::{
    columns::Budget,
    hash::{Field, Value},
    row_write,
    rows::{Record, Rows, admit},
};
use sha2::{Digest, Sha256};

use super::GraphArtifactError;

const PROJECTION: (&[u8], &str) = (b"cgproj\0", "incan.codegraph.projection/1");
const ORIGINS: (&[u8], &str) = (b"cgborg\0", "incan.codegraph.batch-origins/1");

/// One graph's typed origin response, or its explicitly reported incompatible layout.
#[derive(Debug, PartialEq, Eq)]
pub struct GraphOriginReply {
    /// The exact path requested by the caller.
    pub graph: String,
    /// Only a layout incompatibility may authorize archive refresh.
    pub incompatible_version: Option<u32>,
    /// Compiler-resolved package names and module segments; empty for an incompatible graph.
    pub origins: Vec<(String, Vec<String>)>,
}

/// Encode field selectors directly from the typed request, without a textual intermediate.
#[cfg(test)]
pub(super) fn encode_graph_projection(fields: &BTreeMap<String, Vec<String>>) -> Result<Vec<u8>, GraphArtifactError> {
    encode(
        PROJECTION,
        "kinds",
        "list<tuple<string,list<string>>>",
        Value::List(
            fields
                .iter()
                .map(|(kind, fields)| Value::Tuple(vec![Value::Text(kind.clone()), strings(fields)]))
                .collect(),
        ),
    )
}

/// Read one current request within the Crumb payload bound plus its maximum framing overhead. The read limit also
/// holds if the file grows after it is opened; a large or malformed request never triggers an unbounded allocation.
pub fn read_graph_projection(path: &Path) -> Result<BTreeMap<String, Vec<String>>, GraphArtifactError> {
    const MAXIMUM: u64 = 67_108_864 + 17;
    let mut bytes = Vec::new();
    let cannot_read =
        |error| GraphArtifactError::Malformed(format!("cannot read graph projection {}: {error}", path.display()));
    let mut source = std::fs::File::open(path).map_err(&cannot_read)?.take(MAXIMUM + 1);
    source.read_to_end(&mut bytes).map_err(cannot_read)?;
    if u64::try_from(bytes.len()).map_err(|_| malformed())? > MAXIMUM {
        return Err(malformed());
    }
    decode_graph_projection(&bytes)
}

/// Admit the sole current request and refuse duplicate kinds rather than silently replacing selectors.
pub fn decode_graph_projection(data: &[u8]) -> Result<BTreeMap<String, Vec<String>>, GraphArtifactError> {
    let mut fields = BTreeMap::new();
    for row in list(decode(PROJECTION, "kinds", "list<tuple<string,list<string>>>", data)?)? {
        let [kind, selected] = tuple(row)?;
        let kind = text(kind)?;
        if fields
            .insert(kind, list(selected)?.into_iter().map(text).collect::<Result<_, _>>()?)
            .is_some()
        {
            return Err(malformed());
        }
    }
    Ok(fields)
}

/// Encode one complete batch after every graph has been read successfully or explicitly classified incompatible.
pub fn encode_graph_origins(replies: Vec<GraphOriginReply>) -> Result<Vec<u8>, GraphArtifactError> {
    let mut seen = BTreeSet::new();
    let rows = replies
        .into_iter()
        .map(|reply| {
            if !seen.insert(reply.graph.clone()) || (reply.incompatible_version.is_some() && !reply.origins.is_empty())
            {
                return Err(malformed());
            }
            Ok(Value::Tuple(vec![
                Value::Text(reply.graph),
                reply.incompatible_version.map_or(Value::Absent, |version| {
                    Value::Some(Box::new(Value::Integer(false, u128::from(version))))
                }),
                Value::List(
                    reply
                        .origins
                        .into_iter()
                        .map(|(library, path)| {
                            Value::Tuple(vec![
                                Value::Text(library),
                                Value::List(path.into_iter().map(Value::Text).collect()),
                            ])
                        })
                        .collect(),
                ),
            ]))
        })
        .collect::<Result<_, _>>()?;
    encode(
        ORIGINS,
        "graphs",
        "list<tuple<string,option<u32>,list<tuple<string,list<string>>>>>",
        Value::List(rows),
    )
}

/// Decode exactly the current batch envelope; malformed content is never an empty successful answer.
#[cfg(test)]
pub(super) fn decode_graph_origins(data: &[u8]) -> Result<Vec<GraphOriginReply>, GraphArtifactError> {
    let mut seen = BTreeSet::new();
    list(decode(
        ORIGINS,
        "graphs",
        "list<tuple<string,option<u32>,list<tuple<string,list<string>>>>>",
        data,
    )?)?
    .into_iter()
    .map(|row| {
        let [graph, version, origins] = tuple(row)?;
        let graph = text(graph)?;
        if !seen.insert(graph.clone()) {
            return Err(malformed());
        }
        let incompatible_version = match version {
            Value::Absent => None,
            Value::Some(version) => match *version {
                Value::Integer(false, version) => Some(u32::try_from(version).map_err(|_| malformed())?),
                _ => return Err(malformed()),
            },
            _ => return Err(malformed()),
        };
        let origins = list(origins)?
            .into_iter()
            .map(|origin| {
                let [library, path] = tuple(origin)?;
                Ok((
                    text(library)?,
                    list(path)?.into_iter().map(text).collect::<Result<_, _>>()?,
                ))
            })
            .collect::<Result<Vec<_>, GraphArtifactError>>()?;
        if incompatible_version.is_some() && !origins.is_empty() {
            return Err(malformed());
        }
        Ok(GraphOriginReply {
            graph,
            incompatible_version,
            origins,
        })
    })
    .collect()
}

/// Match StoreRow's field identity derivation; fields are addressed by their digest, never sent as name/value cells.
fn identity(name: &str) -> [u8; 6] {
    let hash = Sha256::digest(name);
    [hash[0], hash[1], hash[2], hash[3], hash[4], hash[5]]
}

/// Write a reference to the sole declared control model, so peers must supply the exact current descriptor.
fn encode(model: (&[u8], &str), name: &str, storage: &str, value: Value) -> Result<Vec<u8>, GraphArtifactError> {
    let field = identity(name);
    let schema = admit(
        super::crumb::description(model.0, model.1, &[(&field, name, storage)]),
        false,
        &[],
        &mut Budget::new(268_435_456, 1_048_576, 128),
    )
    .map_err(|_| malformed())?;
    let bytes = row_write::write_rows(&Rows {
        dictionary: vec![schema].into(),
        records: vec![Record {
            slot: 0,
            read_allowance: None,
            value: Value::Record(vec![Field {
                identity: field.to_vec(),
                canonical: true,
                absent: 'r',
                value,
            }]),
            origin: 0,
            length: 0,
        }],
        sealed: false,
        consumed: 0,
    })
    .ok_or_else(malformed)?;
    if bytes.len() > 67_108_864 + 17 {
        return Err(malformed());
    }
    Ok(bytes)
}

/// Require one complete envelope and one field, including refusal of trailing bytes.
fn decode(model: (&[u8], &str), name: &str, storage: &str, data: &[u8]) -> Result<Value, GraphArtifactError> {
    let (fields, consumed) =
        super::crumb::decode_directory(data, model.0, model.1, &[(&identity(name), name, storage)])
            .map_err(GraphArtifactError::Malformed)?;
    let [value] = <[_; 1]>::try_from(fields).map_err(|_| malformed())?;
    if consumed != data.len() {
        return Err(malformed());
    }
    Ok(value)
}

/// Allocate the carrier once for each owned string list crossing this boundary.
#[cfg(test)]
fn strings(values: &[String]) -> Value {
    Value::List(values.iter().cloned().map(Value::Text).collect())
}

/// Extract an admitted list without coercing another Crumb value.
fn list(value: Value) -> Result<Vec<Value>, GraphArtifactError> {
    match value {
        Value::List(values) => Ok(values),
        _ => Err(malformed()),
    }
}

/// Verify tuple arity before exposing its independently typed fields.
fn tuple<const N: usize>(value: Value) -> Result<[Value; N], GraphArtifactError> {
    match value {
        Value::Tuple(values) => values.try_into().map_err(|_| malformed()),
        _ => Err(malformed()),
    }
}

/// Extract an admitted string without textual decoding fallbacks.
fn text(value: Value) -> Result<String, GraphArtifactError> {
    match value {
        Value::Text(value) => Ok(value),
        _ => Err(malformed()),
    }
}

/// Name current-form corruption without attempting another representation.
fn malformed() -> GraphArtifactError {
    GraphArtifactError::Malformed("invalid private graph control".into())
}

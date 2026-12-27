//! Typed source-index records, carried beside the existing executable declaration projection.

use std::collections::BTreeMap;
use std::sync::Arc;

use incan_crumb_codec::crumb::columns::Budget;
use incan_crumb_codec::crumb::hash::{Field, Value};
use incan_crumb_codec::crumb::row_write::write_rows;
use incan_crumb_codec::crumb::rows::{Meta, ReadInputs, Record, Rows, admit, read_rows};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::source_locations::{PublishedCharacter, PublishedFile, PublishedSource};
use super::{ExecutableRepresentationError, malformed};
use crate::native_positions::{AnchorPoint, Elision, NativePositionMap, ScalarCoordinate, SourceCoordinate};

const KEY: &[u8] = b"exsrc_\0";
const MODEL: &str = "compiler.library.published-source/1";
const FIELDS: [(&[u8], &str, &str); 7] = [
    (b"path__", "file", "string"),
    (b"starts", "authored_starts", "list<i64>"),
    (b"end___", "authored_end", "u64"),
    (
        b"elides",
        "projection_anchors",
        "list<tuple<u64,u64,i64,i64,i64,i64,i64,i64,i64,i64,i64,i64,i64,i64,i64,i64,i64,i64>>",
    ),
    (b"nlines", "native_starts", "list<u64>"),
    (b"chars_", "characters", "list<tuple<u64,u8>>"),
    (b"nend__", "native_end", "u64"),
];

/// A borrowed typed envelope occupies the existing declaration trailer without projecting its fields generically.
pub(super) struct Encoded<'a>(pub(super) &'a [u8]);

impl Serialize for Encoded<'_> {
    /// Copy the already encoded file index once into each independently addressable declaration fragment.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(self.0)
    }
}

/// The selected trailer owns only its encoded typed row until domain admission.
pub(super) struct EncodedSource(pub(super) Vec<u8>);

impl<'de> Deserialize<'de> for EncodedSource {
    /// Refuse the former generic source layout; only a byte envelope can carry this model.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Bytes;
        impl<'de> serde::de::Visitor<'de> for Bytes {
            type Value = EncodedSource;

            /// Describe the only accepted trailer carrier.
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a typed published-source Crumb envelope")
            }

            /// Move the selected envelope into its domain reader.
            fn visit_byte_buf<E: serde::de::Error>(self, bytes: Vec<u8>) -> Result<Self::Value, E> {
                Ok(EncodedSource(bytes))
            }
        }
        deserializer.deserialize_byte_buf(Bytes)
    }
}

/// Bound one source record by the same allowance as an executable fragment, independently of store history.
fn budget() -> Budget {
    Budget::new(1_073_741_824, 16_777_216, 512)
}

/// Declare field identities and storage types in the schema; record content contains neither names nor metadata.
fn description() -> Meta {
    let text = |value: &str| Meta::Text(value.to_owned());
    let fields = FIELDS
        .iter()
        .map(|(identity, name, storage)| {
            Meta::Map(vec![
                ("id".into(), Meta::Binary(identity.to_vec())),
                ("name".into(), text(name)),
                ("type".into(), text(storage)),
                ("canonical".into(), Meta::Boolean(false)),
                ("absent".into(), text("required")),
                ("properties".into(), Meta::Map(Vec::new())),
            ])
        })
        .collect();
    Meta::Map(vec![
        ("kind".into(), text("Record")),
        ("nominal".into(), Meta::Binary(KEY.to_vec())),
        ("path".into(), text(MODEL)),
        ("properties".into(), Meta::Map(Vec::new())),
        ("fields".into(), Meta::List(fields)),
    ])
}

/// Encode a checked signed coordinate in the typed i64 domain.
fn integer(value: i64) -> Value {
    Value::Integer(value < 0, u128::from(value.unsigned_abs()))
}

/// Encode an offset without a narrowing conversion.
fn offset(value: usize) -> Value {
    Value::Integer(false, incan_crumb_codec::crumb::wide_count(value))
}

/// Store one file's coordinates, encoding it once before its independently selected declarations borrow the bytes.
pub(super) fn encode(source: &PublishedSource) -> Result<Vec<u8>, ExecutableRepresentationError> {
    let index = &source.index;
    let elisions = index
        .positions
        .elisions
        .iter()
        .map(|elision| {
            let mut values = vec![offset(elision.bytes.start), offset(elision.bytes.end)];
            for point in [
                elision.authored_start,
                elision.authored_end,
                elision.native_start,
                elision.native_end,
            ] {
                values.extend(
                    [
                        point.bytes.line,
                        point.bytes.column,
                        point.scalars.line,
                        point.scalars.column,
                    ]
                    .map(integer),
                );
            }
            Value::Tuple(values)
        })
        .collect();
    let values = [
        Value::Text(source.file.clone()),
        Value::List(index.starts.iter().copied().map(integer).collect()),
        offset(index.end),
        Value::List(elisions),
        Value::List(index.native_starts.iter().copied().map(offset).collect()),
        Value::List(
            index
                .characters
                .iter()
                .map(|character| {
                    Value::Tuple(vec![
                        offset(character.offset),
                        Value::Integer(false, u128::from(character.width)),
                    ])
                })
                .collect(),
        ),
        offset(index.native_end),
    ];
    let fields = FIELDS
        .iter()
        .zip(values)
        .map(|((identity, _, _), value)| Field {
            identity: identity.to_vec(),
            canonical: false,
            absent: 'r',
            value,
        })
        .collect();
    let shape = admit(description(), true, &[], &mut budget()).map_err(malformed)?;
    write_rows(&Rows {
        dictionary: Arc::from([shape]),
        records: vec![Record {
            slot: 0,
            value: Value::Record(fields),
            read_allowance: None,
            origin: 0,
            length: 0,
        }],
        sealed: false,
        consumed: 0,
    })
    .ok_or_else(|| malformed("cannot encode typed published source"))
}

/// Read a typed list by value, transferring its entries without copying their payloads.
fn list(value: Value) -> Result<Vec<Value>, ExecutableRepresentationError> {
    match value {
        Value::List(values) => Ok(values),
        _ => Err(malformed("expected published source list")),
    }
}

/// Read a schema-checked integer without coercion or truncation.
fn number(value: Value) -> Result<i64, ExecutableRepresentationError> {
    match value {
        Value::Integer(false, magnitude) => i64::try_from(magnitude).map_err(|_| malformed("source integer overflow")),
        Value::Integer(true, magnitude) => i128::try_from(magnitude)
            .ok()
            .and_then(|value| i64::try_from(-value).ok())
            .ok_or_else(|| malformed("source integer overflow")),
        _ => Err(malformed("expected published source integer")),
    }
}

/// Read an admitted byte offset in the host's address range.
fn extent(value: Value) -> Result<usize, ExecutableRepresentationError> {
    let Value::Integer(false, value) = value else {
        return Err(malformed("expected published source offset"));
    };
    usize::try_from(value).map_err(|_| malformed("source offset overflow"))
}

/// Transfer exactly one field identified by the model, independent of stored declaration order.
fn take(fields: &mut BTreeMap<Vec<u8>, Value>, identity: &[u8]) -> Result<Value, ExecutableRepresentationError> {
    fields
        .remove(identity)
        .ok_or_else(|| malformed("missing typed published source field"))
}

/// Restore the exact typed model and its coordinate facts. No old-layout or generic source reader is retained.
pub(super) fn decode(encoded: &[u8]) -> Result<PublishedSource, ExecutableRepresentationError> {
    let expected = admit(description(), true, &[], &mut budget()).map_err(malformed)?;
    let rows = read_rows(
        encoded,
        &ReadInputs {
            supplied: &[],
            encoded_descriptions: None,
            kinds: &[],
            require_sealed: false,
            exact: true,
        },
        None,
        &mut budget(),
    )
    .map_err(|error| malformed(format!("invalid typed published source: {error:?}")))?;
    if rows.dictionary.len() != 1
        || rows.records.len() != 1
        || rows.dictionary[0].digest != expected.digest
        || rows.dictionary[0].key != expected.key
    {
        return Err(malformed("unexpected published source model"));
    }
    let Value::Record(fields) = rows
        .records
        .into_iter()
        .next()
        .ok_or_else(|| malformed("missing source row"))?
        .value
    else {
        return Err(malformed("expected published source record"));
    };
    let mut fields: BTreeMap<_, _> = fields.into_iter().map(|field| (field.identity, field.value)).collect();
    let Value::Text(file) = take(&mut fields, b"path__")? else {
        return Err(malformed("expected source path"));
    };
    let starts = list(take(&mut fields, b"starts")?)?
        .into_iter()
        .map(number)
        .collect::<Result<Vec<_>, _>>()?;
    let end = extent(take(&mut fields, b"end___")?)?;
    let positions = NativePositionMap {
        elisions: list(take(&mut fields, b"elides")?)?
            .into_iter()
            .map(read_elision)
            .collect::<Result<_, _>>()?,
    };
    let native_starts = list(take(&mut fields, b"nlines")?)?
        .into_iter()
        .map(extent)
        .collect::<Result<_, _>>()?;
    let characters = list(take(&mut fields, b"chars_")?)?
        .into_iter()
        .map(|value| {
            let Value::Tuple(values) = value else {
                return Err(malformed("expected source character"));
            };
            let [position, width]: [Value; 2] = values.try_into().map_err(|_| malformed("invalid source character"))?;
            Ok(PublishedCharacter {
                offset: extent(position)?,
                width: u8::try_from(extent(width)?).map_err(|_| malformed("invalid character width"))?,
            })
        })
        .collect::<Result<_, _>>()?;
    let native_end = extent(take(&mut fields, b"nend__")?)?;
    let source = PublishedSource {
        file,
        index: Arc::new(PublishedFile {
            starts: starts.into(),
            end,
            positions,
            native_starts,
            characters,
            native_end,
        }),
    };
    source.validate()?;
    Ok(source)
}

/// Restore one elision's offset range and four byte/scalar anchor pairs from its fixed typed tuple.
fn read_elision(value: Value) -> Result<Elision, ExecutableRepresentationError> {
    let Value::Tuple(values) = value else {
        return Err(malformed("expected source elision"));
    };
    let [start, end, a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p]: [Value; 18] =
        values.try_into().map_err(|_| malformed("invalid source elision"))?;
    let point = |line, column, scalar_line, scalar_column| -> Result<AnchorPoint, ExecutableRepresentationError> {
        Ok(AnchorPoint {
            bytes: SourceCoordinate {
                line: number(line)?,
                column: number(column)?,
            },
            scalars: ScalarCoordinate {
                line: number(scalar_line)?,
                column: number(scalar_column)?,
            },
        })
    };
    Ok(Elision {
        bytes: extent(start)?..extent(end)?,
        authored_start: point(a, b, c, d)?,
        authored_end: point(e, f, g, h)?,
        native_start: point(i, j, k, l)?,
        native_end: point(m, n, o, p)?,
    })
}

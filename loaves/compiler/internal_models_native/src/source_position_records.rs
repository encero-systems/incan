//! Typed source positions retained beside a Loaf's native code.

use std::sync::LazyLock;

use incan_semantics_core::native_positions::{NativePositionMap, SourceCoordinate};
use internal_models_bindings::{Description, IntegerValue, Value, crumb_message, description_hash};
use serde::Deserialize;

use crate::crumb_rows::{ModelField, model_description, operation_budget, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};

const SELECTOR: &[u8] = b"libpos\0";
const FILE: &[u8] = b"file__";
const ELISIONS: &[u8] = b"elided";

static DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    model_description(
        SELECTOR,
        "compiler.library.source-position/1",
        &[
            ModelField::new(
                ELISIONS,
                "elisions",
                "list<tuple<tuple<u64,u64>,tuple<u64,u64>,tuple<u64,u64>,tuple<u64,u64>,tuple<u64,u64>>>",
            ),
            ModelField::new(FILE, "file", "string"),
        ],
    )
});

static SCHEMA: LazyLock<Result<Vec<u8>, String>> = LazyLock::new(|| {
    description_hash(&DESCRIPTION.metadata, &mut operation_budget(0)?, false)
        .map(|hash| hash.digest)
        .map_err(|error| crumb_message(&error))
});

/// Return the schema and selector the fact archive uses to admit the typed position rows.
pub fn source_position_schema() -> Result<(&'static [u8], &'static [u8]), String> {
    SCHEMA
        .as_ref()
        .map(|hash| (hash.as_slice(), SELECTOR))
        .map_err(Clone::clone)
}

/// Encode authored elisions as a byte extent followed by its authored and native endpoint pairs.
pub fn encode(file: &str, map: &NativePositionMap) -> Result<Vec<u8>, String> {
    let (schema, selector) = source_position_schema()?;
    let elisions = map
        .elided_ranges()
        .zip(map.anchors())
        .map(|(range, anchors)| {
            let mut fields = Vec::with_capacity(5);
            let start = u64::try_from(range.start).map_err(|error| error.to_string())?;
            let end = u64::try_from(range.end).map_err(|error| error.to_string())?;
            fields.push(pair(u128::from(start), u128::from(end)));
            for coordinate in anchors {
                fields.push(pair(
                    u128::try_from(coordinate.line).map_err(|error| error.to_string())?,
                    u128::try_from(coordinate.column).map_err(|error| error.to_string())?,
                ));
            }
            Ok(Value::Tuple(fields))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut output = schema.to_vec();
    output.extend(encode_graph_row(
        selector,
        &DESCRIPTION,
        vec![
            required_value(ELISIONS, Value::List(elisions)),
            required_value(FILE, Value::Text(file.to_owned())),
        ],
    )?);
    Ok(output)
}

/// Read the selected position row's file and four anchors per elision.
/// The archive admits the exact predecessor format for installed Loaves written before typed rows.
pub fn runtime_anchors(data: &[u8]) -> Result<(String, Vec<[SourceCoordinate; 4]>), String> {
    let (schema, selector) = source_position_schema()?;
    let Some(row) = data.strip_prefix(schema) else {
        return legacy_anchors(data);
    };
    let values = decode_graph_row(row, selector, &DESCRIPTION, 2)?
        .into_iter()
        .map(|field| field.value)
        .collect::<Vec<_>>();
    let Ok([Value::List(elisions), Value::Text(file)]) = <[Value; 2]>::try_from(values) else {
        return Err("invalid source position fields".into());
    };
    let mut previous_end = 0;
    let mut anchors = Vec::with_capacity(elisions.len());
    for elision in elisions {
        let Value::Tuple(fields) = elision else {
            return Err("invalid source elision field".into());
        };
        let Ok([bytes, authored_start, authored_end, native_start, native_end]) = <[Value; 5]>::try_from(fields) else {
            return Err("invalid source elision width".into());
        };
        let (start, end) = unsigned_pair(bytes)?;
        if start < previous_end || end <= start {
            return Err("invalid source elision extent".into());
        }
        previous_end = end;
        let points = [
            coordinate(authored_start)?,
            coordinate(authored_end)?,
            coordinate(native_start)?,
            coordinate(native_end)?,
        ];
        if points[0] >= points[1] || points[2] > points[3] {
            return Err("invalid source elision endpoints".into());
        }
        anchors.push(points);
    }
    Ok((file, anchors))
}

/// Read the already authenticated legacy fact-value row under its exact model description.
fn legacy_anchors(data: &[u8]) -> Result<(String, Vec<[SourceCoordinate; 4]>), String> {
    #[derive(Deserialize)]
    struct PositionRecord {
        file: String,
        positions: NativePositionMap,
    }
    let record: PositionRecord = crate::library_fact_values::decode(data)?;
    Ok((record.file, record.positions.anchors().collect()))
}

/// Write either the start and end of an extent or a line and column as an ordered unsigned pair.
fn pair(first: u128, second: u128) -> Value {
    Value::Tuple(vec![
        Value::Integer(IntegerValue::Unsigned(first)),
        Value::Integer(IntegerValue::Unsigned(second)),
    ])
}

/// Decode a pair of required unsigned fields.
fn unsigned_pair(value: Value) -> Result<(u128, u128), String> {
    let Value::Tuple(items) = value else {
        return Err("invalid source position pair".into());
    };
    let Ok(
        [
            Value::Integer(IntegerValue::Unsigned(first)),
            Value::Integer(IntegerValue::Unsigned(second)),
        ],
    ) = <[Value; 2]>::try_from(items)
    else {
        return Err("invalid source position pair items".into());
    };
    Ok((first, second))
}

/// Restore one scalar coordinate inside the domain accepted by native position translation.
fn coordinate(value: Value) -> Result<SourceCoordinate, String> {
    let (line, column) = unsigned_pair(value)?;
    if line == 0 || column == 0 {
        return Err("source coordinates are one-based".into());
    }
    Ok(SourceCoordinate {
        line: i64::try_from(line).map_err(|error| error.to_string())?,
        column: i64::try_from(column).map_err(|error| error.to_string())?,
    })
}

#[cfg(test)]
mod tests {
    use serde::Serialize;

    use super::{NativePositionMap, encode, runtime_anchors};

    /// A current launcher reads both generations with the same retained terminal coordinates.
    #[test]
    fn published_position_rows_match_their_predecessor() -> Result<(), String> {
        #[derive(Serialize)]
        struct Legacy<'a> {
            file: &'a str,
            positions: &'a NativePositionMap,
        }
        let source = "# authored comment\n\npub def age() -> int:\n    return 17\n";
        let map = NativePositionMap::from_checked_source(source, [], std::iter::once(0..20))?;
        let file = "src/lib.incn";
        let old = crate::library_fact_values::encode(&Legacy { file, positions: &map })?;
        let typed = encode(file, &map)?;
        let anchors = map.anchors().collect::<Vec<_>>();
        assert_eq!(runtime_anchors(&old)?, (file.to_string(), anchors.clone()));
        assert_eq!(runtime_anchors(&typed)?, (file.to_string(), anchors));
        println!("source position logical bytes {} -> {}", old.len(), typed.len());
        Ok(())
    }
}

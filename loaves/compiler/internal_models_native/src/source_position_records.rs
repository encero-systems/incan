//! Typed source positions retained beside a Loaf's native code.

use std::sync::LazyLock;

use incan_semantics_core::native_positions::{AnchorPoint, NativePositionMap, ScalarCoordinate, SourceCoordinate};
use internal_models_bindings::{Description, IntegerValue, Value, crumb_message, description_hash};

use crate::crumb_rows::{ModelField, model_description, operation_budget, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};

const SELECTOR: &[u8] = b"libpos\0";
const FILE: &[u8] = b"file__";
const ELISIONS: &[u8] = b"elided";

static DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    model_description(
        SELECTOR,
        // 2: each anchor holds its line, its byte column and its character column; 1 held characters only.
        "compiler.library.source-position/2",
        &[
            ModelField::new(
                ELISIONS,
                "elisions",
                "list<tuple<tuple<u64,u64>,tuple<u64,u64,u64>,tuple<u64,u64,u64>,tuple<u64,u64,u64>,tuple<u64,u64,u64>>>",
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

/// Encode authored elisions as a byte extent followed by its authored and native endpoints, each as its line, its byte
/// column and its character column.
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
            for point in anchors {
                fields.push(endpoint(point)?);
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

/// Read the selected position row's file and four anchors per elision. A record of another schema is refused: the
/// records are read only by the toolchain that wrote them, since a toolchain refuses Loaves another compiler produced.
pub fn runtime_anchors(data: &[u8]) -> Result<(String, Vec<[AnchorPoint; 4]>), String> {
    let (schema, selector) = source_position_schema()?;
    let row = data
        .strip_prefix(schema)
        .ok_or("source position record is not a compiler.library.source-position/2 record")?;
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
            anchor_point(authored_start)?,
            anchor_point(authored_end)?,
            anchor_point(native_start)?,
            anchor_point(native_end)?,
        ];
        if points[0] >= points[1] || points[2] > points[3] {
            return Err("invalid source elision endpoints".into());
        }
        anchors.push(points);
    }
    Ok((file, anchors))
}

/// Write the start and end of an extent as an ordered unsigned pair.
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

/// Write one anchor as its line, byte column and character column.
fn endpoint(point: AnchorPoint) -> Result<Value, String> {
    let number = |value: i64| {
        u128::try_from(value)
            .map(|value| Value::Integer(IntegerValue::Unsigned(value)))
            .map_err(|error| error.to_string())
    };
    if point.bytes.line != point.scalars.line {
        return Err("a source anchor's byte and character positions name different lines".into());
    }
    Ok(Value::Tuple(vec![
        number(point.bytes.line)?,
        number(point.bytes.column)?,
        number(point.scalars.column)?,
    ]))
}

/// Restore one anchor inside the domain accepted by native position translation: one-based, and no more characters
/// than bytes before it.
fn anchor_point(value: Value) -> Result<AnchorPoint, String> {
    let Value::Tuple(items) = value else {
        return Err("invalid source anchor".into());
    };
    let mut numbers = items.into_iter().map(|item| match item {
        Value::Integer(IntegerValue::Unsigned(number)) => i64::try_from(number).map_err(|error| error.to_string()),
        _ => Err("invalid source anchor item".to_string()),
    });
    let (Some(line), Some(bytes), Some(scalars), None) =
        (numbers.next(), numbers.next(), numbers.next(), numbers.next())
    else {
        return Err("invalid source anchor width".into());
    };
    let (line, bytes, scalars) = (line?, bytes?, scalars?);
    if line == 0 || bytes == 0 || scalars == 0 {
        return Err("source coordinates are one-based".into());
    }
    if scalars > bytes {
        return Err("a source anchor counts more characters than bytes".into());
    }
    Ok(AnchorPoint {
        bytes: SourceCoordinate { line, column: bytes },
        scalars: ScalarCoordinate { line, column: scalars },
    })
}

/// Borrow the registered current root and its exact description for publication field-index admission.
pub(crate) fn publication_model() -> Result<(&'static [u8], &'static Description), String> {
    Ok((SELECTOR, &DESCRIPTION))
}

#[cfg(test)]
mod tests {
    use super::{NativePositionMap, encode, runtime_anchors};

    /// A record keeps each anchor's byte and character columns, also after characters of several bytes, and a record
    /// of another schema is refused.
    #[test]
    fn published_position_rows_keep_both_columns() -> Result<(), String> {
        let source = "# authored comment\n\npub def age() -> str:\n    return \"日本\" # 語\n";
        let comment = source.find(" # 語").ok_or("comment")?;
        let map = NativePositionMap::from_checked_source(source, [], [0..20, comment..comment + " # 語".len()])?;
        let file = "src/lib.incn";
        let typed = encode(file, &map)?;
        let anchors = map.anchors().collect::<Vec<_>>();
        let last = anchors.last().ok_or("no anchor")?;
        assert_eq!((last[0].bytes.column, last[0].scalars.column), (20, 16));
        assert_eq!(runtime_anchors(&typed)?, (file.to_string(), anchors));
        assert!(runtime_anchors(&typed[1..]).is_err());
        Ok(())
    }
}

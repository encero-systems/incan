//! The typed Crumb representation of match dispatch evidence.

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use super::super::GraphArtifactError;
use super::{Value, decode_directory, encode_directory};
use crate::{CodegraphMatchPattern, CodegraphProvenance, CodegraphSourceSpan};

const SELECTOR: &[u8] = b"cgmtcv\0";
const MODEL: &str = "incan.codegraph.match-dispatch/1";
const FIELDS: &[(&[u8], &str, &str)] = &[
    (b"degrad", "degraded", "boolean"),
    (b"domain", "domain", "option<string>"),
    (b"module", "module_id", "string"),
    (b"owner_", "owner_id", "option<string>"),
    (
        b"patrns",
        "patterns",
        "list<tuple<tuple<string,u64,u64,u64,u64,u64,u64>,option<string>,boolean,boolean>>",
    ),
    (b"proven", "provenance", "string"),
    (b"source", "span", "tuple<string,u64,u64,u64,u64,u64,u64>"),
];

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct MatchFacts {
    language: crate::CodegraphLanguage,
    module_id: String,
    owner_id: Option<String>,
    domain: Option<String>,
    patterns: Vec<CodegraphMatchPattern>,
    span: CodegraphSourceSpan,
    provenance: CodegraphProvenance,
    degraded: bool,
}

/// Persist match facts by field identity. The surrounding graph frame authenticates the export-local ID.
pub(in crate::artifact) fn encode_match(wire: Json) -> Result<Vec<u8>, GraphArtifactError> {
    let facts: MatchFacts = serde_json::from_value(wire)?;
    if facts.language != crate::CodegraphLanguage::Incan {
        return Err(malformed());
    }
    let provenance = match facts.provenance {
        CodegraphProvenance::Checked => "checked",
        CodegraphProvenance::Syntax => "syntax",
        _ => return Err(malformed()),
    };
    let patterns = facts.patterns.into_iter().map(|pattern| {
        Value::Tuple(vec![
            span_value(pattern.span),
            optional_text(pattern.literal),
            Value::Boolean(pattern.fallback),
            Value::Boolean(pattern.guarded),
        ])
    });
    encode_directory(
        SELECTOR,
        MODEL,
        FIELDS,
        vec![
            Value::Boolean(facts.degraded),
            optional_text(facts.domain),
            Value::Text(facts.module_id),
            optional_text(facts.owner_id),
            Value::List(patterns.collect()),
            Value::Text(provenance.to_owned()),
            span_value(facts.span),
        ],
    )
    .ok_or_else(malformed)
}

/// Validate the typed payload before projecting the public graph record.
pub(in crate::artifact) fn decode_match(payload: &[u8]) -> Result<Json, GraphArtifactError> {
    let (fields, consumed) =
        decode_directory(payload, SELECTOR, MODEL, FIELDS).map_err(GraphArtifactError::Malformed)?;
    let Ok(
        [
            Value::Boolean(degraded),
            domain,
            Value::Text(module_id),
            owner,
            Value::List(patterns),
            Value::Text(provenance),
            span,
        ],
    ) = <[_; 7]>::try_from(fields)
    else {
        return Err(malformed());
    };
    if consumed != payload.len() {
        return Err(malformed());
    }
    let provenance = match provenance.as_str() {
        "checked" => CodegraphProvenance::Checked,
        "syntax" => CodegraphProvenance::Syntax,
        _ => return Err(malformed()),
    };
    Ok(serde_json::to_value(MatchFacts {
        language: crate::CodegraphLanguage::Incan,
        module_id,
        owner_id: read_optional(owner)?,
        domain: read_optional(domain)?,
        patterns: patterns.into_iter().map(read_pattern).collect::<Result<_, _>>()?,
        span: read_span(span)?,
        provenance,
        degraded,
    })?)
}

/// Retain all source coordinates without storing a generic object inside the row.
fn span_value(span: CodegraphSourceSpan) -> Value {
    let mut fields = vec![Value::Text(span.file)];
    fields.extend(
        [
            span.start,
            span.end,
            span.start_line,
            span.start_column,
            span.end_line,
            span.end_column,
        ]
        .into_iter()
        .map(|number| Value::Integer(false, number as u128)),
    );
    Value::Tuple(fields)
}

/// Read a persisted source span under the coordinate widths of this host.
fn read_span(value: Value) -> Result<CodegraphSourceSpan, GraphArtifactError> {
    let Value::Tuple(fields) = value else {
        return Err(malformed());
    };
    let Ok(
        [
            Value::Text(file),
            start,
            end,
            start_line,
            start_column,
            end_line,
            end_column,
        ],
    ) = <[_; 7]>::try_from(fields)
    else {
        return Err(malformed());
    };
    Ok(CodegraphSourceSpan {
        file,
        start: coordinate(start)?,
        end: coordinate(end)?,
        start_line: coordinate(start_line)?,
        start_column: coordinate(start_column)?,
        end_line: coordinate(end_line)?,
        end_column: coordinate(end_column)?,
    })
}

/// Decode one authored pattern's classification and anchor.
fn read_pattern(value: Value) -> Result<CodegraphMatchPattern, GraphArtifactError> {
    let Value::Tuple(fields) = value else {
        return Err(malformed());
    };
    let Ok([span, literal, Value::Boolean(fallback), Value::Boolean(guarded)]) = <[_; 4]>::try_from(fields) else {
        return Err(malformed());
    };
    Ok(CodegraphMatchPattern {
        span: read_span(span)?,
        literal: read_optional(literal)?,
        fallback,
        guarded,
    })
}

/// Read one unsigned source coordinate.
fn coordinate(value: Value) -> Result<usize, GraphArtifactError> {
    match value {
        Value::Integer(false, number) => usize::try_from(number).map_err(|_| malformed()),
        _ => Err(malformed()),
    }
}

/// Encode absence independently of an empty authored value.
fn optional_text(value: Option<String>) -> Value {
    value.map_or(Value::Absent, |text| Value::Some(Box::new(Value::Text(text))))
}

/// Decode the admitted optional string.
fn read_optional(value: Value) -> Result<Option<String>, GraphArtifactError> {
    match value {
        Value::Absent => Ok(None),
        Value::Some(value) => match *value {
            Value::Text(text) => Ok(Some(text)),
            _ => Err(malformed()),
        },
        _ => Err(malformed()),
    }
}

/// Identify the owning typed model when admission fails.
fn malformed() -> GraphArtifactError {
    GraphArtifactError::Malformed("invalid match-dispatch record".into())
}

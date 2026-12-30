//! Authored file evidence and sparse declaration positions, stored independently of the checked signature.

use std::sync::LazyLock;

use incan_semantics_core::HirSourceSpan;
use internal_models_bindings::{Description, IntegerValue, Value, crumb_message, description_hash};

use crate::crumb_rows::{ModelField, model_description, operation_budget, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use crate::library_trait_implementation::{open_option, option};

const ROOT: &[u8] = b"libapo\0";
const DECLARATION: &[u8] = b"decl__";
const DIGEST: &[u8] = b"digest";
const MEMBERS: &[u8] = b"member";
const SOURCE: &[u8] = b"source";

static DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    model_description(
        ROOT,
        "compiler.library.authored-signature-positions/1",
        &[
            ModelField::new(DECLARATION, "declaration", "string"),
            ModelField::new(DIGEST, "source_digest", "binary"),
            ModelField::new(
                MEMBERS,
                "member_positions",
                "list<tuple<list<tuple<option<u64>,option<u32>>>,option<tuple<u64,u64,option<binary>>>>>",
            ),
            ModelField::new(SOURCE, "source_path", "string"),
        ],
    )
});

static SCHEMA: LazyLock<Result<Vec<u8>, String>> = LazyLock::new(|| {
    description_hash(&DESCRIPTION.metadata, &mut operation_budget(0)?, false)
        .map(|hash| hash.digest)
        .map_err(|error| crumb_message(&error))
});

/// Select a member by its stable field identity or its exact list ordinal.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum MemberStep {
    /// A named checked field, identified within its owning projection.
    Field(u64),
    /// A constituent of an ordered list in the checked projection.
    Index(u32),
}

/// A sparse declaration member's source anchor, including explicit absence where the projection allows it.
#[derive(Debug, Eq, PartialEq)]
pub struct MemberPosition {
    /// Path from the declaration signature's root to the anchor.
    pub path: Vec<MemberStep>,
    /// The original source interval and optional expansion identity.
    pub span: Option<HirSourceSpan>,
}

/// The exact authored source that the Loaf's checked capture associated with this declaration.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthoredSource {
    /// The portable path relative to the owning Loaf.
    pub path: String,
    /// SHA-256 of the bytes Oven admitted through unit freshness before invoking the checker.
    pub digest: [u8; 32],
}

/// All selected positions of one checked declaration under its owner's exact source proof.
#[derive(Debug, Eq, PartialEq)]
pub struct SignaturePositions {
    /// The canonical declaration identity selecting the overlay.
    pub declaration: String,
    /// Authored source path and content identity.
    pub source: AuthoredSource,
    /// Ordered, distinct member positions.
    pub members: Vec<MemberPosition>,
}

/// Encode only typed member paths and spans, addressed by the declaration and its authored source receipt.
pub fn encode(value: SignaturePositions) -> Result<Vec<u8>, String> {
    validate(&value)?;
    let mut result = SCHEMA.as_ref().map_err(Clone::clone)?.clone();
    let members = value
        .members
        .into_iter()
        .map(encode_member)
        .collect::<Result<Vec<_>, _>>()?;
    result.extend(encode_graph_row(
        ROOT,
        &DESCRIPTION,
        vec![
            required_value(DECLARATION, Value::Text(value.declaration)),
            required_value(DIGEST, Value::Binary(value.source.digest.to_vec())),
            required_value(MEMBERS, Value::List(members)),
            required_value(SOURCE, Value::Text(value.source.path)),
        ],
    )?);
    Ok(result)
}

/// Open only the selected typed overlay and require its authored receipt and the selected declaration identity.
pub fn decode(bytes: &[u8], declaration: &str) -> Result<Vec<MemberPosition>, String> {
    let schema = SCHEMA.as_ref().map_err(Clone::clone)?;
    let row = bytes
        .strip_prefix(schema.as_slice())
        .ok_or("signature positions need an authored source receipt")?;
    let fields = decode_graph_row(row, ROOT, &DESCRIPTION, 4)?;
    let [
        Value::Text(owner),
        Value::Binary(digest),
        Value::List(members),
        Value::Text(path),
    ] = tuple(fields.into_iter().map(|field| field.value).collect())?
    else {
        return Err("invalid authored signature positions fields".into());
    };
    if owner != declaration {
        return Err("signature positions differ from the selected declaration".into());
    }
    let digest = digest.try_into().map_err(|_| "invalid authored source digest width")?;
    let result = SignaturePositions {
        declaration: owner,
        source: AuthoredSource { path, digest },
        members: members.into_iter().map(decode_member).collect::<Result<_, _>>()?,
    };
    validate(&result)?;
    Ok(result.members)
}

/// A declaration admits one anchor per field path, inside one canonical producer-relative path.
fn validate(value: &SignaturePositions) -> Result<(), String> {
    if value.declaration.is_empty() || !crate::library_authored_inputs::is_canonical_relative(&value.source.path) {
        return Err("authored signature positions have no canonical declaration source".into());
    }
    if value.members.is_empty()
        || value
            .members
            .iter()
            .any(|member| member.path.is_empty() || member.span.is_some_and(|span| span.start > span.end))
        || value.members.windows(2).any(|pair| pair[0].path >= pair[1].path)
    {
        return Err("authored signature positions have invalid or repeated members".into());
    }
    Ok(())
}

/// Encode a member's exact source location while retaining absent spans as their own alternative.
fn encode_member(member: MemberPosition) -> Result<Value, String> {
    let path = member
        .path
        .into_iter()
        .map(|step| {
            let (field, index) = match step {
                MemberStep::Field(field) => (Some(number(u128::from(field))), None),
                MemberStep::Index(index) => (None, Some(number(u128::from(index)))),
            };
            Value::Tuple(vec![option(field), option(index)])
        })
        .collect();
    let span = member
        .span
        .map(|span| {
            Ok::<_, String>(Value::Tuple(vec![
                number(u128::try_from(span.start).map_err(|error| error.to_string())?),
                number(u128::try_from(span.end).map_err(|error| error.to_string())?),
                option(span.expansion.map(|expansion| Value::Binary(expansion.to_vec()))),
            ]))
        })
        .transpose()?;
    Ok(Value::Tuple(vec![Value::List(path), option(span)]))
}

/// Restore one member only if its path steps and span preserve their typed alternatives and widths.
fn decode_member(value: Value) -> Result<MemberPosition, String> {
    let [Value::List(path), span] = tuple(fields(value)?)? else {
        return Err("invalid authored declaration member".into());
    };
    let path = path
        .into_iter()
        .map(|step| {
            let [field, index] = tuple(fields(step)?)?;
            match (open_option(field)?, open_option(index)?) {
                (Some(field), None) => unsigned(field).map(MemberStep::Field),
                (None, Some(index)) => unsigned(index).map(MemberStep::Index),
                _ => Err("authored declaration path selects no unique member".into()),
            }
        })
        .collect::<Result<_, _>>()?;
    let span = open_option(span)?
        .map(|value| {
            let [start, end, expansion] = tuple(fields(value)?)?;
            let expansion = open_option(expansion)?
                .map(|value| {
                    let Value::Binary(bytes) = value else {
                        return Err("invalid member expansion digest");
                    };
                    bytes.try_into().map_err(|_| "invalid member expansion digest width")
                })
                .transpose()?;
            Ok::<_, String>(HirSourceSpan::new(unsigned(start)?, unsigned(end)?).with_expansion(expansion))
        })
        .transpose()?;
    Ok(MemberPosition { path, span })
}

/// Open a fixed-size member tuple of independently typed fields.
fn fields(value: Value) -> Result<Vec<Value>, String> {
    let Value::Tuple(fields) = value else {
        return Err("expected authored member tuple".into());
    };
    Ok(fields)
}

/// Require every field of a fixed-size member tuple before interpreting any values.
fn tuple<const WIDTH: usize>(fields: Vec<Value>) -> Result<[Value; WIDTH], String> {
    fields
        .try_into()
        .map_err(|_| "invalid authored member tuple width".into())
}

/// Encode an unsigned ordinal or source offset in the owning typed field.
fn number(value: u128) -> Value {
    Value::Integer(IntegerValue::Unsigned(value))
}

/// Restore an unsigned ordinal or offset in the requested semantic width.
fn unsigned<T: TryFrom<u128>>(value: Value) -> Result<T, String> {
    let Value::Integer(IntegerValue::Unsigned(value)) = value else {
        return Err("invalid authored member integer".into());
    };
    T::try_from(value).map_err(|_| "authored member integer is out of bounds".into())
}

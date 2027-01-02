//! Native crumb1 object, canonical, model, description and seal digests over the corpus notation.
//!
//! The logical tree is rebuilt from the independent fixture notation, ordered by Crumb's stored comparison and
//! streamed through the same tagged V, S and D contributions as `std.primitives.crumb.hashes`.

use std::cmp::Ordering;
use std::fmt::Debug;
use std::ops::Range;
use std::sync::Arc;

use serde_json::Value as Json;
use sha2::{Digest, Sha256};

use crate::crumb::{recorded_length, wide_count};

#[path = "semantic_hash/capture.rs"]
mod capture;
#[path = "semantic_hash/fragments.rs"]
mod fragments;

#[doc(hidden)]
pub use capture::measure_model_spelling_capture;

/// Validated byte fragments for codec validation, comparison, framing and explicit text rendering.
pub use fragments::SpellingPlan;

/// The codec borrows immutable bytes independently of the native mapping implementation used by its caller.
trait RowBacking: AsRef<[u8]> + Debug + Send + Sync {}
impl<T: AsRef<[u8]> + Debug + Send + Sync> RowBacking for T {}

/// A bounded view keeps its envelope's backing alive and only copies the shared handle when sliced.
#[derive(Clone, Debug)]
pub struct RowView {
    backing: Arc<dyn RowBacking>,
    range: Range<usize>,
}

impl RowView {
    /// Share an already-owned immutable input. Platform views carry their own mapping lifetime.
    pub fn new(backing: impl AsRef<[u8]> + Debug + Send + Sync + 'static) -> Self {
        let size = backing.as_ref().len();
        Self {
            backing: Arc::new(backing),
            range: 0..size,
        }
    }

    /// Borrow the bytes within this view's checked extent.
    pub fn as_bytes(&self) -> &[u8] {
        &self.backing.as_ref().as_ref()[self.range.clone()]
    }

    /// Select an extent relative to this view, retaining only the shared backing handle.
    pub(super) fn slice(&self, offset: usize, length: usize) -> Option<Self> {
        let end = offset.checked_add(length)?;
        if end > self.range.len() {
            return None;
        }
        let start = self.range.start;
        Some(Self {
            backing: Arc::clone(&self.backing),
            range: start + offset..start + end,
        })
    }
}

/// Binary cells are byte values regardless of whether they own bytes or retain part of an immutable row.
#[derive(Clone)]
pub enum Binary {
    /// Bytes held by the cell.
    Owned(Vec<u8>),
    /// A view retaining an immutable row backing.
    Mapped(RowView),
}

impl From<Vec<u8>> for Binary {
    /// Move newly produced bytes into a logical cell.
    fn from(bytes: Vec<u8>) -> Self {
        Self::Owned(bytes)
    }
}

impl AsRef<[u8]> for Binary {
    /// Borrow the logical bytes for comparisons, hashing and explicit materialization.
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Owned(bytes) => bytes,
            Self::Mapped(view) => view.as_bytes(),
        }
    }
}

/// One logical value after notation translation, mirroring the Incan `Value` carrier.
#[derive(Clone)]
pub enum Value {
    /// An absent optional field.
    Absent,
    /// The value carried by a present option.
    Some(Box<Value>),
    /// A Boolean cell.
    Boolean(bool),
    /// The sign flag and unsigned magnitude.
    Integer(bool, u128),
    /// The network-order IEEE representation.
    Float(Vec<u8>),
    /// The coefficient and scale of a fixed-point value.
    Decimal(i128, i64),
    /// A Unicode string.
    Text(String),
    /// An immutable byte value.
    Binary(Binary),
    /// A stored value whose contents are withheld.
    Withheld,
    /// A sequence of values of one element type.
    List(Vec<Value>),
    /// An ordered product of individually typed values.
    Tuple(Vec<Value>),
    /// A set of logical values.
    Set(Vec<Value>),
    /// A collection of key and value pairs.
    Map(Vec<(Value, Value)>),
    /// Fields of one record value.
    Record(Vec<Field>),
    /// A variant identity and its payload fields.
    Enum(Vec<u8>, Vec<Field>),
    /// The selected member type and value.
    Union(Node, Box<Value>),
    /// A selector and object identifier.
    Reference(Vec<u8>, Vec<u8>),
}

/// One stored field with its identity, canonical participation and declared absence.
#[derive(Clone)]
pub struct Field {
    /// The stored member identity.
    pub identity: Vec<u8>,
    /// Whether to include the field in canonical projections.
    pub canonical: bool,
    /// The declared absence mode.
    pub absent: char,
    /// The stored logical value.
    pub value: Value,
}

/// One type node, mirroring the Incan `TypeNode` forms the corpus notation can spell.
#[derive(Clone)]
pub enum Node {
    /// A built-in scalar type name.
    Scalar(String),
    /// A fixed-point type with a precision and scale.
    Decimal(i64, i64),
    /// A constructor name and its type arguments.
    Container(String, Vec<Node>),
    /// A nominal kind, identity, and type arguments.
    Nominal(String, Vec<u8>, Vec<Node>),
    /// A named record definition and its fields.
    Record(String, Vec<Shape>),
    /// A named enum definition and its variant layouts.
    Enum(String, Vec<(Vec<u8>, Vec<Shape>)>),
    /// A reference to a definition on the active stack.
    Recursive(String),
    /// A reference to a typed object.
    Reference(Box<Node>),
}

/// One structural field shape used by S spellings.
#[derive(Clone)]
pub struct Shape {
    /// The stored member identity.
    pub identity: Vec<u8>,
    /// The field's stored type.
    pub storage: Node,
    /// Whether to include the field in canonical projections.
    pub canonical: bool,
    /// The declared absence mode.
    pub absent: char,
}

/// Object keeps every stored field; canonical omits fields excluded by their description.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Projection {
    /// Keep all stored fields.
    Object,
    /// Keep the fields selected by the description.
    Canonical,
}

pub(super) const SCALARS: [&str; 18] = [
    "boolean",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "fp32",
    "fp64",
    "string",
    "binary",
    "secret_string",
    "secret_bytes",
    "reference",
];

/// Derive one complete preimage and digest for a hash-preimage corpus document.
pub fn hash_preimage(document: &Json) -> Option<(Vec<u8>, [u8; 32])> {
    let input = document.get("input")?;
    let preimage = match document.get("projection")?.as_str()? {
        "object" => value_preimage(&logical(input)?, Projection::Object)?,
        "canonical" => value_preimage(&logical(input)?, Projection::Canonical)?,
        "model" => model_preimage(&node(input.get("type")?)?)?,
        "description" => description_preimage(input.get("description")?)?,
        "seal" => seal_preimage(&logical_items(input.get("values")?)?)?,
        _ => return None,
    };
    let mut digest = [0u8; 32];
    digest.copy_from_slice(&Sha256::digest(&preimage));
    Some((preimage, digest))
}

/// Validate one value and stream its object or canonical V contribution behind its domain prefix.
pub fn value_preimage(value: &Value, projection: Projection) -> Option<Vec<u8>> {
    validate(value)?;
    let mut output = b"crumb1\x00".to_vec();
    output.push(if projection == Projection::Object { 1 } else { 2 });
    emit(value, projection, &mut output)?;
    Some(output)
}

/// Capture the complete model preimage only when the caller explicitly requests its structural S bytes.
pub fn model_preimage(node: &Node) -> Option<Vec<u8>> {
    let plan = spelling_plan(node, false, None).ok()?;
    let mut output = model_prefix(plan.len());
    let start = output.len();
    plan.append_to(&mut output);
    capture::record(output.len() - start);
    Some(output)
}

/// Hash the exact model profile from checked S fragments without retaining expanded structural text.
pub fn model_digest(node: &Node) -> Option<[u8; 32]> {
    let plan = spelling_plan(node, false, None).ok()?;
    let mut hasher = Sha256::new();
    hasher.update(model_prefix(plan.len()));
    for chunk in plan.chunks() {
        hasher.update(chunk);
    }
    Some(hasher.finalize().into())
}

/// Keep capture and digest framing identical; the domain and one u128 count require at most 27 bytes.
fn model_prefix(length: usize) -> Vec<u8> {
    let mut output = b"crumb1\x00\x03".to_vec();
    unsigned(&mut output, wide_count(length));
    output
}

/// Commit to ordered object contributions, each framed by its exact length.
fn seal_preimage(values: &[Value]) -> Option<Vec<u8>> {
    for value in values {
        validate(value)?;
    }
    let mut output = b"crumb1\x00\x04".to_vec();
    unsigned(&mut output, wide_count(values.len()));
    for value in values {
        let mut contribution = Vec::new();
        emit(value, Projection::Object, &mut contribution)?;
        frame(&mut output, &contribution);
    }
    Some(output)
}

/// Encode the complete tagged metadata tree behind the description domain prefix.
fn description_preimage(description: &Json) -> Option<Vec<u8>> {
    let mut output = b"crumb1\x00\x05".to_vec();
    metadata(description, &mut output)?;
    Some(output)
}

/// Translate one tagged corpus value without sorting or merging its original entries.
pub fn logical(value: &Json) -> Option<Value> {
    Some(match value.get("kind")?.as_str()? {
        "none" => Value::Absent,
        "some" => Value::Some(Box::new(logical(value.get("value")?)?)),
        "boolean" => Value::Boolean(value.get("value")?.as_bool()?),
        "int" => integer(value)?,
        "float" => Value::Float(float64_bits(value.get("width")?.as_i64()?, &hex(value.get("bits")?)?)?),
        "decimal" => Value::Decimal(
            value.get("coefficient")?.as_str()?.parse().ok()?,
            value.get("scale")?.as_i64()?,
        ),
        "string" => Value::Text(value.get("value")?.as_str()?.to_string()),
        "binary" => Value::Binary(hex(value.get("hex")?)?.into()),
        "withheld" => Value::Withheld,
        "list" => Value::List(logical_items(value.get("items")?)?),
        "tuple" => Value::Tuple(logical_items(value.get("items")?)?),
        "set" => Value::Set(logical_items(value.get("items")?)?),
        "map" => Value::Map(entries(value.get("entries")?)?),
        "record" => Value::Record(fields(value.get("fields")?)?),
        "enum" => match logical(value.get("payload")?)? {
            Value::Record(payload) => Value::Enum(hex(value.get("variant_id")?)?, payload),
            _ => return None,
        },
        "union" => Value::Union(
            member(value.get("member_type")?)?,
            Box::new(logical(value.get("value")?)?),
        ),
        "reference" => Value::Reference(opaque(value, "target_type")?, opaque(value, "identity")?),
        _ => return None,
    })
}

/// Translate ordered items one by one.
pub(super) fn logical_items(items: &Json) -> Option<Vec<Value>> {
    items.as_array()?.iter().map(logical).collect()
}

/// Parse an exact integer into the signed or unsigned carrier the Incan fixture adapter selects.
fn integer(value: &Json) -> Option<Value> {
    let spelling = value.get("value")?.as_str()?;
    let unsigned = value
        .get("type")
        .and_then(Json::as_str)
        .is_some_and(|kind| kind.starts_with('u'));
    if unsigned {
        return Some(Value::Integer(false, spelling.parse::<u128>().ok()?));
    }
    match spelling.parse::<i128>() {
        Ok(number) => Some(Value::Integer(number < 0, number.unsigned_abs())),
        Err(_) => Some(Value::Integer(false, spelling.parse::<u128>().ok()?)),
    }
}

/// Keep map entries as explicit pairs so duplicates are refused rather than overwritten.
fn entries(items: &Json) -> Option<Vec<(Value, Value)>> {
    let mut result = Vec::new();
    for item in items.as_array()? {
        let pair = item.as_array()?;
        if pair.len() != 2 {
            return None;
        }
        result.push((logical(&pair[0])?, logical(&pair[1])?));
    }
    Some(result)
}

/// Translate record fields with their declared absence and canonical participation.
fn fields(items: &Json) -> Option<Vec<Field>> {
    let mut result = Vec::new();
    for item in items.as_array()? {
        result.push(Field {
            identity: hex(item.get("id")?)?,
            canonical: item.get("canonical")?.as_bool()?,
            absent: absence(item.get("absent")?)?,
            value: logical(item.get("value")?)?,
        });
    }
    Some(result)
}

/// Translate the declared absence policy into its one-letter S code.
fn absence(value: &Json) -> Option<char> {
    match value.as_str()? {
        "required" => Some('r'),
        "none" => Some('n'),
        "empty" => Some('e'),
        _ => None,
    }
}

/// Use exact identity bytes when present; textual labels are opaque UTF-8.
fn opaque(value: &Json, key: &str) -> Option<Vec<u8>> {
    if let Some(encoded) = value.get(format!("{key}_hex")) {
        return hex(encoded);
    }
    Some(value.get(key)?.as_str()?.as_bytes().to_vec())
}

/// Translate one closed union member into its nominal selector node.
fn member(value: &Json) -> Option<Node> {
    let kind = value.get("kind")?.as_str()?;
    if !matches!(kind, "record" | "enum") {
        return None;
    }
    let arguments = match value.get("arguments") {
        Some(items) => nodes(items)?,
        None => Vec::new(),
    };
    Some(Node::Nominal(
        kind.to_string(),
        hex(value.get("nominal_hex")?)?,
        arguments,
    ))
}

/// Translate ordered type nodes.
fn nodes(items: &Json) -> Option<Vec<Node>> {
    items.as_array()?.iter().map(node).collect()
}

/// Translate one scalar, container, record, enum or recursive type node.
pub(super) fn node(value: &Json) -> Option<Node> {
    if let Some(spelling) = value.as_str() {
        return selector_node(spelling);
    }
    let kind = value.get("kind")?.as_str()?;
    Some(match kind {
        "option" | "list" | "set" => Node::Container(kind.to_string(), vec![node(value.get("item")?)?]),
        "map" => Node::Container(
            kind.to_string(),
            vec![node(value.get("key_type")?)?, node(value.get("value_type")?)?],
        ),
        "tuple" | "union" => Node::Container(kind.to_string(), nodes(value.get("items")?)?),
        "record" => Node::Record(value.get("key")?.as_str()?.to_string(), shapes(value)?),
        "enum" => {
            let mut variants = Vec::new();
            for variant in value.get("variants")?.as_array()? {
                variants.push((hex(variant.get("id")?)?, shapes(variant)?));
            }
            Node::Enum(value.get("key")?.as_str()?.to_string(), variants)
        }
        "recur" => Node::Recursive(value.get("key")?.as_str()?.to_string()),
        _ => return None,
    })
}

/// Translate declared field shapes without sorting or repairing their identities.
pub fn shapes(value: &Json) -> Option<Vec<Shape>> {
    let mut result = Vec::new();
    for item in value.get("fields")?.as_array()? {
        result.push(Shape {
            identity: hex(item.get("id")?)?,
            storage: node(item.get("type")?)?,
            canonical: item.get("canonical")?.as_bool()?,
            absent: absence(item.get("absent")?)?,
        });
    }
    Some(result)
}

/// Decode the corpus's scalar, decimal and closed nominal selector strings.
fn selector_node(spelling: &str) -> Option<Node> {
    if let Some(inner) = spelling
        .strip_prefix("decimal<")
        .and_then(|rest| rest.strip_suffix('>'))
    {
        let (precision, scale) = inner.split_once(',')?;
        return Some(Node::Decimal(precision.parse().ok()?, scale.parse().ok()?));
    }
    let (kind, rest) = if let Some(rest) = spelling.strip_prefix("record@") {
        ("record", rest)
    } else if let Some(rest) = spelling.strip_prefix("enum@") {
        ("enum", rest)
    } else {
        return SCALARS.contains(&spelling).then(|| Node::Scalar(spelling.to_string()));
    };
    let identity = super::columns::hex(rest.get(..12)?)?;
    let tail = &rest[12..];
    let mut arguments = Vec::new();
    if !tail.is_empty() {
        let inner = tail.strip_prefix('<')?.strip_suffix('>')?;
        for part in split_arguments(inner)? {
            arguments.push(selector_node(part)?);
        }
    }
    Some(Node::Nominal(kind.to_string(), identity, arguments))
}

/// Split only top-level commas, refusing empty or unbalanced arguments.
fn split_arguments(contents: &str) -> Option<Vec<&str>> {
    let mut depth = 0i64;
    let mut start = 0;
    let mut parts = Vec::new();
    for (index, character) in contents.char_indices() {
        match character {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
            }
            ',' if depth == 0 => {
                if index == start {
                    return None;
                }
                parts.push(&contents[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    if depth != 0 || start == contents.len() {
        return None;
    }
    parts.push(&contents[start..]);
    Some(parts)
}

/// Decode hexadecimal octets from a JSON string.
fn hex(value: &Json) -> Option<Vec<u8>> {
    super::columns::hex(value.as_str()?)
}

/// Widen binary32 exactly and normalize every NaN while retaining signed zero and infinities.
fn float64_bits(width: i64, bits: &[u8]) -> Option<Vec<u8>> {
    const NAN: [u8; 8] = [0x7f, 0xf8, 0, 0, 0, 0, 0, 0];
    let wide = match (width, bits.len()) {
        (64, 8) => f64::from_bits(u64::from_be_bytes(bits.try_into().ok()?)),
        (32, 4) => f64::from(f32::from_bits(u32::from_be_bytes(bits.try_into().ok()?))),
        _ => return None,
    };
    if wide.is_nan() {
        return Some(NAN.to_vec());
    }
    Some(wide.to_bits().to_be_bytes().to_vec())
}

/// Check format invariants, including values a canonical digest will omit.
fn validate(value: &Value) -> Option<()> {
    match value {
        Value::Some(item) => validate(item),
        Value::Decimal(coefficient, scale) => normalize_decimal(*coefficient, *scale).map(|_| ()),
        Value::List(items) | Value::Tuple(items) => items.iter().try_for_each(validate),
        Value::Set(items) => {
            items.iter().try_for_each(validate)?;
            let order = order_values(items, Projection::Object)?;
            unique(
                order
                    .windows(2)
                    .map(|pair| compare(&items[pair[0]], &items[pair[1]], Projection::Object)),
            )
        }
        Value::Map(entries) => {
            for (key, item) in entries {
                validate(key)?;
                validate(item)?;
            }
            let order = order_entries(entries, Projection::Object)?;
            unique(
                order
                    .windows(2)
                    .map(|pair| compare(&entries[pair[0]].0, &entries[pair[1]].0, Projection::Object)),
            )
        }
        Value::Record(fields) => validate_fields(fields),
        Value::Enum(identity, fields) => (identity.len() == 6)
            .then_some(())
            .and_then(|_| validate_fields(fields)),
        Value::Union(member, item) => {
            selector_plan(member)?;
            validate(item)
        }
        _ => Some(()),
    }
}

/// Refuse any adjacent pair of sorted elements that compares equal.
fn unique(mut comparisons: impl Iterator<Item = Option<Ordering>>) -> Option<()> {
    comparisons.try_for_each(|result| (result? != Ordering::Equal).then_some(()))
}

/// Field identities are six octets and unique before any value is visited.
fn validate_fields(fields: &[Field]) -> Option<()> {
    let mut seen = std::collections::BTreeSet::new();
    for field in fields {
        if field.identity.len() != 6 || !seen.insert(field.identity.as_slice()) {
            return None;
        }
        validate(&field.value)?;
    }
    Some(())
}

/// Stream one tagged V contribution; present optional layers vanish and absent depth is explicit.
fn emit(value: &Value, projection: Projection, output: &mut Vec<u8>) -> Option<()> {
    match value {
        Value::Absent | Value::Some(_) => match absence_depth(value) {
            Some(depth) => {
                output.push(0);
                unsigned(output, u128::from(depth));
            }
            None => {
                let Value::Some(item) = value else { return None };
                emit(item, projection, output)?;
            }
        },
        Value::Boolean(flag) => output.extend_from_slice(&[1, u8::from(*flag)]),
        Value::Integer(negative, magnitude) => {
            output.push(2);
            zigzag(output, *magnitude, *negative);
        }
        Value::Float(bits) => {
            output.push(3);
            output.extend_from_slice(bits);
        }
        Value::Decimal(coefficient, scale) => {
            let (coefficient, scale) = normalize_decimal(*coefficient, *scale)?;
            output.push(4);
            zigzag(output, coefficient.unsigned_abs(), coefficient < 0);
            zigzag(output, u128::from(scale.unsigned_abs()), scale < 0);
        }
        Value::Text(text) => {
            output.push(5);
            frame(output, text.as_bytes());
        }
        Value::Binary(data) => {
            output.push(6);
            frame(output, data.as_ref());
        }
        Value::Withheld => output.push(7),
        Value::List(items) => sequence(8, items, projection, output)?,
        Value::Tuple(items) => sequence(9, items, projection, output)?,
        Value::Set(items) => {
            output.push(10);
            unsigned(output, wide_count(items.len()));
            for index in order_values(items, projection)? {
                emit(&items[index], projection, output)?;
            }
        }
        Value::Map(entries) => {
            output.push(11);
            unsigned(output, wide_count(entries.len()));
            for index in order_entries(entries, projection)? {
                emit(&entries[index].0, projection, output)?;
                emit(&entries[index].1, projection, output)?;
            }
        }
        Value::Record(fields) => emit_record(fields, projection, output)?,
        Value::Enum(identity, fields) => {
            output.push(13);
            output.extend_from_slice(identity);
            emit_record(fields, projection, output)?;
        }
        Value::Union(member, item) => {
            output.push(14);
            let plan = selector_plan(member)?;
            unsigned(output, wide_count(plan.len()));
            plan.append_to(output);
            emit(item, projection, output)?;
        }
        Value::Reference(target, identity) => {
            output.push(15);
            frame(output, target);
            frame(output, identity);
        }
    }
    Some(())
}

/// Emit an ordered sequence's tag, element count and elements.
fn sequence(tag: u8, items: &[Value], projection: Projection, output: &mut Vec<u8>) -> Option<()> {
    output.push(tag);
    unsigned(output, wide_count(items.len()));
    items.iter().try_for_each(|item| emit(item, projection, output))
}

/// Emit projected fields in identity order, each identity followed by its contribution.
fn emit_record(fields: &[Field], projection: Projection, output: &mut Vec<u8>) -> Option<()> {
    let indices = fields_in_order(fields, projection);
    output.push(12);
    unsigned(output, wide_count(indices.len()));
    for index in indices {
        output.extend_from_slice(&fields[index].identity);
        emit(&fields[index].value, projection, output)?;
    }
    Some(())
}

/// Only declared outer absence or collection emptiness omits a field, before recursive projection.
fn omitted(field: &Field, projection: Projection) -> bool {
    if projection == Projection::Canonical && !field.canonical {
        return true;
    }
    match &field.value {
        Value::Absent => field.absent == 'n',
        Value::List(items) | Value::Set(items) => field.absent == 'e' && items.is_empty(),
        Value::Map(entries) => field.absent == 'e' && entries.is_empty(),
        _ => false,
    }
}

/// Return contributing field indices by exact identity.
fn fields_in_order(fields: &[Field], projection: Projection) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..fields.len())
        .filter(|index| !omitted(&fields[*index], projection))
        .collect();
    indices.sort_by(|left, right| {
        fields[*left]
            .identity
            .cmp(&fields[*right].identity)
            .then(left.cmp(right))
    });
    indices
}

/// Count nested optional absence; a present value under any number of layers has none.
fn absence_depth(value: &Value) -> Option<u64> {
    match value {
        Value::Absent => Some(0),
        Value::Some(item) => absence_depth(item).map(|depth| depth + 1),
        _ => None,
    }
}

/// Stably sort set elements by stored comparison, keeping projected-equal elements distinct.
fn order_values(items: &[Value], projection: Projection) -> Option<Vec<usize>> {
    stable_order(items.len(), |left, right| {
        compare(&items[left], &items[right], projection)
    })
}

/// Stably sort map entries by full key comparison, then value.
fn order_entries(entries: &[(Value, Value)], projection: Projection) -> Option<Vec<usize>> {
    stable_order(entries.len(), |left, right| {
        match compare(&entries[left].0, &entries[right].0, projection)? {
            Ordering::Equal => compare(&entries[left].1, &entries[right].1, projection),
            ordering => Some(ordering),
        }
    })
}

/// Sort indices with a fallible comparator; any unrelated pair refuses the whole order.
fn stable_order(count: usize, compare: impl Fn(usize, usize) -> Option<Ordering>) -> Option<Vec<usize>> {
    let mut failed = false;
    let mut indices: Vec<usize> = (0..count).collect();
    indices.sort_by(|left, right| {
        compare(*left, *right).unwrap_or_else(|| {
            failed = true;
            Ordering::Equal
        })
    });
    (!failed).then_some(indices)
}

/// Compare complete values: absence first, then present values by type-specific stored order.
pub(super) fn compare(left: &Value, right: &Value, projection: Projection) -> Option<Ordering> {
    match (absence_depth(left), absence_depth(right)) {
        (Some(a), Some(b)) => return Some(a.cmp(&b)),
        (Some(_), None) => return Some(Ordering::Less),
        (None, Some(_)) => return Some(Ordering::Greater),
        _ => {}
    }
    if let Value::Some(item) = left {
        return compare(item, right, projection);
    }
    if let Value::Some(item) = right {
        return compare(left, item, projection);
    }
    match (left, right) {
        (Value::Boolean(a), Value::Boolean(b)) => Some(a.cmp(b)),
        (Value::Integer(a_negative, a), Value::Integer(b_negative, b)) => {
            Some(signed_order(*a_negative, *a, *b_negative, *b))
        }
        (Value::Float(a), Value::Float(b)) => Some(float_key(a).cmp(&float_key(b))),
        (Value::Decimal(a, a_scale), Value::Decimal(b, b_scale)) => compare_decimals(*a, *a_scale, *b, *b_scale),
        (Value::Text(a), Value::Text(b)) => Some(a.as_bytes().cmp(b.as_bytes())),
        (Value::Binary(a), Value::Binary(b)) => Some(a.as_ref().cmp(b.as_ref())),
        (Value::Withheld, Value::Withheld) => Some(Ordering::Equal),
        (Value::List(a), Value::List(b)) | (Value::Tuple(a), Value::Tuple(b)) => compare_sequences(a, b, projection),
        (Value::Set(a), Value::Set(b)) => {
            let a_order = order_values(a, projection)?;
            let b_order = order_values(b, projection)?;
            let a_items: Vec<&Value> = a_order.iter().map(|index| &a[*index]).collect();
            let b_items: Vec<&Value> = b_order.iter().map(|index| &b[*index]).collect();
            compare_refs(&a_items, &b_items, projection)
        }
        (Value::Map(a), Value::Map(b)) => compare_maps(a, b, projection),
        (Value::Record(a), Value::Record(b)) => compare_fields(a, b, projection),
        (Value::Enum(a_id, a), Value::Enum(b_id, b)) => match a_id.cmp(b_id) {
            Ordering::Equal => compare_fields(a, b, projection),
            ordering => Some(ordering),
        },
        (Value::Union(a_type, a), Value::Union(b_type, b)) => match selector_key(a_type)?.cmp(&selector_key(b_type)?) {
            Ordering::Equal => compare(a, b, projection),
            ordering => Some(ordering),
        },
        (Value::Reference(a_type, a_id), Value::Reference(b_type, b_id)) => {
            Some(a_type.cmp(b_type).then(a_id.cmp(b_id)))
        }
        _ => None,
    }
}

/// Compare signed or unsigned magnitudes by mathematical value.
fn signed_order(a_negative: bool, a: u128, b_negative: bool, b: u128) -> Ordering {
    match (a_negative, b_negative) {
        (false, false) => a.cmp(&b),
        (true, true) => b.cmp(&a),
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
    }
}

/// Lexicographic sequence order; length decides only an equal prefix.
fn compare_sequences(left: &[Value], right: &[Value], projection: Projection) -> Option<Ordering> {
    let left: Vec<&Value> = left.iter().collect();
    let right: Vec<&Value> = right.iter().collect();
    compare_refs(&left, &right, projection)
}

/// Lexicographic order over borrowed elements.
fn compare_refs(left: &[&Value], right: &[&Value], projection: Projection) -> Option<Ordering> {
    for (a, b) in left.iter().zip(right) {
        let result = compare(a, b, projection)?;
        if result != Ordering::Equal {
            return Some(result);
        }
    }
    Some(left.len().cmp(&right.len()))
}

/// Compare projected fields by identity, then value, then contributing count.
fn compare_fields(left: &[Field], right: &[Field], projection: Projection) -> Option<Ordering> {
    let a_order = fields_in_order(left, projection);
    let b_order = fields_in_order(right, projection);
    for (a, b) in a_order.iter().zip(&b_order) {
        let (a, b) = (&left[*a], &right[*b]);
        let result = a.identity.cmp(&b.identity);
        if result != Ordering::Equal {
            return Some(result);
        }
        let contents = compare(&a.value, &b.value, projection)?;
        if contents != Ordering::Equal {
            return Some(contents);
        }
    }
    Some(a_order.len().cmp(&b_order.len()))
}

/// Compare ordered key/value pairs; projected key ties compare projected values.
fn compare_maps(left: &[(Value, Value)], right: &[(Value, Value)], projection: Projection) -> Option<Ordering> {
    let a_order = order_entries(left, projection)?;
    let b_order = order_entries(right, projection)?;
    for (a, b) in a_order.iter().zip(&b_order) {
        let (a, b) = (&left[*a], &right[*b]);
        let result = compare(&a.0, &b.0, projection)?;
        if result != Ordering::Equal {
            return Some(result);
        }
        let contents = compare(&a.1, &b.1, projection)?;
        if contents != Ordering::Equal {
            return Some(contents);
        }
    }
    Some(a_order.len().cmp(&b_order.len()))
}

/// A stored union discriminator keeps graph roots for both ordered components, never expanded selector text.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct SelectorKey<'input> {
    /// Nonnominal members precede nominal members.
    category: u8,
    /// Nominal members use K; all others use the complete SHA-256 digest of N.
    primary: SpellingPlan<'input>,
    /// The kind breaks a same-K nominal tie; N's exact bytes break a digest tie.
    tie: SpellingPlan<'input>,
}

/// Retain a single borrowed or generated byte component in the same streaming comparison carrier.
fn literal_plan(bytes: Cow<'_, [u8]>) -> SpellingPlan<'_> {
    let mut graph = FragmentGraph::new();
    let root = graph.literal(bytes);
    graph.finish(root)
}

/// Order nominal members by framed K, others by hashed N with an exact streaming byte tie-break.
pub(super) fn selector_key(node: &Node) -> Option<SelectorKey<'_>> {
    match node {
        Node::Nominal(kind, ..) => Some(SelectorKey {
            category: 1,
            primary: closed_selector_plan(node, None).ok()?,
            tie: literal_plan(Cow::Borrowed(kind.as_bytes())),
        }),
        _ => {
            let tie = selector_plan(node)?;
            let digest = tie.digest();
            Some(SelectorKey {
                category: 0,
                primary: literal_plan(Cow::Owned(digest.to_vec())),
                tie,
            })
        }
    }
}

/// Explicitly return K's bytes while streaming its argument fragments directly into the requested result.
pub fn closed_selector(node: &Node) -> Option<Vec<u8>> {
    let plan = closed_selector_plan(node, None).ok()?;
    let mut output = Vec::new();
    output.try_reserve_exact(plan.len()).ok()?;
    plan.append_to(&mut output);
    Some(output)
}

/// Lend K as validated fragments to native adapters that compare existing stored keys without rendering it.
pub fn closed_key_plan(node: &Node) -> Option<SpellingPlan<'_>> {
    closed_selector_plan(node, None).ok()
}

/// Validate canonical stored N under the shared allowance, then compare its required bytes without rendering it.
pub(super) fn charged_selector_matches(
    node: &Node,
    text: &str,
    budget: &mut super::columns::Budget,
) -> Result<bool, super::columns::Refused> {
    let plan = spelling_plan(node, true, Some(&mut *budget))?;
    budget.bytes(plan.len())?;
    budget.elements(plan.len())?;
    Ok(plan.matches(text.as_bytes()))
}

/// Transform normalized IEEE bits into bytewise numeric order, including negative zero and NaN.
fn float_key(bits: &[u8]) -> Vec<u8> {
    let negative = bits[0] >= 128;
    bits.iter()
        .enumerate()
        .map(|(index, byte)| match (negative, index) {
            (true, _) => 255 - byte,
            (false, 0) => byte.wrapping_add(128),
            _ => *byte,
        })
        .collect()
}

/// Return the unique trailing-zero-free coefficient and scale.
fn normalize_decimal(coefficient: i128, scale: i64) -> Option<(i128, i64)> {
    if coefficient == 0 {
        return Some((0, 0));
    }
    let (mut coefficient, mut scale) = (coefficient, scale);
    while coefficient % 10 == 0 {
        scale = scale.checked_sub(1)?;
        coefficient /= 10;
    }
    Some((coefficient, scale))
}

/// Compare exact decimals by aligning their digit strings at a common scale.
fn compare_decimals(left: i128, left_scale: i64, right: i128, right_scale: i64) -> Option<Ordering> {
    let (a, a_scale) = normalize_decimal(left, left_scale)?;
    let (b, b_scale) = normalize_decimal(right, right_scale)?;
    if (a < 0) != (b < 0) {
        return Some(if a < 0 { Ordering::Less } else { Ordering::Greater });
    }
    let common = a_scale.max(b_scale);
    // The common scale is at least each scale, so the padding is never negative.
    let digits = |value: i128, scale: i64| -> Option<String> {
        let mut text = value.unsigned_abs().to_string();
        if value != 0 {
            text.push_str(&"0".repeat(usize::try_from(common - scale).ok()?));
        }
        Some(text)
    };
    let (a_digits, b_digits) = (digits(a, a_scale)?, digits(b, b_scale)?);
    let magnitude = a_digits
        .len()
        .cmp(&b_digits.len())
        .then_with(|| a_digits.cmp(&b_digits));
    Some(if a < 0 { magnitude.reverse() } else { magnitude })
}

include!("semantic_hash/spelling.rs");

/// Encode one tagged metadata node, sorting unique property-name map keys by UTF-8 bytes.
fn metadata(value: &Json, output: &mut Vec<u8>) -> Option<()> {
    match value.get("kind")?.as_str()? {
        "null" => output.push(0),
        "boolean" => output.extend_from_slice(&[1, u8::from(value.get("value")?.as_bool()?)]),
        "int" => {
            let number: i128 = value.get("value")?.as_str()?.parse().ok()?;
            output.push(2);
            zigzag(output, number.unsigned_abs(), number < 0);
        }
        "string" => {
            output.push(3);
            frame(output, value.get("value")?.as_str()?.as_bytes());
        }
        "binary" => {
            output.push(4);
            frame(output, &hex(value.get("hex")?)?);
        }
        "symbol" => {
            output.push(7);
            frame(output, value.get("name")?.as_str()?.as_bytes());
        }
        "list" => {
            let items = value.get("items")?.as_array()?;
            output.push(5);
            unsigned(output, wide_count(items.len()));
            items.iter().try_for_each(|item| metadata(item, output))?;
        }
        "map" => metadata_map(value.get("entries")?.as_array()?, output)?,
        _ => return None,
    }
    Some(())
}

/// Refuse duplicate or non-name keys before emitting the sorted property table.
fn metadata_map(entries: &[Json], output: &mut Vec<u8>) -> Option<()> {
    let mut keyed: Vec<(&str, &Json)> = Vec::with_capacity(entries.len());
    for entry in entries {
        let pair = entry.as_array()?;
        if pair.len() != 2 || pair[0].get("kind")?.as_str()? != "string" {
            return None;
        }
        let key = pair[0].get("value")?.as_str()?;
        if !property_name(key) || keyed.iter().any(|(seen, _)| *seen == key) {
            return None;
        }
        keyed.push((key, &pair[1]));
    }
    keyed.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
    output.push(6);
    unsigned(output, wide_count(keyed.len()));
    for (key, item) in keyed {
        frame(output, key.as_bytes());
        metadata(item, output)?;
    }
    Some(())
}

/// Admit one identifier-shaped property name: a letter or underscore, then letters, digits or underscores.
fn property_name(value: &str) -> bool {
    let mut characters = value.chars();
    characters
        .next()
        .is_some_and(|first| first.is_alphabetic() || first == '_')
        && characters.all(|character| character.is_alphanumeric() || character == '_')
}

/// Append one shortest base-128 unsigned count.
pub fn unsigned(output: &mut Vec<u8>, mut value: u128) {
    loop {
        let mut group = value.to_le_bytes()[0] & 0x7f;
        value >>= 7;
        if value != 0 {
            group |= 0x80;
        }
        output.push(group);
        if value == 0 {
            return;
        }
    }
}

/// Append one Z integer: twice a nonnegative value, or twice a negative magnitude minus one, over 129 bits.
pub(super) fn zigzag(output: &mut Vec<u8>, magnitude: u128, negative: bool) {
    let mut high = magnitude >> 127;
    let mut low = magnitude << 1;
    if negative && magnitude != 0 {
        if low == 0 {
            high -= 1;
            low = u128::MAX;
        } else {
            low -= 1;
        }
    }
    loop {
        let mut group = low.to_le_bytes()[0] & 0x7f;
        low = (low >> 7) | (high << 121);
        high = 0;
        if low != 0 {
            group |= 0x80;
        }
        output.push(group);
        if low == 0 {
            return;
        }
    }
}

/// Append one shortest length and the bytes it frames.
pub fn frame(output: &mut Vec<u8>, data: &[u8]) {
    unsigned(output, wide_count(data.len()));
    output.extend_from_slice(data);
}

/// Spell octets as lowercase hexadecimal.
pub fn hex_string(data: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(2 * data.len());
    for byte in data {
        text.push(char::from(DIGITS[usize::from(byte >> 4)]));
        text.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    text
}

/// Append one value's object contribution without validating it again.
pub(super) fn emit_object(value: &Value, output: &mut Vec<u8>) -> Option<()> {
    emit(value, Projection::Object, output)
}

/// Append one object contribution while replaying `append_seal`'s count and hash traversals on the caller's budget.
pub fn emit_object_charged(
    value: &Value,
    output: &mut Vec<u8>,
    budget: &mut super::columns::Budget,
) -> Result<(), super::columns::Refused> {
    let start = output.len();
    emit_object(value, output).ok_or("invalid_cell")?;
    let length = output.len() - start;
    charge_emit(value, budget)?;
    budget.bytes(length)?;
    charge_unsigned(length, budget)?;
    charge_emit(value, budget)?;
    budget.bytes(length)
}

/// Charge the seal domain and record count written by `start_seal`.
pub fn charge_seal_start(count: usize, budget: &mut super::columns::Budget) -> Result<(), super::columns::Refused> {
    budget.bytes(8)?;
    charge_unsigned(count, budget)
}

/// Charge the independent digest returned by `HashOutput.digest`.
pub fn charge_seal_digest(budget: &mut super::columns::Budget) -> Result<(), super::columns::Refused> {
    budget.bytes(32)
}

/// Charge a shortest unsigned value once to encode it and once to write it.
fn charge_unsigned(value: usize, budget: &mut super::columns::Budget) -> Result<(), super::columns::Refused> {
    let encoded = crate::crumb::encode_native_unsigned(wide_count(value));
    budget.elements(encoded.element_charge)?;
    budget.bytes(encoded.byte_charge + recorded_length(encoded.data.len()))
}

/// Replay one value traversal's depth, work and retained ordering keys without rebuilding its bytes.
fn charge_emit(value: &Value, budget: &mut super::columns::Budget) -> Result<(), super::columns::Refused> {
    budget.elements(1)?;
    budget.enter()?;
    let result = match value {
        Value::Some(item) | Value::Union(_, item) => charge_emit(item, budget),
        Value::List(items) | Value::Tuple(items) | Value::Set(items) => {
            items.iter().try_for_each(|item| charge_emit(item, budget))
        }
        Value::Map(entries) => entries.iter().try_for_each(|(key, value)| {
            charge_emit(key, budget)?;
            charge_emit(value, budget)
        }),
        Value::Integer(negative, magnitude) => {
            let encoded = if *negative {
                let signed = if *magnitude == 1u128 << 127 {
                    i128::MIN
                } else {
                    -i128::try_from(*magnitude).map_err(|_| "invalid_cell")?
                };
                crate::crumb::encode_native_signed(signed)
            } else {
                crate::crumb::encode_integer_unsigned(*magnitude)
            };
            charge_encoded(encoded, budget)
        }
        Value::Record(fields) | Value::Enum(_, fields) => {
            charge_encoded(crate::crumb::encode_native_unsigned(wide_count(fields.len())), budget)?;
            fields.iter().try_for_each(|field| {
                budget.elements(1)?;
                budget.bytes(28)?;
                charge_emit(&field.value, budget)
            })
        }
        _ => Ok(()),
    };
    budget.leave();
    result
}

/// Charge the byte and element work an encoder reported.
fn charge_encoded(
    encoded: crate::crumb::Encoded,
    budget: &mut super::columns::Budget,
) -> Result<(), super::columns::Refused> {
    budget.bytes(encoded.byte_charge)?;
    budget.elements(encoded.element_charge)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        Digest, Node, Sha256, Shape, frame, hex, model_digest, model_preimage, selector_node, selector_plan,
        shape_spelling,
    };

    /// Field identities, recursive model frames, union order and repeated-child fragment sharing retain exact bytes.
    #[test]
    fn nominal_and_json_hex_keep_the_same_octets() -> Result<(), &'static str> {
        let expected: [u8; 6] = [0x00, 0x1a, 0xb2, 0xfe, 0x7f, 0x19];
        let Some(Node::Nominal(_, identity, _)) = selector_node("record@001ab2fe7f19") else {
            return Err("the closed record selector was refused");
        };
        assert_eq!(identity.as_slice(), expected.as_slice());
        assert_eq!(hex(&json!("001ab2fe7f19")).as_deref(), Some(expected.as_slice()));
        assert!(selector_node("record@z01ab2fe7f19").is_none());
        assert!(hex(&json!("z01ab2fe7f19")).is_none());
        assert!(hex(&json!("001")).is_none());

        let field = |identity: &[u8], storage: Node| Shape {
            identity: identity.to_vec(),
            storage,
            canonical: true,
            absent: 'r',
        };
        let recursive = Node::Enum(
            "Tree".to_string(),
            vec![(
                b"bbbbbb".to_vec(),
                vec![field(b"aaaaaa", Node::Recursive("Tree".to_string()))],
            )],
        );
        let expected = "enum{626262626262:record{616161616161:^0:1:r}}";
        assert_eq!(shape_spelling(&recursive).as_deref(), Some(expected));
        let mut preimage = b"crumb1\x00\x03".to_vec();
        frame(&mut preimage, expected.as_bytes());
        let expected_digest: [u8; 32] = Sha256::digest(&preimage).into();
        assert_eq!(model_digest(&recursive), Some(expected_digest));
        assert_eq!(model_preimage(&recursive), Some(preimage));

        let union = Node::Container(
            "union".to_string(),
            vec![Node::Scalar("i8".to_string()), Node::Scalar("string".to_string())],
        );
        assert_eq!(
            selector_plan(&union).and_then(|plan| plan.render()).as_deref(),
            Some("union<string,i8>")
        );
        let duplicate = Node::Container(
            "union".to_string(),
            vec![Node::Scalar("i8".to_string()), Node::Scalar("i8".to_string())],
        );
        assert!(selector_plan(&duplicate).is_none());

        let mut repeated = Node::Scalar("i8".to_string());
        for level in 0..8 {
            // Deliberately duplicate the caller-supplied fixture tree; retained fragments must still be shared.
            let first = field(b"aaaaaa", repeated.clone());
            repeated = Node::Record(level.to_string(), vec![first, field(b"bbbbbb", repeated)]);
        }
        let plan = selector_plan(&repeated).ok_or("repeated-child shape was refused")?;
        assert!(plan.fragment_count() < 200);
        assert!(plan.len() > 10_000);
        let rendered = plan.render().ok_or("shape render was refused")?;
        let expected_digest: [u8; 32] = Sha256::digest(rendered.as_bytes()).into();
        assert_eq!(plan.digest(), expected_digest);
        assert!(plan.matches(rendered.as_bytes()));
        let preimage = model_preimage(&repeated).ok_or("repeated-child model preimage was refused")?;
        let expected_digest: [u8; 32] = Sha256::digest(&preimage).into();
        assert_eq!(model_digest(&repeated), Some(expected_digest));
        super::verify_spelling_stack_controls()?;
        Ok(())
    }
}

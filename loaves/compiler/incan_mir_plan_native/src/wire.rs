//! Crumb rows of the compiler-owned native-plan profile, through the standard library's native row codec.
//!
//! A plan record is one Crumb row: a root selector and one logical value, written with the complete closure of
//! referenced descriptions its shapes reach. Writing hands the native `RowWriteRequest` the same D-encoded descriptions
//! and pre-order value nodes the Incan row writer hands it, so the bytes are the reference's. Reading admits the
//! envelope against exactly the supplied descriptions, then materializes its one row. Refusals keep the reference's
//! diagnostic text: Crumb's `CrumbError` and `BinaryError` spellings, and the plan profile's own messages.

use std::rc::Rc;
use std::sync::OnceLock;

// The standard library's native row codec, by the stable names the compiler bindings publish.
use internal_models_bindings::{
    MappedView, RowAdmission, RowRead, RowRequest, RowWriteRequest, binary_list_field_views,
    binary_message as view_error, codec_allowance, create_budget, crumb_message, view_len, view_request,
};
use internal_models_native::record_lengths::record_length;

mod family;
pub(crate) use family::SchemaFamily;
#[cfg(test)]
pub(crate) use family::take_family_input_copies;

use crate::SpanFile;

/// The largest encoded plan or graph record, in bytes.
pub(crate) const MAX_RECORD_BYTES: i64 = 67_108_864;
/// The byte allowance of one graph record write: four times the record byte limit.
pub(crate) const GRAPH_RECORD_BYTES: i64 = MAX_RECORD_BYTES * 4;
/// Logical element allowance of one record operation.
const ELEMENTS: i64 = 4_194_304;
/// Nesting allowance of one record operation.
const DEPTH: i64 = 128;

// ---- Shapes and their D-encoded descriptions ----

/// One required field of a described record or enum alternative.
pub(crate) struct ShapeField {
    pub identity: &'static [u8],
    pub name: &'static str,
    pub storage: &'static str,
}

/// One described enum alternative and its positional payload fields.
#[derive(Clone, Copy)]
pub(crate) struct ShapeVariant {
    pub identity: &'static [u8],
    pub name: &'static str,
    pub fields: &'static [ShapeField],
}

/// A described record's fields or a described enum's alternatives, in declaration order.
pub(crate) enum ShapeBody {
    Record(&'static [ShapeField]),
    Enum(&'static [ShapeVariant]),
}

/// One referenced Crumb description: its nominal selector, profile path and body.
pub(crate) struct Shape {
    pub selector: &'static [u8],
    pub path: &'static str,
    pub body: ShapeBody,
}

/// One required field description.
pub(crate) const fn field(identity: &'static [u8], name: &'static str, storage: &'static str) -> ShapeField {
    ShapeField {
        identity,
        name,
        storage,
    }
}

/// One alternative description and its positional payload fields.
pub(crate) const fn variant(
    identity: &'static [u8],
    name: &'static str,
    fields: &'static [ShapeField],
) -> ShapeVariant {
    ShapeVariant { identity, name, fields }
}

/// An extended exact description, required when a row uses one of its additional alternatives.
pub(crate) struct ShapeRevision {
    pub shape: &'static Shape,
    pub alternatives: &'static [ShapeVariant],
}

/// The complete description closure a root row is written and admitted with, D-encoded once per process.

pub(crate) struct Schema {
    shapes: &'static [&'static Shape],
    encoded: OnceLock<Vec<Vec<u8>>>,
    revisions: &'static [ShapeRevision],
    scoped_revisions: &'static [ShapeRevision],
    revised: OnceLock<Vec<Vec<u8>>>,
}

impl Schema {
    /// Name a closure of shapes; nothing is encoded until a row first needs it.
    pub(crate) const fn new(shapes: &'static [&'static Shape]) -> Self {
        Self {
            shapes,
            encoded: OnceLock::new(),
            revisions: &[],
            scoped_revisions: &[],
            revised: OnceLock::new(),
        }
    }

    /// Retain alternative authenticated digests without adding a slot to the required description closure.
    pub(crate) const fn with_revisions(mut self, revisions: &'static [ShapeRevision]) -> Self {
        self.revisions = revisions;
        self
    }

    /// Add description extensions whose member identities also occur in other enums.
    pub(crate) const fn with_scoped_revisions(mut self, revisions: &'static [ShapeRevision]) -> Self {
        self.scoped_revisions = revisions;
        self
    }

    /// Report whether an admitted dictionary used a shape whose alternatives need their scope restored on projection.
    pub(crate) fn has_scoped_revision(&self, supplied_slots: &[i64]) -> bool {
        let first = self.shapes.len() + self.revisions.len();
        supplied_slots
            .iter()
            .any(|slot| usize::try_from(*slot).is_ok_and(|index| index >= first))
    }

    /// Resolve each encoded K/D in one admission. Alternate supplied descriptions do not change the row's slot count.
    fn supply(&self, request: &mut RowRequest) {
        for description in self.descriptions().iter().chain(self.revised_descriptions()) {
            request.supply(description.clone());
        }
    }

    /// D-encode each alternate declaration once, in the same order as its revision entry.
    fn revised_descriptions(&self) -> &[Vec<u8>] {
        self.revised.get_or_init(|| {
            self.revisions
                .iter()
                .chain(self.scoped_revisions)
                .map(|revision| encode_shape_variants(revision.shape, revision.alternatives))
                .collect()
        })
    }

    /// Select the earliest description admitting this member of this enum, where member identities can be shared.
    fn scoped_revision_mask(&self, selector: &[u8], alternative: &[u8]) -> usize {
        self.scoped_revisions
            .iter()
            .position(|revision| {
                revision.shape.selector == selector
                    && revision
                        .alternatives
                        .iter()
                        .any(|variant| variant.identity == alternative)
            })
            .map_or(0, |index| 1 << (self.revisions.len() + index))
    }

    /// Match an existing revision whose new alternatives have globally unique member identities.
    fn revision_mask(&self, alternative: &[u8]) -> usize {
        self.revisions
            .iter()
            .position(|revision| {
                revision
                    .alternatives
                    .iter()
                    .any(|variant| variant.identity == alternative)
            })
            .map_or(0, |index| 1 << index)
    }

    /// Keep legacy descriptions for unchanged values. When a row needs multiple revisions of one shape, the last
    /// selected revision includes the earlier revisions' alternatives.
    fn write_descriptions(&self, request: &mut RowWriteRequest, revisions: usize) {
        if revisions == 0 {
            for description in self.descriptions() {
                request.description(description.clone(), false);
            }
            return;
        }
        for (shape, description) in self.shapes.iter().zip(self.descriptions()) {
            let selected = self
                .revisions
                .iter()
                .chain(self.scoped_revisions)
                .enumerate()
                .filter(|(index, revision)| revisions & (1 << index) != 0 && revision.shape.selector == shape.selector)
                .last();
            let encoded = selected.map_or(description, |(index, _)| &self.revised_descriptions()[index]);
            request.description(encoded.clone(), false);
        }
    }

    /// The static declarations used by the positioned function codec.
    pub(crate) fn shapes(&self) -> &'static [&'static Shape] {
        self.shapes
    }

    /// The newest declared extensions of this enum, including every earlier extension.
    pub(crate) fn latest_alternatives(&self, selector: &[u8]) -> &'static [ShapeVariant] {
        self.scoped_revisions
            .iter()
            .rev()
            .chain(self.revisions.iter().rev())
            .find(|revision| revision.shape.selector == selector)
            .map_or(&[], |revision| revision.alternatives)
    }

    /// The profile used to authenticate a grouped value, omitting revisions introduced after that profile.
    pub(crate) fn profile_descriptions<'a>(
        &'a self,
        includes_revision: impl Fn(&Shape, &[u8]) -> bool + 'a,
    ) -> impl Iterator<Item = &'a [u8]> {
        let revisions = self
            .revisions
            .iter()
            .chain(self.scoped_revisions)
            .zip(self.revised_descriptions())
            .filter_map(move |(revision, description)| {
                let newest = revision.alternatives.last()?.identity;
                includes_revision(revision.shape, newest).then_some(description)
            });
        self.descriptions().iter().chain(revisions).map(Vec::as_slice)
    }

    /// The number of descriptions in the closure.
    pub(crate) fn len(&self) -> usize {
        self.shapes.len()
    }

    /// The D encoding of each description, in closure order.
    pub(crate) fn descriptions(&self) -> &[Vec<u8>] {
        self.encoded
            .get_or_init(|| self.shapes.iter().map(|shape| encode_shape(shape)).collect())
    }
}

/// A metadata tree, as Crumb's description metadata holds it.
enum Meta<'a> {
    Boolean(bool),
    Text(&'a str),
    Binary(&'a [u8]),
    List(Vec<Meta<'a>>),
    Map(Vec<(&'static str, Meta<'a>)>),
}

/// D-encode one description the way `std.primitives.crumb.metadata_values.encode` does.
fn encode_shape(shape: &Shape) -> Vec<u8> {
    encode_shape_variants(shape, &[])
}

/// Encode the exact description with its supplied additional alternatives, in declaration order.
fn encode_shape_variants(shape: &Shape, additional: &[ShapeVariant]) -> Vec<u8> {
    let metadata = match &shape.body {
        ShapeBody::Record(fields) => Meta::Map(vec![
            ("kind", Meta::Text("Record")),
            ("nominal", Meta::Binary(shape.selector)),
            ("path", Meta::Text(shape.path)),
            ("properties", Meta::Map(Vec::new())),
            ("fields", Meta::List(fields.iter().map(field_metadata).collect())),
        ]),
        ShapeBody::Enum(variants) => Meta::Map(vec![
            ("kind", Meta::Text("Enum")),
            ("nominal", Meta::Binary(shape.selector)),
            ("path", Meta::Text(shape.path)),
            ("properties", Meta::Map(Vec::new())),
            (
                "variants",
                Meta::List(variants.iter().chain(additional).map(variant_metadata).collect()),
            ),
        ]),
    };
    let mut output = Vec::new();
    emit(&metadata, &mut output);
    output
}

/// One required canonical field's complete metadata.
fn field_metadata(field: &ShapeField) -> Meta<'static> {
    Meta::Map(vec![
        ("id", Meta::Binary(field.identity)),
        ("name", Meta::Text(field.name)),
        ("type", Meta::Text(field.storage)),
        ("canonical", Meta::Boolean(true)),
        ("absent", Meta::Text("required")),
        ("properties", Meta::Map(Vec::new())),
    ])
}

/// One closed alternative's identity, name and positional payload metadata.
fn variant_metadata(variant: &ShapeVariant) -> Meta<'static> {
    Meta::Map(vec![
        ("id", Meta::Binary(variant.identity)),
        ("name", Meta::Text(variant.name)),
        (
            "fields",
            Meta::List(variant.fields.iter().map(field_metadata).collect()),
        ),
        ("properties", Meta::Map(Vec::new())),
    ])
}

/// Emit one metadata node: a type tag, then its framed payload; map entries in UTF-8 key order.
fn emit(meta: &Meta<'_>, output: &mut Vec<u8>) {
    match meta {
        Meta::Boolean(flag) => output.extend_from_slice(if *flag { &[1, 1] } else { &[1, 0] }),
        Meta::Text(text) => {
            output.push(3);
            framed(text.as_bytes(), output);
        }
        Meta::Binary(data) => {
            output.push(4);
            framed(data, output);
        }
        Meta::List(items) => {
            output.push(5);
            unsigned(items.len(), output);
            for item in items {
                emit(item, output);
            }
        }
        Meta::Map(entries) => {
            output.push(6);
            unsigned(entries.len(), output);
            let mut ordered: Vec<&(&'static str, Meta<'_>)> = entries.iter().collect();
            ordered.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
            for (key, value) in ordered {
                framed(key.as_bytes(), output);
                emit(value, output);
            }
        }
    }
}

/// A byte length in shortest native unsigned form, then the bytes.
fn framed(data: &[u8], output: &mut Vec<u8>) {
    unsigned(data.len(), output);
    output.extend_from_slice(data);
}

/// A count in Crumb's shortest native unsigned form: little-endian base-128 groups, high bit set on all but the last.
fn unsigned(count: usize, output: &mut Vec<u8>) {
    let mut value = count;
    loop {
        let group = value.to_le_bytes()[0] & 0x7f;
        value >>= 7;
        if value == 0 {
            output.push(group);
            return;
        }
        output.push(group | 0x80);
    }
}

// ---- Logical values ----

/// One logical Crumb value of the native-plan profile, in the Incan `Value` carrier's shape.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Wire {
    NoneValue,
    Some(Vec<Wire>),
    Boolean(bool),
    Signed(i128),
    Unsigned(u128),
    Float(i64, Vec<u8>),
    Text(String),
    /// A source path already owned by a shared plan handle.
    SourceFile(SpanFile),
    Binary(Vec<u8>),
    List(Vec<Wire>),
    Tuple(Vec<Wire>),
    Record(Vec<WireField>),
    Enum(Vec<u8>, Vec<WireField>),
    /// A writer-side alternative whose enum needs an extended description.
    RevisedEnum(&'static [u8], &'static &'static [u8], Vec<WireField>),
    /// One shared text or enum cell of a positioned module. Its value has no outer shared wrapper.
    Shared(Rc<Wire>),
    /// A value of a kind this profile never declares; every accessor refuses it.
    Other,
}

/// One present, required, canonical field of a record or alternative.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WireField {
    pub identity: Vec<u8>,
    pub value: Wire,
}

impl Wire {
    /// Borrow a positioned module's shared cell through the same accessor as an ordinary row.
    pub(crate) fn resolved(&self) -> &Self {
        match self {
            Self::Shared(value) => value,
            value => value,
        }
    }

    /// A signed compiler integer as a Crumb i64.
    pub(crate) fn integer(value: i64) -> Self {
        Wire::Signed(i128::from(value))
    }

    /// IEEE binary64 bits as Crumb's logical big-endian float input.
    pub(crate) fn float(value: f64) -> Self {
        Wire::Float(64, value.to_bits().to_be_bytes().to_vec())
    }
}

/// Bind one present logical value to a required field contract.
pub(crate) fn required(identity: &[u8], value: Wire) -> WireField {
    WireField {
        identity: identity.to_vec(),
        value,
    }
}

/// The identities of positional payload fields `0` to `7`: the first six bytes of the sha256 of each index.
const POSITIONAL: [&[u8]; 8] = [
    b"_\xec\xebf\xff\xc8",
    b"k\x86\xb2s\xff4",
    b"\xd4s^:&^",
    b"N\x07@\x85b\xbe",
    b"K\x22ww\xd4\xdd",
    b"\xef-\x12}\xe3{",
    b"\xe7\xf6\xc0\x11wn",
    b"y\x02i\x9b\xe4,",
];

/// An alternative with no payload.
pub(crate) fn unit(identity: &[u8]) -> Wire {
    Wire::Enum(identity.to_vec(), Vec::new())
}

/// An alternative whose payload values take the positional field identities in order.
pub(crate) fn alternative(identity: &[u8], values: Vec<Wire>) -> Wire {
    Wire::Enum(identity.to_vec(), positional_fields(values))
}

/// Mark a new alternative with its owning enum so only that description changes when a row uses it.
pub(crate) fn revised_alternative(shape: &'static Shape, identity: &'static [u8], values: Vec<Wire>) -> Wire {
    Wire::RevisedEnum(identity, &shape.selector, positional_fields(values))
}

/// Bind payload values to the identities of the positional fields in declaration order.
fn positional_fields(values: Vec<Wire>) -> Vec<WireField> {
    values
        .into_iter()
        .zip(POSITIONAL)
        .map(|(value, position)| required(position, value))
        .collect()
}

/// A list of projected elements, refusing the first element that does not project.
pub(crate) fn list<T>(values: &[T], each: impl FnMut(&T) -> Result<Wire, String>) -> Result<Wire, String> {
    Ok(Wire::List(values.iter().map(each).collect::<Result<_, _>>()?))
}

/// Absence, or one present projected value.
pub(crate) fn optional<T>(value: &Option<T>, each: impl FnOnce(&T) -> Result<Wire, String>) -> Result<Wire, String> {
    Ok(match value {
        Some(item) => Wire::Some(vec![each(item)?]),
        None => Wire::NoneValue,
    })
}

/// Read each element of one list.
pub(crate) fn read_list<T>(value: &Wire, mut each: impl FnMut(&Wire) -> Result<T, String>) -> Result<Vec<T>, String> {
    let elements = items(value)?;
    // Sized up front: collecting through `Result` would grow the vector by doubling and keep the spare capacity.
    let mut read = Vec::with_capacity(elements.len());
    for element in elements {
        read.push(each(element)?);
    }
    Ok(read)
}

/// A schema-admitted record's fields in identity order.
pub(crate) fn wire_fields(value: &Wire, count: usize) -> Result<&[WireField], String> {
    match value {
        Wire::Record(fields) if fields.len() == count => Ok(fields),
        _ => Err("invalid native plan record".to_owned()),
    }
}

/// An admitted alternative's identity and its payload fields in identity order.
pub(crate) fn wire_variant(value: &Wire) -> Result<(&[u8], &[WireField]), String> {
    match value.resolved() {
        Wire::Enum(identity, fields) => Ok((identity, fields)),
        Wire::RevisedEnum(identity, _, fields) => Ok((identity, fields)),
        _ => Err("invalid native plan alternative".to_owned()),
    }
}

/// One required boolean.
pub(crate) fn boolean_value(value: &Wire) -> Result<bool, String> {
    match value {
        Wire::Boolean(flag) => Ok(*flag),
        _ => Err("expected native plan boolean".to_owned()),
    }
}

/// A signed integer admitted under the i64 field contract.
pub(crate) fn number(value: &Wire) -> Result<i64, String> {
    match value {
        // The i64 field contract admits only values in range; the reference resizes with wrapping, keeping the low 64
        // bits.
        Wire::Signed(item) => {
            let [b0, b1, b2, b3, b4, b5, b6, b7, ..] = item.to_le_bytes();
            Ok(i64::from_le_bytes([b0, b1, b2, b3, b4, b5, b6, b7]))
        }
        _ => Err("expected signed compiler graph integer".to_owned()),
    }
}

/// An unsigned integer that fits u64.
pub(crate) fn unsigned_value(value: &Wire) -> Result<u64, String> {
    match value {
        Wire::Unsigned(item) => u64::try_from(*item).map_err(|_| "expected native plan unsigned integer".to_owned()),
        _ => Err("expected native plan unsigned integer".to_owned()),
    }
}

/// Borrow one required text field, without coercion.
pub(crate) fn borrowed_text(value: &Wire) -> Result<&str, String> {
    match value.resolved() {
        Wire::Text(item) => Ok(item),
        Wire::SourceFile(file) => Ok(file.as_str()),
        _ => Err("expected compiler graph text".to_owned()),
    }
}

/// Own one required text field, without coercion.
pub(crate) fn text(value: &Wire) -> Result<String, String> {
    let item = borrowed_text(value)?;
    #[cfg(test)]
    OWNED_TEXT_COPIES.with(|count| count.set(count.get() + 1));
    Ok(item.to_owned())
}

/// One list; list and tuple have different Crumb representations.
pub(crate) fn items(value: &Wire) -> Result<&[Wire], String> {
    match value {
        Wire::List(elements) => Ok(elements),
        _ => Err("expected compiler graph list".to_owned()),
    }
}

/// A fixed tuple of exactly `expected` elements.
pub(crate) fn tuple_items(value: &Wire, expected: usize) -> Result<&[Wire], String> {
    match value {
        Wire::Tuple(elements) if elements.len() == expected => Ok(elements),
        Wire::Tuple(_) => Err("compiler graph tuple has the wrong arity".to_owned()),
        _ => Err("expected compiler graph tuple".to_owned()),
    }
}

/// IEEE binary64 from Crumb's big-endian float bits.
pub(crate) fn read_float(value: &Wire) -> Result<f64, String> {
    if let Wire::Float(64, data) = value
        && let Ok(bits) = <[u8; 8]>::try_from(data.as_slice())
    {
        return Ok(f64::from_bits(u64::from_be_bytes(bits)));
    }
    Err("expected native plan binary64".to_owned())
}

/// Absence, or exactly one present value read by `read`.
pub(crate) fn read_optional<T>(
    value: &Wire,
    read: impl FnOnce(&[Wire]) -> Result<T, String>,
) -> Result<Option<T>, String> {
    match value {
        Wire::NoneValue => Ok(None),
        Wire::Some(children) if children.len() == 1 => Ok(Some(read(children)?)),
        _ => Err("invalid native plan option".to_owned()),
    }
}

// ---- Budget and Crumb diagnostics ----

/// The caller-owned allowance of one record operation, as `std.primitives.crumb.Budget` spends it.
struct Budget {
    bytes: i64,
    elements: i64,
    depth: i64,
}

impl Budget {
    /// The graph record bound: four times the record byte limit, the shared element bound and nesting depth.
    fn graph() -> Self {
        Self {
            bytes: GRAPH_RECORD_BYTES,
            elements: ELEMENTS,
            depth: DEPTH,
        }
    }

    /// Spend bytes, refusing a negative count or one past the allowance.
    fn charge_bytes(&mut self, count: i64) -> Result<(), CrumbError> {
        if count < 0 {
            return Err(CrumbError::InvalidInput("byte count"));
        }
        if count > self.bytes {
            return Err(CrumbError::Limit("bytes".to_owned()));
        }
        self.bytes -= count;
        Ok(())
    }

    /// Spend logical elements, refusing a negative count or one past the allowance.
    fn charge_elements(&mut self, count: i64) -> Result<(), CrumbError> {
        if count < 0 {
            return Err(CrumbError::InvalidInput("element count"));
        }
        if count > self.elements {
            return Err(CrumbError::Limit("elements".to_owned()));
        }
        self.elements -= count;
        Ok(())
    }
}

/// The two Crumb framing failures a plan record operation can meet, with `CrumbError.message()` text.
enum CrumbError {
    InvalidInput(&'static str),
    Limit(String),
}

impl CrumbError {
    /// The category prefix and detail, as Crumb spells them.
    fn message(&self) -> String {
        match self {
            CrumbError::InvalidInput(detail) => format!("invalid Crumb input for {detail}"),
            CrumbError::Limit(detail) => format!("Crumb request limit exceeded: {detail}"),
        }
    }

    /// The binary failure category a primitive failure becomes at a read boundary.
    fn binary_kind(&self) -> &'static str {
        match self {
            CrumbError::InvalidInput(_) => "invalid_cell",
            CrumbError::Limit(_) => "limit_exceeded",
        }
    }
}

/// Every binary failure category Crumb's reader names; any other native category reads as an invalid cell.
const BINARY_FAILURES: &[&str] = &[
    "bad_magic",
    "unsupported_profile",
    "reserved_flags",
    "noncanonical_integer",
    "integer_overflow",
    "truncated",
    "trailing_bytes",
    "missing_description",
    "description_mismatch",
    "duplicate_selector",
    "description_order",
    "description_index",
    "invalid_description",
    "invalid_selector",
    "duplicate_member",
    "member_position",
    "member_order",
    "invalid_offsets",
    "invalid_offset_width",
    "nonminimal_offset_width",
    "invalid_cell",
    "invalid_utf8",
    "bitmap_padding",
    "redundant_presence",
    "noncanonical_nan",
    "arity_mismatch",
    "duplicate_key",
    "collection_order",
    "union_index",
    "variant_index",
    "seal_required",
    "seal_count",
    "seal_mismatch",
    "limit_exceeded",
    "missing_field",
    "record_index",
];

/// `BinaryError.message()` for a positioned native refusal.
fn refusal(category: &str, offset: i64) -> String {
    let kind = BINARY_FAILURES
        .iter()
        .find(|known| **known == category)
        .copied()
        .unwrap_or("invalid_cell");
    binary_message(kind, offset)
}

/// Crumb's binary failure text: the category and byte position, never input contents.
fn binary_message(kind: &str, offset: i64) -> String {
    format!("Crumb binary {kind} at byte {offset}")
}

/// Charge a native read's allowance and surface its positioned refusal, as `row_values.settle` does.
fn settle(budget: &mut Budget, used: (i64, i64), category: &str, offset: i64) -> Result<(), String> {
    budget
        .charge_bytes(used.0)
        .map_err(|error| binary_message(error.binary_kind(), offset))?;
    budget
        .charge_elements(used.1)
        .map_err(|error| binary_message(error.binary_kind(), offset))?;
    if category.is_empty() {
        return Ok(());
    }
    Err(refusal(category, offset))
}

// ---- Writing ----

/// Write one row through the native writer under the graph record allowance, as `write_rows` does.
pub(crate) fn write_row(schema: &Schema, key: &[u8], value: Wire) -> Result<Vec<u8>, String> {
    write_row_within(schema, key, value, Budget::graph())
}

/// Write one row under `budget`. A refusal at the allowance names what the writer charged and the allowance.
fn write_row_within(schema: &Schema, key: &[u8], value: Wire, mut budget: Budget) -> Result<Vec<u8>, String> {
    let mut request = RowWriteRequest::new(false);
    request.record(key.to_vec());
    let mut revisions = 0;
    append(&mut request, value, schema, &mut revisions);
    schema.write_descriptions(&mut request, revisions);
    request.allow(budget.bytes, budget.elements, budget.depth);
    let result = request.write();
    let (charged, allowance) = (
        (result.bytes_charged, result.elements_charged),
        (budget.bytes, budget.elements),
    );
    let limited = move |error: CrumbError| {
        format!(
            "{} (charged {} bytes and {} elements of an allowance of {} bytes and {} elements)",
            error.message(),
            charged.0,
            charged.1,
            allowance.0,
            allowance.1
        )
    };
    budget.charge_bytes(result.bytes_charged).map_err(limited)?;
    budget.charge_elements(result.elements_charged).map_err(limited)?;
    if result.category.is_empty() {
        return Ok(result.data);
    }
    if result.category == "limit_exceeded" {
        let cause = if result.cause.is_empty() {
            "native row writer".to_owned()
        } else {
            result.cause
        };
        return Err(limited(CrumbError::Limit(cause)));
    }
    Err(format!("invalid Crumb input for {}", result.category))
}

/// One native node with only a code and a count.
fn node(request: &mut RowWriteRequest, code: i64, count: usize) {
    let count = i64::try_from(count).unwrap_or(i64::MAX);
    request.node(code, count, false, 0, 0, 0, 0, Vec::new(), Vec::new(), String::new());
}

/// Append one complete logical value in pre-order, consuming it so payloads move into the request.
fn append(request: &mut RowWriteRequest, value: Wire, schema: &Schema, revisions: &mut usize) {
    match value {
        Wire::NoneValue => node(request, 0, 0),
        Wire::Some(items) => {
            node(request, 1, items.len());
            items
                .into_iter()
                .for_each(|item| append(request, item, schema, revisions));
        }
        Wire::Boolean(flag) => request.node(2, 0, flag, 0, 0, 0, 0, Vec::new(), Vec::new(), String::new()),
        Wire::Signed(number) => request.node(3, 0, false, number, 0, 0, 0, Vec::new(), Vec::new(), String::new()),
        Wire::Unsigned(number) => request.node(4, 0, false, 0, number, 0, 0, Vec::new(), Vec::new(), String::new()),
        Wire::Float(width, bits) => request.node(5, 0, false, 0, 0, width, 0, bits, Vec::new(), String::new()),
        Wire::Text(text) => request.node(7, 0, false, 0, 0, 0, 0, Vec::new(), Vec::new(), text),
        Wire::SourceFile(file) => append(request, Wire::Text(file.as_str().to_owned()), schema, revisions),
        Wire::Binary(data) => request.node(8, 0, false, 0, 0, 0, 0, data, Vec::new(), String::new()),
        Wire::List(items) => {
            node(request, 10, items.len());
            items
                .into_iter()
                .for_each(|item| append(request, item, schema, revisions));
        }
        Wire::Tuple(items) => {
            node(request, 11, items.len());
            items
                .into_iter()
                .for_each(|item| append(request, item, schema, revisions));
        }
        Wire::Record(fields) => {
            node(request, 14, fields.len());
            append_fields(request, fields, schema, revisions);
        }
        Wire::Enum(identity, fields) => {
            *revisions |= schema.revision_mask(&identity);
            append_alternative(request, identity, fields, schema, revisions);
        }
        Wire::RevisedEnum(identity, selector, fields) => {
            *revisions |= schema.scoped_revision_mask(selector, identity);
            append_alternative(request, identity.to_vec(), fields, schema, revisions);
        }
        Wire::Shared(value) => append(request, Rc::unwrap_or_clone(value), schema, revisions),
        Wire::Other => request.node(-1, 0, false, 0, 0, 0, 0, Vec::new(), Vec::new(), String::new()),
    }
}

/// Write the same row node for original and extended alternatives. Only the description selection differs.
fn append_alternative(
    request: &mut RowWriteRequest,
    identity: Vec<u8>,
    fields: Vec<WireField>,
    schema: &Schema,
    revisions: &mut usize,
) {
    let count = i64::try_from(fields.len()).unwrap_or(i64::MAX);
    request.node(15, count, false, 0, 0, 0, 0, identity, Vec::new(), String::new());
    append_fields(request, fields, schema, revisions);
}

/// Append each field node and its value.
fn append_fields(request: &mut RowWriteRequest, fields: Vec<WireField>, schema: &Schema, revisions: &mut usize) {
    for field in fields {
        request.node(
            18,
            0,
            true,
            0,
            0,
            0,
            0,
            field.identity,
            Vec::new(),
            "required".to_owned(),
        );
        append(request, field.value, schema, revisions);
    }
}

// ---- Reading ----

/// One admitted envelope and the allowance left after admitting it and copying its dictionary.
pub(crate) struct AdmittedRow {
    admission: RowAdmission,
    budget: Budget,
}

/// The modes of an admitted envelope's description dictionary.
pub(crate) struct Dictionary {
    pub entries: usize,
    pub inline: bool,
}

/// Admit one complete envelope against `schema`, as `crumb_rows.admit_rows` does, and copy its dictionary modes.
pub(crate) fn admit_row(encoded: &[u8], schema: &Schema, maximum: i64) -> Result<(AdmittedRow, Dictionary), String> {
    require_row_length(encoded.len(), maximum)?;
    admit_request(RowRequest::new(encoded.to_vec(), false, true), schema)
}

/// Admit owned report bytes without copying them into another request buffer.
pub(crate) fn admit_owned_row(
    encoded: Vec<u8>,
    schema: &Schema,
    maximum: i64,
) -> Result<(AdmittedRow, Dictionary), String> {
    require_row_length(encoded.len(), maximum)?;
    admit_request(RowRequest::new(encoded, false, true), schema)
}

/// Reject oversized record input before allocating its backing.
fn require_row_length(length: usize, maximum: i64) -> Result<(), String> {
    if record_length(length) > maximum {
        return Err("encoded Crumb rows exceed their byte boundary".into());
    }
    Ok(())
}

/// Admit the request backing and account for its referenced description dictionary.
fn admit_request(mut request: RowRequest, schema: &Schema) -> Result<(AdmittedRow, Dictionary), String> {
    let mut budget = Budget::graph();
    schema.supply(&mut request);
    request.allow(budget.bytes, budget.elements, budget.depth);
    let admission = request.admit();
    let used = (admission.bytes_charged, admission.elements_charged);
    settle(&mut budget, used, &admission.category, admission.offset)?;
    let mut dictionary = Dictionary {
        entries: 0,
        inline: false,
    };
    let count = admission.description_count();
    for index in 0..count {
        let read = admission.description(index, budget.bytes, budget.elements, budget.depth);
        settle(
            &mut budget,
            (read.bytes_charged, read.elements_charged),
            &read.category,
            read.offset,
        )?;
        dictionary.entries += 1;
        dictionary.inline |= read.supplied < 0;
    }
    Ok((AdmittedRow { admission, budget }, dictionary))
}

impl AdmittedRow {
    /// The admitted record count.
    pub(crate) fn records(&self) -> i64 {
        self.admission.records
    }

    /// The written selector of the only row in an admitted graph envelope.
    pub(crate) fn root_key(&self) -> Vec<u8> {
        self.admission.key(0)
    }

    /// Materialize the root row's selector and value under the remaining allowance.
    pub(crate) fn read_root(mut self) -> Result<(Vec<u8>, Wire), String> {
        let mut read = self
            .admission
            .read_record(0, self.budget.bytes, self.budget.elements, self.budget.depth);
        let used = (read.bytes_charged, read.elements_charged);
        settle(&mut self.budget, used, &read.category, read.offset)?;
        let value = build(&mut read)?;
        Ok((self.root_key(), value))
    }
}

/// Admit exactly one `root` row against a closed reference dictionary, as `plan_wire_rows.PreparedWireReader` does,
/// returning the dictionary slot each written description resolved to.
pub(crate) fn admit_root(
    encoded: &[u8],
    root: &[u8],
    schema: &Schema,
    name: &str,
) -> Result<(AdmittedRow, Vec<i64>), String> {
    if record_length(encoded.len()) > MAX_RECORD_BYTES {
        return Err(format!("{name} exceeds its byte limit"));
    }
    admit_root_request(RowRequest::new(encoded.to_vec(), false, true), root, schema, name)
}

/// Admit an immutable range and keep the paired backing for subsequent field projections.
pub(crate) fn admit_root_view<'a>(
    view: &'a MappedView,
    root: &[u8],
    schema: &Schema,
    name: &str,
) -> Result<MappedAdmittedRow<'a>, String> {
    if view_len(view) > MAX_RECORD_BYTES {
        return Err(format!("{name} exceeds its byte limit"));
    }
    let (row, _) = admit_root_request(view_request(view, false, true), root, schema, name)?;
    Ok(MappedAdmittedRow { row, view })
}

/// Run the same exact description and row admission for owned bytes and retained views.
fn admit_root_request(
    mut request: RowRequest,
    root: &[u8],
    schema: &Schema,
    name: &str,
) -> Result<(AdmittedRow, Vec<i64>), String> {
    let mut budget = Budget::graph();
    schema.supply(&mut request);
    request.allow(budget.bytes, budget.elements, budget.depth);
    let admission = request.admit();
    budget
        .charge_bytes(admission.bytes_charged)
        .map_err(|error| error.message())?;
    budget
        .charge_elements(admission.elements_charged)
        .map_err(|error| error.message())?;
    if !admission.admitted() {
        return Err(refusal(&admission.category, admission.offset));
    }
    let count = admission.description_count();
    if admission.records != 1 || admission.key(0) != root || usize::try_from(count).ok() != Some(schema.len()) {
        return Err(format!(
            "{name} requires one root and its complete declaration dictionary"
        ));
    }
    let mut slots = Vec::with_capacity(schema.len());
    for index in 0..count {
        let slot = admission.reference_index(index);
        if slot < 0 {
            return Err(format!("{name} requires referenced compiler descriptions"));
        }
        slots.push(slot);
    }
    Ok((AdmittedRow { admission, budget }, slots))
}

/// An exact admitted row with the same immutable range from which its parser derived every field offset.
pub(crate) struct MappedAdmittedRow<'a> {
    pub(crate) row: AdmittedRow,
    view: &'a MappedView,
}

impl MappedAdmittedRow<'_> {
    /// Project a required binary field's payload without creating a byte buffer.
    pub(crate) fn binary_view(&mut self, identity: &[u8]) -> Result<MappedView, String> {
        let field = self.row.binary_field_extent(identity)?;
        let mut selected = self.view.clone();
        selected.0 = self
            .view
            .0
            .slice(field.origin, field.length)
            .ok_or("admitted binary field extends outside its row")?;
        Ok(selected)
    }

    /// Retain exact binary list members under the same remaining allowance, without projecting their bodies.
    pub(crate) fn binary_list_views(&mut self, identity: &[u8], count: i64) -> Result<Vec<MappedView>, String> {
        let budget = &mut self.row.budget;
        let before = (budget.bytes, budget.elements);
        let mut allowance = create_budget(before.0, before.1, budget.depth).map_err(|error| crumb_message(&error))?;
        let result = binary_list_field_views(
            &self.row.admission,
            self.view,
            &identity.to_vec(),
            count,
            &mut allowance,
        );
        let left = codec_allowance(&allowance);
        budget
            .charge_bytes(before.0 - left.0)
            .map_err(|error| error.message())?;
        budget
            .charge_elements(before.1 - left.1)
            .map_err(|error| error.message())?;
        result.map_err(|error| view_error(&error))
    }
}

/// The envelope range of one root field's cell: its origin and length, or `None` when the field is absent.
pub(crate) struct FieldCell {
    pub present: bool,
    pub origin: i64,
    pub length: i64,
}

impl AdmittedRow {
    /// Locate one root field's encoded cell under the remaining allowance.
    pub(crate) fn field_cell(&mut self, identity: &[u8]) -> Result<FieldCell, String> {
        let read = self.admission.field_cell(
            0,
            identity.to_vec(),
            self.budget.bytes,
            self.budget.elements,
            self.budget.depth,
        );
        settle(
            &mut self.budget,
            (read.bytes_charged, read.elements_charged),
            &read.category,
            read.offset,
        )?;
        Ok(FieldCell {
            present: read.present,
            origin: read.origin,
            length: read.length,
        })
    }

    /// Admit a required binary field's payload extent without materializing its contents.
    pub(crate) fn binary_field_extent(&mut self, identity: &[u8]) -> Result<FieldCell, String> {
        let field = self.admission.binary_field_cell(
            0,
            identity.to_vec(),
            self.budget.bytes,
            self.budget.elements,
            self.budget.depth,
        );
        settle(
            &mut self.budget,
            (field.bytes_charged, field.elements_charged),
            &field.category,
            field.offset,
        )?;
        if !field.present {
            return Err("admitted binary field is absent".into());
        }
        Ok(FieldCell {
            present: true,
            origin: field.origin,
            length: field.length,
        })
    }

    /// Materialize one root field's value under the remaining allowance.
    pub(crate) fn read_field(&mut self, identity: &[u8]) -> Result<Wire, String> {
        let mut read = self.admission.read_field(
            0,
            identity.to_vec(),
            self.budget.bytes,
            self.budget.elements,
            self.budget.depth,
        );
        settle(
            &mut self.budget,
            (read.bytes_charged, read.elements_charged),
            &read.category,
            read.offset,
        )?;
        build(&mut read)
    }
}

#[cfg(test)]
thread_local! {
    /// Native binary byte buffers materialized by the wire reader on this test's thread.
    static MATERIALIZED_BINARY_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };

    /// Owned text copies made by the wire accessor on this test's thread.
    static OWNED_TEXT_COPIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Take the current test's materialization count before comparing the mapped route.
#[cfg(test)]
pub(crate) fn take_materialized_binary_bytes() -> usize {
    MATERIALIZED_BINARY_BYTES.with(|count| count.replace(0))
}

/// Take the current test's owned text copy count and clear the observation.
#[cfg(test)]
pub(crate) fn take_owned_text_copies() -> usize {
    OWNED_TEXT_COPIES.with(|count| count.replace(0))
}

/// Build one logical value from a successful native read's pre-order nodes.
fn build(read: &mut RowRead) -> Result<Wire, String> {
    let code = read.next();
    let count = usize::try_from(read.count()).unwrap_or(0);
    Ok(match code {
        0 => Wire::NoneValue,
        // A present option is followed by exactly one value.
        1 => Wire::Some(vec![build(read)?]),
        2 => Wire::Boolean(read.flag()),
        3 => Wire::Signed(read.signed()),
        4 => Wire::Unsigned(read.unsigned()),
        5 => Wire::Float(read.number(), read.bytes()),
        7 => Wire::Text(read.text()),
        8 => {
            let bytes = read.bytes();
            #[cfg(test)]
            MATERIALIZED_BINARY_BYTES.with(|count| count.set(count.get() + bytes.len()));
            Wire::Binary(bytes)
        }
        10 => Wire::List(build_values(read, count)?),
        11 => Wire::Tuple(build_values(read, count)?),
        14 => Wire::Record(build_fields(read, count)?),
        15 => {
            let identity = read.bytes();
            Wire::Enum(identity, build_fields(read, count)?)
        }
        -1 => return Err(binary_message("invalid_cell", 0)),
        _ => Wire::Other,
    })
}

/// Build `count` consecutive values.
fn build_values(read: &mut RowRead, count: usize) -> Result<Vec<Wire>, String> {
    (0..count).map(|_| build(read)).collect()
}

/// Build `count` consecutive field nodes, each followed by its value.
fn build_fields(read: &mut RowRead, count: usize) -> Result<Vec<WireField>, String> {
    let mut fields = Vec::with_capacity(count);
    for _ in 0..count {
        if read.next() != 18 {
            return Err(binary_message("invalid_cell", 0));
        }
        let identity = read.bytes();
        fields.push(WireField {
            identity,
            value: build(read)?,
        });
    }
    Ok(fields)
}

// ---- Plan wire rows and compiler graph rows ----

/// Write one plan-profile row under its root selector, refusing a row past the record byte limit.
pub(crate) fn write_wire(key: &[u8], schema: &Schema, value: Wire) -> Result<Vec<u8>, String> {
    write_wire_within(key, schema, value, GRAPH_RECORD_BYTES)
}

/// Write one plan-profile row with `bytes` as the writer's byte allowance; a refusal names the sizes it met.
pub(crate) fn write_wire_within(key: &[u8], schema: &Schema, value: Wire, bytes: i64) -> Result<Vec<u8>, String> {
    let encoded = write_row_within(
        schema,
        key,
        value,
        Budget {
            bytes,
            ..Budget::graph()
        },
    )?;
    if record_length(encoded.len()) > MAX_RECORD_BYTES {
        return Err(format!(
            "native plan wire exceeds its byte limit ({} bytes written, limit {MAX_RECORD_BYTES})",
            encoded.len()
        ));
    }
    Ok(encoded)
}

/// Authenticate every reachable schema and the sole root selector before interpreting the native payload.
pub(crate) fn read_wire(encoded: &[u8], key: &[u8], schema: &Schema) -> Result<Wire, String> {
    let (row, dictionary) = admit_row(encoded, schema, MAX_RECORD_BYTES)?;
    if row.records() != 1 || dictionary.entries != schema.len() {
        return Err("native plan wire requires one row and its exact declaration closure".to_owned());
    }
    if dictionary.inline {
        return Err("native plan wire requires referenced compiler schemas".to_owned());
    }
    let (selector, value) = row.read_root()?;
    if selector != key {
        return Err("unexpected native plan root selector".to_owned());
    }
    Ok(value)
}

/// Serialize exactly one typed compiler graph record, as `graph_crumb_fields.encode_graph_row` does.
pub(crate) fn encode_graph_row(key: &[u8], schema: &Schema, fields: Vec<WireField>) -> Result<Vec<u8>, String> {
    let encoded = write_row(schema, key, Wire::Record(fields))?;
    if record_length(encoded.len()) > MAX_RECORD_BYTES {
        return Err(format!(
            "encoded Crumb rows need {} bytes, limit {MAX_RECORD_BYTES}",
            encoded.len()
        ));
    }
    Ok(encoded)
}

/// Require exactly the expected graph row, selector and field count before any domain projection.
pub(crate) fn decode_graph_row(
    encoded: &[u8],
    key: &[u8],
    schema: &Schema,
    count: usize,
) -> Result<Vec<WireField>, String> {
    let (row, dictionary) = admit_row(encoded, schema, MAX_RECORD_BYTES)?;
    if row.records() != 1 || dictionary.entries != 1 {
        return Err("unexpected compiler graph Crumb row".to_owned());
    }
    if dictionary.inline {
        return Err("unexpected inline compiler graph description".to_owned());
    }
    let (selector, value) = row.read_root()?;
    if selector != key {
        return Err("unexpected compiler graph Crumb row".to_owned());
    }
    match value {
        Wire::Record(fields) if fields.len() == count => Ok(fields),
        Wire::Record(_) => Err("compiler graph Crumb row has the wrong field count".to_owned()),
        _ => Err("expected compiler graph Crumb record".to_owned()),
    }
}

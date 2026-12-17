//! Move a parsed shape into checked fields while retaining independent failures in document order.

use std::collections::HashSet;
use std::fmt::{self, Display};
use std::hash::Hash;

use incan_std_primitives::frozen::{FrozenList, FrozenStr};
use incan_std_primitives::validation::ValidationError;

use crate::json::{JsonError, JsonValue};
pub use crate::json_input::JsonInput;
use crate::json_input::parse_json_input;

mod carriers;
mod dictionary;

pub use carriers::{tagged_input, tagged_payload, tagged_unit, unknown_tag};
pub use dictionary::DecodeKey;

/// A checked object's field names, backed by program-lifetime literals from its generated adapter.
pub type AcceptedFields = FrozenList<&'static str>;

/// A checked document position, independent of the wording of a diagnostic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputSegment {
    /// An object member identified by its JSON spelling.
    Member(String),
    /// A zero-based element position.
    Index(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Location {
    segment: InputSegment,
    order: usize,
}

/// The immutable document location owned by a retained failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputPath(Vec<Location>);

impl InputPath {
    /// Lend the typed location segments from root to the failure.
    pub fn segments(&self) -> impl ExactSizeIterator<Item = &InputSegment> {
        self.0.iter().map(|location| &location.segment)
    }

    /// Lend the segment at this zero-based position in the retained path.
    pub fn segment(&self, index: usize) -> Option<&InputSegment> {
        self.0.get(index).map(|location| &location.segment)
    }

    /// Return the number of segments below the document root.
    pub fn length(&self) -> i64 {
        i64::try_from(self.0.len()).unwrap_or(i64::MAX)
    }

    /// Return the conventional display spelling without changing the stored segments.
    pub fn text(&self) -> String {
        self.to_string()
    }
}

impl Display for InputPath {
    /// Use member and subscript notation, with an explicit document root for an empty path.
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return out.write_str("$");
        }
        for (index, segment) in self.segments().enumerate() {
            match segment {
                InputSegment::Member(name) if name.is_empty() || name.contains(['.', '[', ']']) => {
                    write!(out, "[{name:?}]")?;
                }
                InputSegment::Member(name) if index == 0 => out.write_str(name)?,
                InputSegment::Member(name) => write!(out, ".{name}")?,
                InputSegment::Index(position) => write!(out, "[{position}]")?,
            }
        }
        Ok(())
    }
}

/// A path cursor that borrows its parent and materializes an owned location only on failure.
pub struct PathCursor<'a>(Option<PathStep<'a>>);

enum PathSegment<'a> {
    Member(&'a str),
    Index(usize),
}

struct PathStep<'a> {
    parent: &'a PathCursor<'a>,
    segment: PathSegment<'a>,
    order: usize,
}

impl PathCursor<'_> {
    /// Borrow the path to one object occurrence from a decoder's current path.
    fn member<'a>(&'a self, name: &'a str, order: usize) -> PathCursor<'a> {
        PathCursor(Some(PathStep {
            parent: self,
            segment: PathSegment::Member(name),
            order,
        }))
    }

    /// Borrow the path to one array occurrence from a decoder's current path.
    fn index(&self, index: usize) -> PathCursor<'_> {
        PathCursor(Some(PathStep {
            parent: self,
            segment: PathSegment::Index(index),
            order: index,
        }))
    }

    /// Store owned names only for selected failure occurrences.
    fn retain(&self) -> InputPath {
        let mut path = Vec::new();
        let mut location = self;
        while let Some(step) = &location.0 {
            let segment = match step.segment {
                PathSegment::Member(name) => InputSegment::Member(name.to_owned()),
                PathSegment::Index(index) => InputSegment::Index(index),
            };
            path.push(Location {
                segment,
                order: step.order,
            });
            location = step.parent;
        }
        path.reverse();
        InputPath(path)
    }
}

/// A located failure that owns its path and original payload until the source error takes them.
pub struct DecodeFailure {
    path: InputPath,
    kind: DecodeFailureKind,
}

/// The typed payload retained by one located failure.
pub enum DecodeFailureKind {
    /// An absent required member.
    Missing,
    /// A supplied member absent from the model's declared JSON names.
    Unknown(AcceptedFields),
    /// A second or later occurrence of an already supplied member.
    Duplicate,
    /// Input that cannot fill the selected target carrier.
    WrongType(FrozenStr),
    /// A recoverable checked constructor's original rejection.
    InvalidValue(ValidationError),
}

impl DecodeFailure {
    /// Retain the selected path once at the failure site.
    fn at(path: &PathCursor<'_>, kind: DecodeFailureKind) -> Self {
        Self {
            path: path.retain(),
            kind,
        }
    }

    /// Move the exact location and original payload across the provider boundary together.
    pub fn into_parts(self) -> (InputPath, DecodeFailureKind) {
        (self.path, self.kind)
    }
}

/// Data lost at the grammar boundary or checked reconstruction boundary, before any error is rendered.
pub enum InputFailure {
    /// The parser diagnosed malformed input using the dynamic JSON error vocabulary.
    Syntax(JsonError),
    /// One exact failure can return directly without exposing an aggregate.
    Single(DecodeFailure),
    /// All independently discoverable field errors retained by reconstruction.
    Multiple(Vec<DecodeFailure>),
}

/// Implemented by the native compiler for the exact closed serde representation of a checked model.
pub trait DecodeInput: Sized {
    /// Fill this carrier, appending any failures beneath the borrowed document path.
    fn decode(input: JsonInput, path: &PathCursor<'_>, failures: &mut Vec<DecodeFailure>) -> Option<Self>;
}

/// Native bridge to the standard library's authored JSON error boundary.
pub trait DecodeInputError {
    /// Move the provider payload to the corresponding standard error case.
    fn retain(failure: InputFailure) -> Self;
}

/// Decode through the checked model and the installed standard error family.
pub fn decode_model<T: DecodeInput, E: DecodeInputError>(text: &str) -> Result<T, E> {
    decode_input(text).map_err(E::retain)
}

/// Apply the selected Serde representation for a wire leaf at its original path.
pub fn decode_serde_value<T: serde::de::DeserializeOwned>(
    input: JsonInput,
    path: &PathCursor<'_>,
    failures: &mut Vec<DecodeFailure>,
    expected: &'static str,
) -> Option<T> {
    serde_json::from_value(input.into_dynamic())
        .ok()
        .or_else(|| wrong_type(path, failures, expected))
}

/// Parse and reconstruct one owned result through the checked layout and preserve all independent errors.
pub fn decode_input<T: DecodeInput>(text: &str) -> Result<T, InputFailure> {
    let input = parse_json_input(text).map_err(InputFailure::Syntax)?;
    let mut failures = Vec::new();
    let result = T::decode(input, &PathCursor(None), &mut failures);
    if let Some(result) = result
        && failures.is_empty()
    {
        return Ok(result);
    }
    if failures.len() == 1
        && let Some(failure) = failures.pop()
    {
        return Err(InputFailure::Single(failure));
    }
    failures.sort_by(|left, right| {
        left.path
            .0
            .iter()
            .map(|location| location.order)
            .cmp(right.path.0.iter().map(|location| location.order))
    });
    Err(InputFailure::Multiple(failures))
}

/// The pending fields of one checked object. Generated code may take each field only once.
pub struct ObjectInput<'a> {
    path: &'a PathCursor<'a>,
    names: AcceptedFields,
    fields: Vec<Option<(usize, JsonInput)>>,
}

impl<'a> ObjectInput<'a> {
    /// Select only declared wire names while recording each unknown or duplicate occurrence.
    pub fn new(
        input: JsonInput,
        path: &'a PathCursor<'a>,
        names: AcceptedFields,
        failures: &mut Vec<DecodeFailure>,
    ) -> Option<Self> {
        let JsonInput::Object(input) = input else {
            return wrong_type(path, failures, "an object");
        };
        let mut fields: Vec<Option<(usize, JsonInput)>> = (0..names.len()).map(|_| None).collect();
        let mut unknown = HashSet::new();
        for (index, (name, value)) in input.into_iter().enumerate() {
            let order = names.len() + index;
            match names.iter().position(|field| *field == name) {
                None => {
                    let path = path.member(&name, order).retain();
                    let kind = if unknown.insert(name) {
                        DecodeFailureKind::Unknown(names)
                    } else {
                        DecodeFailureKind::Duplicate
                    };
                    failures.push(DecodeFailure { path, kind });
                }
                Some(slot) if fields[slot].is_some() => {
                    failures.push(DecodeFailure::at(
                        &path.member(&name, order),
                        DecodeFailureKind::Duplicate,
                    ));
                }
                Some(slot) => fields[slot] = Some((order, value)),
            }
        }
        Some(Self { path, names, fields })
    }

    /// A required field must appear even if its own target carrier accepts null.
    pub fn required<T: DecodeInput>(&mut self, slot: usize, failures: &mut Vec<DecodeFailure>) -> Option<T> {
        let name = self.names[slot];
        let Some((order, value)) = self.fields[slot].take() else {
            failures.push(DecodeFailure::at(
                &self.path.member(name, slot),
                DecodeFailureKind::Missing,
            ));
            return None;
        };
        T::decode(value, &self.path.member(name, order), failures)
    }

    /// An omittable field has a separate presence carrier, so a present null still reaches its decoder.
    pub fn omittable<T: DecodeInput>(&mut self, slot: usize, failures: &mut Vec<DecodeFailure>) -> Option<Option<T>> {
        match self.fields[slot].take() {
            None => Some(None),
            Some((order, value)) => T::decode(value, &self.path.member(self.names[slot], order), failures).map(Some),
        }
    }
}

/// Invoke the chosen checked hook on the decoded underlying value and retain its exact error on refusal.
pub fn checked_value<T, V: DecodeInput>(
    input: JsonInput,
    path: &PathCursor<'_>,
    failures: &mut Vec<DecodeFailure>,
    construct: fn(V) -> Result<T, ValidationError>,
) -> Option<T> {
    match construct(V::decode(input, path, failures)?) {
        Ok(value) => Some(value),
        Err(cause) => {
            failures.push(DecodeFailure::at(path, DecodeFailureKind::InvalidValue(cause)));
            None
        }
    }
}

/// Record a carrier mismatch at the exact input occurrence.
fn wrong_type<T>(path: &PathCursor<'_>, failures: &mut Vec<DecodeFailure>, expected: &'static str) -> Option<T> {
    failures.push(DecodeFailure::at(
        path,
        DecodeFailureKind::WrongType(FrozenStr::new(expected)),
    ));
    None
}

macro_rules! decode_shape {
    ($ty:ty, $variant:ident, $expected:literal) => {
        impl DecodeInput for $ty {
            /// Accept only the selected canonical JSON carrier and move its original payload.
            fn decode(input: JsonInput, path: &PathCursor<'_>, failures: &mut Vec<DecodeFailure>) -> Option<Self> {
                match input {
                    JsonInput::$variant(value) => Some(value),
                    _ => wrong_type(path, failures, $expected),
                }
            }
        }
    };
}

decode_shape!(i64, Int, "an integer");
decode_shape!(bool, Bool, "a boolean");
decode_shape!(String, String, "a string");

macro_rules! decode_integer {
    ($($ty:ty),+ $(,)?) => {$ (
        impl DecodeInput for $ty {
            /// Accept only an integer token whose value is inside this carrier's bounds.
            fn decode(input: JsonInput, path: &PathCursor<'_>, failures: &mut Vec<DecodeFailure>) -> Option<Self> {
                let result = match input {
                    JsonInput::Int(number) => Self::try_from(number).ok(),
                    JsonInput::Unsigned(number) => Self::try_from(number).ok(),
                    JsonInput::WideSigned(number, _) => Self::try_from(number).ok(),
                    JsonInput::WideUnsigned(number, _) => Self::try_from(number).ok(),
                    _ => None,
                };
                result.or_else(|| wrong_type(path, failures, "an integer within the declared range"))
            }
        }
    )+ };
}

decode_integer!(i8, i16, i32, i128, isize, u8, u16, u32, u64, u128, usize);

impl DecodeInput for f64 {
    /// A floating field accepts both JSON integer and floating numeric tokens.
    #[allow(clippy::cast_precision_loss)]
    fn decode(input: JsonInput, path: &PathCursor<'_>, failures: &mut Vec<DecodeFailure>) -> Option<Self> {
        match input {
            JsonInput::Int(number) => Some(number as f64),
            JsonInput::Unsigned(number) => Some(number as f64),
            JsonInput::Float(number) | JsonInput::WideSigned(_, number) | JsonInput::WideUnsigned(_, number) => {
                Some(number)
            }
            _ => wrong_type(path, failures, "a number"),
        }
    }
}

impl<T: DecodeInput> DecodeInput for Option<T> {
    /// Accept null as an empty payload and delegate every present value to its checked type.
    fn decode(input: JsonInput, path: &PathCursor<'_>, failures: &mut Vec<DecodeFailure>) -> Option<Self> {
        match input {
            JsonInput::Null => Some(None),
            value => T::decode(value, path, failures).map(Some),
        }
    }
}

impl<T: DecodeInput> DecodeInput for Vec<T> {
    /// Visit every element even when an earlier element failed reconstruction.
    fn decode(input: JsonInput, path: &PathCursor<'_>, failures: &mut Vec<DecodeFailure>) -> Option<Self> {
        let JsonInput::Array(input) = input else {
            return wrong_type(path, failures, "an array");
        };
        let mut output = Vec::with_capacity(input.len());
        let count = input.len();
        for (index, value) in input.into_iter().enumerate() {
            if let Some(value) = T::decode(value, &path.index(index), failures) {
                output.push(value);
            }
        }
        (output.len() == count).then_some(output)
    }
}

impl<T: DecodeInput + Eq + Hash> DecodeInput for HashSet<T> {
    /// Visit every supplied element, then retain the set's ordinary uniqueness semantics.
    fn decode(input: JsonInput, path: &PathCursor<'_>, failures: &mut Vec<DecodeFailure>) -> Option<Self> {
        Vec::<T>::decode(input, path, failures).map(|items| items.into_iter().collect())
    }
}

impl DecodeInput for JsonValue {
    /// Keep a declared dynamic field on the existing dynamic conversion boundary.
    fn decode(input: JsonInput, path: &PathCursor<'_>, failures: &mut Vec<DecodeFailure>) -> Option<Self> {
        Self::from_serde(input.into_dynamic())
            .ok()
            .or_else(|| wrong_type(path, failures, "a representable JSON value"))
    }
}

//! Reconstruct tuple, result, and scalar carriers from the same typed input used for named fields.

use super::{DecodeFailure, DecodeFailureKind, DecodeInput, JsonInput, PathCursor, wrong_type};

impl DecodeInput for () {
    /// Serde represents the unit carrier as JSON null.
    fn decode(input: JsonInput, path: &PathCursor<'_>, failures: &mut Vec<DecodeFailure>) -> Option<Self> {
        match input {
            JsonInput::Null => Some(()),
            _ => wrong_type(path, failures, "null"),
        }
    }
}

impl DecodeInput for f32 {
    /// Round JSON numbers to the selected float width and refuse overflow to a non-finite value.
    #[allow(clippy::cast_possible_truncation)]
    fn decode(input: JsonInput, path: &PathCursor<'_>, failures: &mut Vec<DecodeFailure>) -> Option<Self> {
        let value = f64::decode(input, path, failures)? as f32;
        if value.is_finite() {
            Some(value)
        } else {
            wrong_type(path, failures, "a finite 32-bit number")
        }
    }
}

impl<T: DecodeInput, E: DecodeInput> DecodeInput for Result<T, E> {
    /// Decode the tagged payload using the same typed reconstruction as its enclosing field.
    fn decode(input: JsonInput, path: &PathCursor<'_>, failures: &mut Vec<DecodeFailure>) -> Option<Self> {
        let Some((tag, value)) = single_member(input) else {
            return wrong_type(path, failures, "an object with one Result alternative");
        };
        let selected = path.member(&tag, 0);
        match tag.as_str() {
            "Ok" => T::decode(value, &selected, failures).map(Ok),
            "Err" => E::decode(value, &selected, failures).map(Err),
            _ => wrong_type(&selected, failures, "an Ok or Err alternative"),
        }
    }
}

/// Move the single selected wire member of an externally tagged carrier.
pub(super) fn single_member(input: JsonInput) -> Option<(String, JsonInput)> {
    match input {
        JsonInput::Object(mut entries) if entries.len() == 1 => entries.pop(),
        _ => None,
    }
}

/// Move the name and optional payload of a Serde externally tagged enum variant.
pub fn tagged_input(
    input: JsonInput,
    path: &PathCursor<'_>,
    failures: &mut Vec<DecodeFailure>,
) -> Option<(String, Option<JsonInput>)> {
    if let JsonInput::String(name) = input {
        return Some((name, None));
    }
    match single_member(input) {
        Some((name, payload)) => Some((name, Some(payload))),
        None => wrong_type(path, failures, "a declared variant"),
    }
}

/// A unit alternative accepts its name and the equivalent object with a null payload.
pub fn tagged_unit(
    payload: Option<JsonInput>,
    name: &str,
    path: &PathCursor<'_>,
    failures: &mut Vec<DecodeFailure>,
) -> Option<()> {
    match payload {
        None | Some(JsonInput::Null) => Some(()),
        _ => wrong_type(&path.member(name, 0), failures, "null"),
    }
}

/// Decode the selected variant's payload through its declared checked carrier.
pub fn tagged_payload<T: DecodeInput>(
    payload: Option<JsonInput>,
    name: &str,
    path: &PathCursor<'_>,
    failures: &mut Vec<DecodeFailure>,
) -> Option<T> {
    let path = path.member(name, 0);
    match payload {
        Some(payload) => T::decode(payload, &path, failures),
        None => wrong_type(&path, failures, "a value for the declared variant"),
    }
}

/// Refuse an unavailable tag at the enclosing enum's document location.
pub fn unknown_tag<T>(path: &PathCursor<'_>, failures: &mut Vec<DecodeFailure>) -> Option<T> {
    wrong_type(path, failures, "a declared variant")
}

/// Read a tuple element at its own position, continuing to later positions after a refusal.
fn tuple_item<T: DecodeInput>(
    item: Option<JsonInput>,
    path: &PathCursor<'_>,
    index: usize,
    failures: &mut Vec<DecodeFailure>,
) -> Option<T> {
    let path = path.index(index);
    match item {
        Some(item) => T::decode(item, &path, failures),
        None => {
            failures.push(DecodeFailure::at(&path, DecodeFailureKind::Missing));
            None
        }
    }
}

macro_rules! decode_tuples {
    (@prefix [$(($ty:ident, $item:ident, $index:literal)),*] ($next:ident, $binding:ident, $slot:literal)
        $(, ($rest:ident, $rest_item:ident, $rest_slot:literal))*) => {
        decode_tuples!(@one $(($ty, $item, $index),)* ($next, $binding, $slot));
        decode_tuples!(@prefix [$(($ty, $item, $index),)* ($next, $binding, $slot)]
            $(($rest, $rest_item, $rest_slot)),*);
    };
    (@prefix [$($prefix:tt)*]) => {};
    (@one $(($ty:ident, $item:ident, $index:literal)),+) => {
        impl<$($ty: DecodeInput),+> DecodeInput for ($($ty,)+) {
            /// Visit every declared position before checking that all positions reconstructed successfully.
            fn decode(input: JsonInput, path: &PathCursor<'_>, failures: &mut Vec<DecodeFailure>) -> Option<Self> {
                let JsonInput::Array(items) = input else {
                    return wrong_type(path, failures, "an array");
                };
                let mut items = items.into_iter();
                $(let $item = tuple_item::<$ty>(items.next(), path, $index, failures);)+
                if items.next().is_some() {
                    return wrong_type(path, failures, "an array with the declared tuple length");
                }
                Some(($($item?,)+))
            }
        }
    };
}

decode_tuples!(@prefix []
    (A, a, 0), (B, b, 1), (C, c, 2), (D, d, 3), (E, e, 4), (F, f, 5), (G, g, 6), (H, h, 7),
    (I, i, 8), (J, j, 9), (K, k, 10), (L, l, 11), (M, m, 12), (N, n, 13), (O, o, 14), (P, p, 15));

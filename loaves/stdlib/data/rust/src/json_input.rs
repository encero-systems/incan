//! Lossless input shape for generated JSON decoders.
//!
//! The pinned serde Visitor's associated result cannot yet be closed by Incan's foreign ABI checker (#4607).
//! This adapter preserves input occurrences and moves owned payloads into checked reconstruction.

use std::fmt;

use serde::de::{DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};

use crate::json::JsonError;

/// A parsed JSON value before any declared-field lookup or conversion.
pub enum JsonInput {
    /// The JSON null token.
    Null,
    /// A JSON boolean.
    Bool(bool),
    /// An integer representable as an Incan `int`.
    Int(i64),
    /// An unsigned integer outside the Incan `int` range.
    Unsigned(u64),
    /// An exact signed integer beyond the narrow visitor, with the original dynamic representation.
    WideSigned(i128, f64),
    /// An exact unsigned integer beyond the narrow visitor, with the original dynamic representation.
    WideUnsigned(u128, f64),
    /// A number delivered through serde's floating-point visitor.
    Float(f64),
    /// A decoded JSON string, owned by this occurrence.
    String(String),
    /// Array elements in input order.
    Array(Vec<JsonInput>),
    /// Object occurrences in input order, including repeated names.
    Object(Vec<(String, JsonInput)>),
}

impl JsonInput {
    /// Restore exact integer spellings Serde delivered as floats, including signed zero and wide integers.
    fn restore_integer_spellings(&mut self, numbers: &mut NumberTokens<'_>) {
        match self {
            Self::Float(value) => {
                if let Some(token) = numbers.next().and_then(|token| core::str::from_utf8(token).ok()) {
                    *self = match token {
                        "-0" => Self::Int(0),
                        signed if signed.starts_with('-') => signed
                            .parse::<i128>()
                            .map_or(Self::Float(*value), |integer| Self::WideSigned(integer, *value)),
                        unsigned => unsigned
                            .parse::<u128>()
                            .map_or(Self::Float(*value), |integer| Self::WideUnsigned(integer, *value)),
                    };
                }
            }
            Self::Int(_) | Self::Unsigned(_) => {
                let _ = numbers.next();
            }
            Self::Array(values) => values
                .iter_mut()
                .for_each(|value| value.restore_integer_spellings(numbers)),
            Self::Object(entries) => entries
                .iter_mut()
                .for_each(|(_, value)| value.restore_integer_spellings(numbers)),
            Self::Null | Self::Bool(_) | Self::String(_) | Self::WideSigned(..) | Self::WideUnsigned(..) => {}
        }
    }

    /// Move an explicitly dynamic value into its existing Serde carrier.
    pub(crate) fn into_dynamic(self) -> serde_json::Value {
        use serde_json::Value;

        match self {
            Self::Null => Value::Null,
            Self::Bool(value) => Value::Bool(value),
            Self::Int(value) => Value::from(value),
            Self::Unsigned(value) => Value::from(value),
            Self::Float(value) | Self::WideSigned(_, value) | Self::WideUnsigned(_, value) => Value::from(value),
            Self::String(value) => Value::String(value),
            Self::Array(values) => Value::Array(values.into_iter().map(Self::into_dynamic).collect()),
            Self::Object(entries) => Value::Object(
                entries
                    .into_iter()
                    .map(|(name, value)| (name, value.into_dynamic()))
                    .collect(),
            ),
        }
    }
}

/// Parse the full input, preserving all object occurrences and numeric carrier distinctions.
pub fn parse_json_input(text: &str) -> Result<JsonInput, JsonError> {
    let mut parser = serde_json::Deserializer::from_str(text);
    let mut reconcile = false;
    let mut input = InputVisitor(&mut reconcile)
        .deserialize(&mut parser)
        .map_err(JsonError::from_parse_error)?;
    parser.end().map_err(JsonError::from_parse_error)?;
    if reconcile {
        input.restore_integer_spellings(&mut NumberTokens(text.as_bytes()));
    }
    Ok(input)
}

/// A borrowed cursor over number spellings in one already validated JSON document.
struct NumberTokens<'a>(&'a [u8]);

impl NumberTokens<'_> {
    /// Skip one string, including escaped quotes. The preceding parser already checked its closing delimiter.
    fn skip_string(&mut self) {
        let mut escaped = false;
        let ending = self.0.iter().position(|byte| {
            if escaped {
                escaped = false;
                return false;
            }
            escaped = *byte == b'\\';
            *byte == b'"'
        });
        self.0 = ending.map_or(&[], |index| &self.0[index + 1..]);
    }
}

impl<'a> Iterator for NumberTokens<'a> {
    type Item = &'a [u8];

    /// Read the next input number without decoding strings, allocating a buffer, or checking syntax a second time.
    fn next(&mut self) -> Option<Self::Item> {
        while let Some((&head, tail)) = self.0.split_first() {
            match head {
                b'-' | b'0'..=b'9' => {
                    let length = 1 + tail
                        .iter()
                        .take_while(|byte| matches!(byte, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'))
                        .count();
                    let (token, rest) = self.0.split_at(length);
                    self.0 = rest;
                    return Some(token);
                }
                b'"' => {
                    self.0 = tail;
                    self.skip_string();
                }
                _ => self.0 = tail,
            }
        }
        None
    }
}

struct InputVisitor<'a>(&'a mut bool);

impl<'de> DeserializeSeed<'de> for InputVisitor<'_> {
    type Value = JsonInput;

    /// Use the syntax parser once and retain each supplied value before applying a target type.
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for InputVisitor<'_> {
    type Value = JsonInput;

    /// Describe the syntax boundary to serde when it cannot supply a value.
    fn expecting(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str("a JSON value")
    }

    /// Retain the null marker without a payload allocation.
    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(JsonInput::Null)
    }

    /// Retain a boolean independently of numeric types.
    fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Self::Value, E> {
        Ok(JsonInput::Bool(value))
    }

    /// Retain a signed integer independently of floating-point tokens.
    fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
        Ok(JsonInput::Int(value))
    }

    /// Keep a distinct carrier for a positive value outside Incan's signed range.
    fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
        Ok(i64::try_from(value).map_or(JsonInput::Unsigned(value), JsonInput::Int))
    }

    /// Keep floating syntax distinct even when its value is integral.
    fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Self::Value, E> {
        *self.0 |= (value == 0.0 && value.is_sign_negative())
            || value <= -9_223_372_036_854_775_808.0
            || value >= 18_446_744_073_709_551_616.0;
        Ok(JsonInput::Float(value))
    }

    /// Own the decoded token once so its checked field can take it later.
    fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
        self.visit_string(value.to_owned())
    }

    /// Reuse storage transferred by the syntax parser.
    fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Self::Value, E> {
        Ok(JsonInput::String(value))
    }

    /// Preserve element order and retain the array's owned element payloads.
    fn visit_seq<A: SeqAccess<'de>>(self, mut source: A) -> Result<Self::Value, A::Error> {
        let mut elements = Vec::new();
        while let Some(element) = source.next_element_seed(InputVisitor(self.0))? {
            elements.push(element);
        }
        Ok(JsonInput::Array(elements))
    }

    /// Keep every member occurrence. A map here would erase duplicate positions and input order.
    fn visit_map<A: MapAccess<'de>>(self, mut source: A) -> Result<Self::Value, A::Error> {
        let mut fields = Vec::new();
        while let Some(name) = source.next_key()? {
            let value = source.next_value_seed(InputVisitor(self.0))?;
            fields.push((name, value));
        }
        Ok(JsonInput::Object(fields))
    }
}

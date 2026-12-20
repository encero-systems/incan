//! JSON text conversion with Incan's canonical errors, for compiler-generated code.
//!
//! The native runtime's model values and the `std.data` JSON facade share these helpers, so both raise and return the
//! same canonical errors. They are toolchain-locked implementation details rather than user-facing API.

use serde::{Deserialize, Serialize};

use crate::errors::{json_decode_error_string, raise_json_serialization_error};

/// Serialize a value to JSON or raise Incan's canonical runtime error.
#[must_use]
pub fn stringify_or_raise<T>(value: &T, type_name: &str) -> String
where
    T: Serialize + ?Sized,
{
    match serde_json::to_string(value) {
        Ok(json) => json,
        // The canonical error mirrors Python's `json.dumps` and names the type, not the serializer's reason.
        Err(_) => raise_json_serialization_error(type_name),
    }
}

/// Serialize a value to pretty JSON or raise Incan's canonical runtime error.
#[must_use]
pub fn stringify_pretty_or_raise<T>(value: &T, type_name: &str) -> String
where
    T: Serialize + ?Sized,
{
    match serde_json::to_string_pretty(value) {
        Ok(json) => json,
        // The canonical error mirrors Python's `json.dumps` and names the type, not the serializer's reason.
        Err(_) => raise_json_serialization_error(type_name),
    }
}

/// Decode JSON or return Incan's canonical JSON decode error string.
pub fn parse_or_error<T>(json: &str) -> Result<T, String>
where
    T: for<'de> Deserialize<'de>,
{
    serde_json::from_str(json).map_err(json_decode_error_string)
}

#[cfg(test)]
mod tests {
    use serde::ser::Error as _;
    use serde::{Deserialize, Serialize, Serializer};

    use super::{parse_or_error, stringify_or_raise, stringify_pretty_or_raise};

    struct AlwaysFails;

    impl Serialize for AlwaysFails {
        fn serialize<S: Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
            Err(S::Error::custom("forced failure"))
        }
    }

    #[derive(Debug, Deserialize, PartialEq, Eq)]
    struct Payload {
        value: i64,
    }

    /// Serializable values become compact or pretty JSON text.
    #[test]
    fn serializable_values_become_json_text() {
        assert_eq!(stringify_or_raise(&vec![1, 2, 3], "Vec"), "[1,2,3]");
        assert_eq!(stringify_pretty_or_raise(&vec![1], "Vec"), "[\n  1\n]");
    }

    /// A value the serializer refuses raises the canonical error naming its type.
    #[test]
    #[should_panic(expected = "TypeError: Object of type AlwaysFails is not JSON serializable")]
    fn a_refused_value_raises_the_canonical_serialization_error() {
        let _ = stringify_or_raise(&AlwaysFails, "AlwaysFails");
    }

    /// Valid text decodes, and invalid text returns the canonical decode error string.
    #[test]
    fn json_text_decodes_or_returns_the_canonical_error() -> Result<(), String> {
        assert_eq!(parse_or_error::<Payload>(r#"{"value":42}"#)?, Payload { value: 42 });
        let refused = parse_or_error::<Payload>("not json");
        assert!(refused.is_err_and(|error| error.starts_with("JSONDecodeError: ")));
        Ok(())
    }
}

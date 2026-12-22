//! Carry checker fields as typed Crumb bytes inside an existing serialized envelope. The enclosing format never
//! serializes native-demand fields or positional checker objects as new JSON fields.

use crate::checker_records::{
    CheckedFamily, CheckerFields, decoded_checker_fields, encode_record, from_checker_fields,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Serialize one family's complete typed record, including its native layout demands.
fn serialize<S: Serializer>(fields: &CheckerFields, family: CheckedFamily, serializer: S) -> Result<S::Ok, S::Error> {
    let record =
        from_checker_fields(fields, family).map_err(|error| serde::ser::Error::custom(format!("{error:?}")))?;
    let encoded = encode_record(&record).map_err(|error| serde::ser::Error::custom(format!("{error:?}")))?;
    encoded.serialize(serializer)
}

/// Decode the current typed Crumb schema only and require the enclosing field's exact family.
fn deserialize<'de, D: Deserializer<'de>>(family: CheckedFamily, deserializer: D) -> Result<CheckerFields, D::Error> {
    let encoded = Vec::<u8>::deserialize(deserializer)?;
    let record = crate::checker_records::decoded_record(&encoded)
        .map_err(|error| serde::de::Error::custom(format!("{error:?}")))?;
    if record.family != family {
        return Err(serde::de::Error::custom("checker record family differs"));
    }
    Ok(decoded_checker_fields(&record))
}

/// Bind each existing envelope field to its schema-owned checker family.
macro_rules! family_transport {
    ($name:ident, $family:ident, $docs:literal) => {
        #[doc = $docs]
        pub mod $name {
            use super::{CheckedFamily, CheckerFields, Deserializer, Serializer};

            /// Encode this envelope field as a complete typed Crumb checker record.
            pub fn serialize<S: Serializer>(fields: &CheckerFields, serializer: S) -> Result<S::Ok, S::Error> {
                super::serialize(fields, CheckedFamily::$family, serializer)
            }

            /// Refuse old schemas and another family's payload instead of dropping typed fields.
            pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<CheckerFields, D::Error> {
                super::deserialize(CheckedFamily::$family, deserializer)
            }
        }
    };
}

family_transport!(
    declaration,
    Declaration,
    "Crumb transport of the existing declaration field."
);
family_transport!(local, Local, "Crumb transport of the existing local field.");
family_transport!(final_value, Final, "Crumb transport of the existing final-value field.");

//! Crumb values for compiler-owned library facts with named, versioned fields.

use std::sync::LazyLock;

use internal_models_bindings::{
    crumb_message, description_hash, encode_metadata, invocation_manifest_digest,
    invocation_manifest_hash_projection_description,
};
#[cfg(test)]
use serde::Serialize;
use serde::de::value::{Error, MapDeserializer, SeqDeserializer, StringDeserializer};
use serde::de::{DeserializeOwned, DeserializeSeed, EnumAccess, IntoDeserializer, VariantAccess, Visitor};

const SELECTOR: &[u8] = b"libval\0";
static SCHEMA: LazyLock<Result<Vec<u8>, String>> = LazyLock::new(|| {
    let model = invocation_manifest_hash_projection_description();
    description_hash(&model.metadata, &mut crate::crumb_rows::operation_budget(0)?, false)
        .map(|hash| hash.digest)
        .map_err(|error| crumb_message(&error))
});

pub use incan_semantics_core::executable_representation::project_named_record as project;
pub use internal_models_bindings::{LibraryDesugarer, LibraryHeader, encode_library_header, select_library_header};
pub use internal_models_bindings::{Metadata, MetadataEntry};

/// Return the historical projection schema used by stable semantic digests and refused as a publication format.
pub fn library_fact_value_schema() -> Result<(&'static [u8], &'static [u8]), String> {
    SCHEMA
        .as_ref()
        .map(|digest| (digest.as_slice(), SELECTOR))
        .map_err(Clone::clone)
}

/// Write named checked fields through Crumb's metadata value grammar.
/// The existing field contract supplies the names and alternatives used by the compiler's semantic types.
#[cfg(test)]
pub(crate) fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    canonical_bytes(&project(value)?)
}

/// Restore the selected record's typed fields after the outer family and value schemas have been admitted.
pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    restore(read_value(bytes)?)
}

/// Remove source locations in place while preserving all fields needed for semantics.
pub fn strip_source_positions(value: &mut Metadata) -> bool {
    match value {
        Metadata::Map(fields) => {
            let original = fields.len();
            fields.retain(|field| !source_position_field(&field.key, &field.value));
            let mut changed = original != fields.len();
            for field in fields {
                changed |= strip_source_positions(&mut field.value);
            }
            changed
        }
        Metadata::List(items) => {
            let mut changed = false;
            for item in items {
                changed |= strip_source_positions(item);
            }
            changed
        }
        _ => false,
    }
}

/// The metadata fields the checked API uses for source coordinates.
pub fn source_position_field(key: &str, value: &Metadata) -> bool {
    matches!(key, "span" | "declaration_span")
        || matches!(value, Metadata::Map(fields) if fields.len() == 3
            && ["start", "end", "expansion"].iter().all(|key| fields.iter().any(|field| field.key == *key)))
}

/// Move already admitted metadata into its typed compiler fields.
pub fn restore<T: DeserializeOwned>(value: Metadata) -> Result<T, String> {
    T::deserialize(Facts(value)).map_err(|error| error.to_string())
}

/// Encode the selected canonical fields only as a transient hash input, never as a published record.
pub fn canonical_field_bytes(value: &Metadata) -> Result<Vec<u8>, String> {
    let mut budget = crate::crumb_rows::operation_budget(0)?;
    encode_metadata(value, &mut budget).map_err(|error| crumb_message(&error))
}

/// Apply the native display-name projection to fields already read from the selected declaration.
pub fn restore_projected<T: DeserializeOwned>(
    mut value: Metadata,
    project: &impl Fn(&str) -> Option<String>,
) -> Result<T, String> {
    project_text(&mut value, project);
    restore(value)
}

/// Apply a checked display-name projection to the selected record before restoring its typed value.
/// It translates string values while leaving field names and record keys intact.
pub fn decode_projected<T: DeserializeOwned>(
    bytes: &[u8],
    project: &impl Fn(&str) -> Option<String>,
) -> Result<T, String> {
    restore_projected(read_value(bytes)?, project)
}

/// Replace only text for which the semantic name resolver has a validated alternative.
fn project_text(value: &mut Metadata, project: &impl Fn(&str) -> Option<String>) {
    match value {
        Metadata::Text(text) => {
            if let Some(selected) = project(text) {
                *text = selected;
            }
        }
        Metadata::Map(fields) => fields
            .iter_mut()
            .for_each(|field| project_text(&mut field.value, project)),
        Metadata::List(items) => items.iter_mut().for_each(|item| project_text(item, project)),
        _ => {}
    }
}

/// Consume the historical canonical projection inside its hash boundary. Generic record bytes never escape into a
/// production caller, and the unchanged SHA-256 keeps semantic reuse independent of the stored representation.
pub fn canonical_digest(value: Metadata) -> Result<Vec<u8>, String> {
    invocation_manifest_digest(&value)
}

/// Reconstruct historical bytes only for preservation fixtures. Production callers can obtain their digest only.
#[cfg(test)]
pub fn canonical_bytes(value: &Metadata) -> Result<Vec<u8>, String> {
    use internal_models_bindings::{RowRecord, Value, create_budget, empty_registry, write_rows};

    let mut budget = create_budget(1_073_741_824, 16_777_216, 512).map_err(|error| crumb_message(&error))?;
    let encoded = encode_metadata(value, &mut budget).map_err(|error| crumb_message(&error))?;
    let registry = empty_registry(&mut budget).map_err(|error| crumb_message(&error))?;
    let record = RowRecord {
        key: SELECTOR.to_vec(),
        value: Value::Record(vec![crate::crumb_rows::required_value(
            b"value_",
            Value::Binary(encoded),
        )]),
    };
    write_rows(
        &vec![invocation_manifest_hash_projection_description()],
        &vec![record],
        &registry,
        false,
        &mut budget,
    )
    .map_err(|error| crumb_message(&error))
}

/// Read the Crumb fields for callers that need to normalize the value before computing its hash.
pub fn read_value(bytes: &[u8]) -> Result<Metadata, String> {
    if let Some(value) = crate::library_native_names::metadata(bytes)? {
        return Ok(value);
    }
    if let Some(value) = crate::library_native_paths::metadata(bytes)? {
        return Ok(value);
    }
    if !bytes.starts_with(b"CRMB\x01") {
        if let Some(value) = crate::library_executable_facts::decode(bytes)? {
            return Ok(value);
        }
        if let Some(value) = crate::library_runtime_facts::decode(bytes)? {
            return Ok(value);
        }
        if let Some(value) = crate::library_namespace_facts::decode(bytes)? {
            return Ok(value);
        }
        if let Some(value) = crate::library_type_scope::decode(bytes)? {
            return Ok(value);
        }
        if let Some(value) = crate::library_vocabulary_facts::decode(bytes)? {
            return Ok(value);
        }
        if let Some(value) = crate::rust_fact_sets::decode(bytes)? {
            return Ok(value);
        }
        return crate::library_name_facts::decode(bytes);
    }
    Err("library fact compiler.library.fact-value/1 uses the retired generic record envelope; rebuild the Loaf with the current compiler to publish declared record models".into())
}

/// A checked value selected from one record. Deserialization moves its fields into their semantic owners.
struct Facts(Metadata);

impl<'de> IntoDeserializer<'de, Error> for Facts {
    type Deserializer = Self;

    /// Pass a selected field to the existing typed serde visitor.
    fn into_deserializer(self) -> Self {
        self
    }
}

impl<'de> serde::Deserializer<'de> for Facts {
    type Error = Error;

    /// Decode scalar domains and visit the children of only this selected record.
    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.0 {
            Metadata::Null => visitor.visit_unit(),
            Metadata::Boolean(value) => visitor.visit_bool(value),
            Metadata::Integer(value) => {
                if let Ok(value) = i64::try_from(value) {
                    visitor.visit_i64(value)
                } else if let Ok(value) = u64::try_from(value) {
                    visitor.visit_u64(value)
                } else {
                    Err(invalid("integer is outside the fact schema"))
                }
            }
            Metadata::Text(value) => visitor.visit_string(value),
            Metadata::Binary(value) => {
                let bytes = <[u8; 8]>::try_from(value).map_err(|_| invalid("invalid float width"))?;
                let value = f64::from_le_bytes(bytes);
                if !value.is_finite() {
                    return Err(invalid("non-finite fact number"));
                }
                visitor.visit_f64(value)
            }
            Metadata::List(values) => visitor.visit_seq(SeqDeserializer::new(values.into_iter().map(Facts))),
            Metadata::Map(fields) => visitor.visit_map(MapDeserializer::new(
                fields.into_iter().map(|field| (field.key, Facts(field.value))),
            )),
            Metadata::Symbol(_) => Err(invalid("unresolved fact symbol")),
        }
    }

    /// A null field carries no value. Absent named fields are handled by the selected type's defaults.
    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        if matches!(self.0, Metadata::Null) {
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    /// Use the declared alternative name, preserving the selected variant's payload.
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        match self.0 {
            Metadata::Text(name) => visitor.visit_enum(Alternative {
                name,
                value: Metadata::Null,
            }),
            Metadata::Map(fields) => {
                let Ok([MetadataEntry { key: name, value }]) = <[MetadataEntry; 1]>::try_from(fields) else {
                    return Err(invalid("expected one named fact alternative"));
                };
                visitor.visit_enum(Alternative { name, value })
            }
            _ => Err(invalid("expected a named fact alternative")),
        }
    }

    /// Admit a nominal wrapper through the selected type's ordinary newtype visitor.
    fn deserialize_newtype_struct<V: Visitor<'de>>(self, _name: &'static str, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf unit unit_struct
        seq tuple tuple_struct map struct identifier ignored_any
    }
}

/// The selected enum alternative and its owned checked fields.
struct Alternative {
    name: String,
    value: Metadata,
}

impl<'de> EnumAccess<'de> for Alternative {
    type Error = Error;
    type Variant = Facts;

    /// Let the checked type validate the alternative name before it uses the fields.
    fn variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<(S::Value, Facts), Error> {
        let variant = seed.deserialize(StringDeserializer::<Error>::new(self.name))?;
        Ok((variant, Facts(self.value)))
    }
}

impl<'de> VariantAccess<'de> for Facts {
    type Error = Error;

    /// A fieldless alternative must have an empty payload.
    fn unit_variant(self) -> Result<(), Error> {
        serde::Deserialize::deserialize(self)
    }

    /// Move one selected alternative into its typed value.
    fn newtype_variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<S::Value, Error> {
        seed.deserialize(self)
    }

    /// Visit the alternative's ordered payload fields.
    fn tuple_variant<V: Visitor<'de>>(self, length: usize, visitor: V) -> Result<V::Value, Error> {
        serde::Deserializer::deserialize_tuple(self, length, visitor)
    }

    /// Visit the alternative's named payload fields.
    fn struct_variant<V: Visitor<'de>>(self, fields: &'static [&'static str], visitor: V) -> Result<V::Value, Error> {
        serde::Deserializer::deserialize_struct(self, "", fields, visitor)
    }
}

/// Describe a refused field without printing the payload.
fn invalid(message: &str) -> Error {
    serde::de::Error::custom(message)
}

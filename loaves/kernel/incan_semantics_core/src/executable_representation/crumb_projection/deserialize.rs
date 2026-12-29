//! Restore checked Rust owners from independently admitted Crumb metadata values.

use incan_crumb_codec::crumb::rows::Meta;
use serde::de::value::{MapDeserializer, SeqDeserializer, StringDeserializer};
use serde::de::{DeserializeSeed, EnumAccess, IntoDeserializer, VariantAccess, Visitor};

use super::ProjectionError;

/// The selected, owned field projection of one checked record.
pub(super) struct Restore(pub(super) Meta);

impl<'de> IntoDeserializer<'de, ProjectionError> for Restore {
    type Deserializer = Self;

    /// Transfer the selected value into the standard serde collection visitor.
    fn into_deserializer(self) -> Self {
        self
    }
}

macro_rules! integer_reader {
    ($($method:ident => $visit:ident: $type:ty),+ $(,)?) => {$(
        /// Range-check the admitted metadata integer at its destination width.
        fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ProjectionError> {
            let Meta::Integer(value) = self.0 else { return Err(invalid("integer")); };
            visitor.$visit(<$type>::try_from(value).map_err(|_| invalid("integer width"))?)
        }
    )+};
}

impl<'de> serde::Deserializer<'de> for Restore {
    type Error = ProjectionError;

    /// Project primitives and named metadata fields for serde's dynamically selected receivers.
    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ProjectionError> {
        match self.0 {
            Meta::Null => visitor.visit_unit(),
            Meta::Boolean(value) => visitor.visit_bool(value),
            Meta::Integer(value) => {
                if let Ok(value) = i64::try_from(value) {
                    visitor.visit_i64(value)
                } else if let Ok(value) = u64::try_from(value) {
                    visitor.visit_u64(value)
                } else {
                    visitor.visit_i128(value)
                }
            }
            Meta::Text(value) => visitor.visit_string(value),
            Meta::Binary(value) => visitor.visit_byte_buf(value),
            Meta::Symbol(_) => Err(invalid("value, found metadata symbol")),
            Meta::List(values) => visitor.visit_seq(SeqDeserializer::new(values.into_iter().map(Restore))),
            Meta::Map(fields) => named(fields, visitor),
        }
    }

    integer_reader! {
        deserialize_i8 => visit_i8: i8, deserialize_i16 => visit_i16: i16, deserialize_i32 => visit_i32: i32,
        deserialize_i64 => visit_i64: i64, deserialize_i128 => visit_i128: i128,
        deserialize_u8 => visit_u8: u8, deserialize_u16 => visit_u16: u16, deserialize_u32 => visit_u32: u32,
        deserialize_u64 => visit_u64: u64,
    }

    /// The wide unsigned carrier retains its entire domain, independently of JSON number limits.
    fn deserialize_u128<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ProjectionError> {
        match self.0 {
            Meta::Integer(value) => visitor.visit_u128(u128::try_from(value).map_err(|_| invalid("unsigned integer"))?),
            Meta::Binary(value) => {
                let bytes = <[u8; 16]>::try_from(value).map_err(|_| invalid("wide unsigned integer"))?;
                let number = u128::from_le_bytes(bytes);
                if i128::try_from(number).is_ok() {
                    return Err(invalid("canonical wide unsigned integer"));
                }
                visitor.visit_u128(number)
            }
            _ => Err(invalid("wide unsigned integer")),
        }
    }

    /// Reconstruct the compiler's exact 32-bit floating-point value.
    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ProjectionError> {
        let Meta::Binary(value) = self.0 else {
            return Err(invalid("f32 bits"));
        };
        let bits = <[u8; 4]>::try_from(value).map_err(|_| invalid("f32 width"))?;
        visitor.visit_f32(f32::from_le_bytes(bits))
    }

    /// Reconstruct the compiler's exact 64-bit floating-point value.
    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ProjectionError> {
        let Meta::Binary(value) = self.0 else {
            return Err(invalid("f64 bits"));
        };
        let bits = <[u8; 8]>::try_from(value).map_err(|_| invalid("f64 width"))?;
        visitor.visit_f64(f64::from_le_bytes(bits))
    }

    /// Preserve the distinction between absent and a present value with an empty child.
    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ProjectionError> {
        match self.0 {
            Meta::Null => visitor.visit_none(),
            Meta::List(values) => {
                let Ok([value]) = <[Meta; 1]>::try_from(values) else {
                    return Err(invalid("optional value"));
                };
                visitor.visit_some(Restore(value))
            }
            _ => Err(invalid("optional value")),
        }
    }

    /// Pass the selected value through a newtype's declared validation boundary.
    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, ProjectionError> {
        visitor.visit_newtype_struct(self)
    }

    /// Restore the checked ordering of field lists and executable statements.
    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ProjectionError> {
        let values = match self.0 {
            Meta::List(values) => values,
            Meta::Binary(bytes) => bytes.into_iter().map(|byte| Meta::Integer(i128::from(byte))).collect(),
            _ => return Err(invalid("sequence")),
        };
        visitor.visit_seq(SeqDeserializer::new(values.into_iter().map(Restore)))
    }

    /// Validate anonymous fixed-size field products before handing them to the destination.
    fn deserialize_tuple<V: Visitor<'de>>(self, length: usize, visitor: V) -> Result<V::Value, ProjectionError> {
        let values = match self.0 {
            Meta::List(values) => values,
            Meta::Binary(bytes) => bytes.into_iter().map(|byte| Meta::Integer(i128::from(byte))).collect(),
            _ => return Err(invalid("tuple")),
        };
        if values.len() != length {
            return Err(invalid("tuple length"));
        }
        visitor.visit_seq(SeqDeserializer::new(values.into_iter().map(Restore)))
    }

    /// Restore the fixed field sequence of a tuple struct.
    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        length: usize,
        visitor: V,
    ) -> Result<V::Value, ProjectionError> {
        self.deserialize_tuple(length, visitor)
    }

    /// Return structured keys intact, while allowing serde flattening to select an ordinary named map.
    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ProjectionError> {
        match self.0 {
            Meta::Map(fields) => named(fields, visitor),
            Meta::List(entries) => {
                let pairs = entries
                    .into_iter()
                    .map(|entry| {
                        let Meta::List(elements) = entry else {
                            return Err(invalid("map entry"));
                        };
                        let Ok([key, value]) = <[Meta; 2]>::try_from(elements) else {
                            return Err(invalid("map pair"));
                        };
                        Ok((Restore(key), Restore(value)))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                visitor.visit_map(MapDeserializer::new(pairs.into_iter()))
            }
            _ => Err(invalid("map")),
        }
    }

    /// Bind checked struct fields by their stored names, independent of in-memory field offsets.
    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, ProjectionError> {
        let Meta::Map(fields) = self.0 else {
            return Err(invalid("named fields"));
        };
        named(fields, visitor)
    }

    /// Restore the named alternative before interpreting any payload fields.
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, ProjectionError> {
        let Meta::List(values) = self.0 else {
            return Err(invalid("variant"));
        };
        let Ok([Meta::Text(name), value]) = <[Meta; 2]>::try_from(values) else {
            return Err(invalid("variant pair"));
        };
        visitor.visit_enum(Alternative { name, value })
    }

    /// Keep the native rather than the human-readable wire profile on both sides of serde.
    fn is_human_readable(&self) -> bool {
        false
    }

    serde::forward_to_deserialize_any! { bool char str string bytes byte_buf unit unit_struct identifier ignored_any }
}

/// Restore the fields of a checked named model through serde's ordinary map visitor.
fn named<'de, V: Visitor<'de>>(fields: Vec<(String, Meta)>, visitor: V) -> Result<V::Value, ProjectionError> {
    let fields = fields.into_iter().map(|(name, value)| (name, Restore(value)));
    visitor.visit_map(MapDeserializer::new(fields))
}

/// The explicit name and payload of a checked enum alternative.
struct Alternative {
    name: String,
    value: Meta,
}

impl<'de> EnumAccess<'de> for Alternative {
    type Error = ProjectionError;
    type Variant = Restore;

    /// Let the destination enum validate the exact variant name, then give it the selected payload.
    fn variant_seed<V: DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Restore), ProjectionError> {
        let variant = seed.deserialize(StringDeserializer::<ProjectionError>::new(self.name))?;
        Ok((variant, Restore(self.value)))
    }
}

impl<'de> VariantAccess<'de> for Restore {
    type Error = ProjectionError;

    /// A unit alternative carries exactly the empty value.
    fn unit_variant(self) -> Result<(), ProjectionError> {
        if !matches!(self.0, Meta::Null) {
            return Err(invalid("empty variant payload"));
        }
        Ok(())
    }

    /// Give a newtype alternative the original payload, with no intermediate display conversion.
    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, ProjectionError> {
        seed.deserialize(self)
    }

    /// Restore the typed fields of a tuple alternative in order.
    fn tuple_variant<V: Visitor<'de>>(self, length: usize, visitor: V) -> Result<V::Value, ProjectionError> {
        serde::Deserializer::deserialize_tuple(self, length, visitor)
    }

    /// Restore the typed fields of a named alternative.
    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, ProjectionError> {
        serde::Deserializer::deserialize_struct(self, "", fields, visitor)
    }
}

/// Explain a refused checked value without printing its payload.
fn invalid(expected: &str) -> ProjectionError {
    ProjectionError(format!("expected executable {expected}"))
}

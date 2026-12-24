//! Adapt kernel-owned checked types to the standard Crumb metadata grammar.

use incan_crumb_codec::crumb::rows::Meta;
use serde::Serialize;
use serde::ser::{
    SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple, SerializeTupleStruct,
    SerializeTupleVariant,
};

use super::ProjectionError;

/// Project checked fields directly into Crumb metadata. The named profile retains the existing externally
/// tagged field contract used by library facts. The executable profile also preserves arbitrary map keys.
pub(super) struct Project<const NAMED: bool>;

macro_rules! signed_or_small_unsigned {
    ($($method:ident: $type:ty),+ $(,)?) => {$(
        /// Retain the source integer in Crumb's signed metadata carrier.
        fn $method(self, value: $type) -> Result<Self::Ok, Self::Error> {
            Ok(Meta::Integer(i128::from(value)))
        }
    )+};
}

impl<const NAMED: bool> serde::Serializer for Project<NAMED> {
    type Ok = Meta;
    type Error = ProjectionError;
    type SerializeSeq = Sequence<NAMED>;
    type SerializeTuple = Sequence<NAMED>;
    type SerializeTupleStruct = Sequence<NAMED>;
    type SerializeTupleVariant = Sequence<NAMED>;
    type SerializeMap = Entries<NAMED>;
    type SerializeStruct = Fields<NAMED>;
    type SerializeStructVariant = Fields<NAMED>;

    signed_or_small_unsigned! {
        serialize_i8: i8, serialize_i16: i16, serialize_i32: i32, serialize_i64: i64, serialize_i128: i128,
        serialize_u8: u8, serialize_u16: u16, serialize_u32: u32, serialize_u64: u64,
    }

    /// Use the unsigned binary carrier only when a value cannot fit the metadata integer domain.
    fn serialize_u128(self, value: u128) -> Result<Meta, ProjectionError> {
        Ok(i128::try_from(value).map_or_else(|_| Meta::Binary(value.to_le_bytes().to_vec()), Meta::Integer))
    }

    /// Preserve the assigned float width and all its IEEE bits.
    fn serialize_f32(self, value: f32) -> Result<Meta, ProjectionError> {
        if NAMED {
            self.serialize_f64(f64::from(value))
        } else {
            Ok(Meta::Binary(value.to_le_bytes().to_vec()))
        }
    }

    /// Preserve signed zeros, infinities and other exact constant bit patterns.
    fn serialize_f64(self, value: f64) -> Result<Meta, ProjectionError> {
        if NAMED && !value.is_finite() {
            return Ok(Meta::Null);
        }
        Ok(Meta::Binary(value.to_le_bytes().to_vec()))
    }

    /// Keep a boolean in its own logical domain.
    fn serialize_bool(self, value: bool) -> Result<Meta, ProjectionError> {
        Ok(Meta::Boolean(value))
    }

    /// Carry one Unicode scalar as text.
    fn serialize_char(self, value: char) -> Result<Meta, ProjectionError> {
        Ok(Meta::Text(value.to_string()))
    }

    /// Retain the exact source text.
    fn serialize_str(self, value: &str) -> Result<Meta, ProjectionError> {
        Ok(Meta::Text(value.to_owned()))
    }

    /// Retain byte strings without spelling them as text or integers.
    fn serialize_bytes(self, value: &[u8]) -> Result<Meta, ProjectionError> {
        if NAMED {
            return Ok(Meta::List(
                value.iter().map(|&byte| Meta::Integer(i128::from(byte))).collect(),
            ));
        }
        Ok(Meta::Binary(value.to_vec()))
    }

    /// The empty option has no child.
    fn serialize_none(self) -> Result<Meta, ProjectionError> {
        Ok(Meta::Null)
    }

    /// Keep a present option distinct even when its child itself has an empty value.
    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<Meta, ProjectionError> {
        let value = value.serialize(Project::<NAMED>)?;
        Ok(if NAMED { value } else { Meta::List(vec![value]) })
    }

    /// A unit value has no stored fields.
    fn serialize_unit(self) -> Result<Meta, ProjectionError> {
        Ok(Meta::Null)
    }

    /// The caller's model determines the name of a fieldless struct.
    fn serialize_unit_struct(self, _name: &'static str) -> Result<Meta, ProjectionError> {
        self.serialize_unit()
    }

    /// Identify an enum alternative by its name rather than its source ordinal.
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<Meta, ProjectionError> {
        Ok(if NAMED {
            Meta::Text(variant.to_owned())
        } else {
            tagged::<NAMED>(variant, Meta::Null)
        })
    }

    /// A nominal wrapper leaves its payload in the declared field domain.
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<Meta, ProjectionError> {
        value.serialize(Project::<NAMED>)
    }

    /// Preserve the enum alternative and its independent payload.
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<Meta, ProjectionError> {
        Ok(tagged::<NAMED>(variant, value.serialize(Project::<NAMED>)?))
    }

    /// Preserve sequence order, including for checked parameter and statement lists.
    fn serialize_seq(self, length: Option<usize>) -> Result<Sequence<NAMED>, ProjectionError> {
        Ok(Sequence::new(length.unwrap_or_default(), None))
    }

    /// The containing model owns a tuple's fixed number and types of fields.
    fn serialize_tuple(self, length: usize) -> Result<Sequence<NAMED>, ProjectionError> {
        Ok(Sequence::new(length, None))
    }

    /// Preserve a tuple struct's declared field positions.
    fn serialize_tuple_struct(self, _name: &'static str, length: usize) -> Result<Sequence<NAMED>, ProjectionError> {
        self.serialize_tuple(length)
    }

    /// Preserve the named alternative and the order of its fields.
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        length: usize,
    ) -> Result<Sequence<NAMED>, ProjectionError> {
        Ok(Sequence::new(length, Some(variant)))
    }

    /// Arbitrary map keys keep their typed values, including canonical declaration identities.
    fn serialize_map(self, length: Option<usize>) -> Result<Entries<NAMED>, ProjectionError> {
        Ok(Entries {
            values: Vec::with_capacity(if NAMED { 0 } else { length.unwrap_or_default() }),
            named: Vec::with_capacity(if NAMED { length.unwrap_or_default() } else { 0 }),
            key: None,
        })
    }

    /// Give named fields the metadata map's canonical ordering.
    fn serialize_struct(self, _name: &'static str, length: usize) -> Result<Fields<NAMED>, ProjectionError> {
        Ok(Fields {
            values: Vec::with_capacity(length),
            variant: None,
        })
    }

    /// Keep a named alternative around its named fields.
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        length: usize,
    ) -> Result<Fields<NAMED>, ProjectionError> {
        Ok(Fields {
            values: Vec::with_capacity(length),
            variant: Some(variant),
        })
    }

    /// Keep a type's established named fields when it has separate public and native shapes.
    fn is_human_readable(&self) -> bool {
        NAMED
    }
}

/// Carry the alternative's name with its payload under the selected field contract.
fn tagged<const NAMED: bool>(name: &str, value: Meta) -> Meta {
    if NAMED {
        return Meta::Map(vec![(name.to_owned(), value)]);
    }
    Meta::List(vec![Meta::Text(name.to_owned()), value])
}

/// Ordered children, optionally wrapped in their enclosing enum alternative.
pub(super) struct Sequence<const NAMED: bool> {
    values: Vec<Meta>,
    variant: Option<&'static str>,
}

impl<const NAMED: bool> Sequence<NAMED> {
    /// Reserve exactly the supplied sequence capacity.
    fn new(length: usize, variant: Option<&'static str>) -> Self {
        Self {
            values: Vec::with_capacity(length),
            variant,
        }
    }

    /// Move the children into their Crumb list and wrap an enum alternative when needed.
    fn finish(self) -> Meta {
        let values = Meta::List(self.values);
        if let Some(variant) = self.variant {
            tagged::<NAMED>(variant, values)
        } else {
            values
        }
    }
}

impl<const NAMED: bool> SerializeSeq for Sequence<NAMED> {
    type Ok = Meta;
    type Error = ProjectionError;

    /// Serialize each child once, in source sequence order.
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), ProjectionError> {
        self.values.push(value.serialize(Project::<NAMED>)?);
        Ok(())
    }

    /// Complete the list without traversing it a second time.
    fn end(self) -> Result<Meta, ProjectionError> {
        Ok(self.finish())
    }
}

macro_rules! ordered {
    ($($trait:ident: $method:ident),+ $(,)?) => {$(
        impl<const NAMED: bool> $trait for Sequence<NAMED> {
            type Ok = Meta;
            type Error = ProjectionError;

            /// Preserve the next checked field's position.
            fn $method<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), ProjectionError> {
                SerializeSeq::serialize_element(self, value)
            }

            /// Complete the ordered value under its declared shape.
            fn end(self) -> Result<Meta, ProjectionError> { Ok(self.finish()) }
        }
    )+};
}

ordered!(SerializeTuple: serialize_element, SerializeTupleStruct: serialize_field, SerializeTupleVariant: serialize_field);

/// Named struct fields and their enclosing enum alternative, if any.
pub(super) struct Fields<const NAMED: bool> {
    values: Vec<(String, Meta)>,
    variant: Option<&'static str>,
}

impl<const NAMED: bool> SerializeStruct for Fields<NAMED> {
    type Ok = Meta;
    type Error = ProjectionError;

    /// Make the field name part of the stored value so a consumer only needs the declared model.
    fn serialize_field<T: ?Sized + Serialize>(&mut self, key: &'static str, value: &T) -> Result<(), ProjectionError> {
        self.values.push((key.to_owned(), value.serialize(Project::<NAMED>)?));
        Ok(())
    }

    /// Complete the named value and preserve the alternative which selected those fields.
    fn end(self) -> Result<Meta, ProjectionError> {
        let values = Meta::Map(self.values);
        Ok(if let Some(variant) = self.variant {
            tagged::<NAMED>(variant, values)
        } else {
            values
        })
    }
}

impl<const NAMED: bool> SerializeStructVariant for Fields<NAMED> {
    type Ok = Meta;
    type Error = ProjectionError;

    /// Project the alternative's named field under the same field contract as any record.
    fn serialize_field<T: ?Sized + Serialize>(&mut self, key: &'static str, value: &T) -> Result<(), ProjectionError> {
        SerializeStruct::serialize_field(self, key, value)
    }

    /// Complete the tagged named value.
    fn end(self) -> Result<Meta, ProjectionError> {
        SerializeStruct::end(self)
    }
}

/// A sequence of key/value pairs preserves nontext map keys and the producer's deterministic traversal.
pub(super) struct Entries<const NAMED: bool> {
    values: Vec<Meta>,
    named: Vec<(String, Meta)>,
    key: Option<Meta>,
}

impl<const NAMED: bool> SerializeMap for Entries<NAMED> {
    type Ok = Meta;
    type Error = ProjectionError;

    /// Hold a typed key only until its value is available.
    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), ProjectionError> {
        if self.key.is_some() {
            return Err(ProjectionError("missing checked map value".into()));
        }
        self.key = Some(key.serialize(Project::<NAMED>)?);
        Ok(())
    }

    /// Move one whole pair into the ordered map representation.
    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), ProjectionError> {
        let key = self
            .key
            .take()
            .ok_or_else(|| ProjectionError("missing checked map key".into()))?;
        let value = value.serialize(Project::<NAMED>)?;
        if NAMED {
            self.named.push((named_map_key(key)?, value));
        } else {
            self.values.push(Meta::List(vec![key, value]));
        }
        Ok(())
    }

    /// Reject a dangling key rather than publishing an incomplete record.
    fn end(self) -> Result<Meta, ProjectionError> {
        if self.key.is_some() {
            return Err(ProjectionError("unfinished checked map entry".into()));
        }
        Ok(if NAMED {
            Meta::Map(self.named)
        } else {
            Meta::List(self.values)
        })
    }
}

/// Admit the scalar keys the named field contract can restore from a metadata map.
fn named_map_key(value: Meta) -> Result<String, ProjectionError> {
    match value {
        Meta::Text(value) => Ok(value),
        Meta::Integer(value) => Ok(value.to_string()),
        Meta::Boolean(value) => Ok(value.to_string()),
        _ => Err(ProjectionError("expected a scalar library fact key".into())),
    }
}

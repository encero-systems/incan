//! Adapt kernel-owned checked types to the standard Crumb metadata grammar.

use internal_models_bindings::{Metadata, MetadataEntry};
use serde::Serialize;
use serde::ser::{
    SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple, SerializeTupleStruct,
    SerializeTupleVariant,
};

use super::ProjectionError;

/// The kernel's serde boundary retains names and complete integer and floating-point representations.
pub(super) struct Project;

macro_rules! signed_or_small_unsigned {
    ($($method:ident: $type:ty),+ $(,)?) => {$(
        /// Retain the source integer in Crumb's signed metadata carrier.
        fn $method(self, value: $type) -> Result<Self::Ok, Self::Error> {
            Ok(Metadata::Integer(i128::from(value)))
        }
    )+};
}

impl serde::Serializer for Project {
    type Ok = Metadata;
    type Error = ProjectionError;
    type SerializeSeq = Sequence;
    type SerializeTuple = Sequence;
    type SerializeTupleStruct = Sequence;
    type SerializeTupleVariant = Sequence;
    type SerializeMap = Entries;
    type SerializeStruct = Fields;
    type SerializeStructVariant = Fields;

    signed_or_small_unsigned! {
        serialize_i8: i8, serialize_i16: i16, serialize_i32: i32, serialize_i64: i64, serialize_i128: i128,
        serialize_u8: u8, serialize_u16: u16, serialize_u32: u32, serialize_u64: u64,
    }

    /// Use the unsigned binary carrier only when a value cannot fit the metadata integer domain.
    fn serialize_u128(self, value: u128) -> Result<Metadata, ProjectionError> {
        Ok(i128::try_from(value).map_or_else(|_| Metadata::Binary(value.to_le_bytes().to_vec()), Metadata::Integer))
    }

    /// Preserve the assigned float width and all its IEEE bits.
    fn serialize_f32(self, value: f32) -> Result<Metadata, ProjectionError> {
        Ok(Metadata::Binary(value.to_le_bytes().to_vec()))
    }

    /// Preserve signed zeros, infinities and other exact constant bit patterns.
    fn serialize_f64(self, value: f64) -> Result<Metadata, ProjectionError> {
        Ok(Metadata::Binary(value.to_le_bytes().to_vec()))
    }

    /// Keep a boolean in its own logical domain.
    fn serialize_bool(self, value: bool) -> Result<Metadata, ProjectionError> {
        Ok(Metadata::Boolean(value))
    }

    /// Carry one Unicode scalar as text.
    fn serialize_char(self, value: char) -> Result<Metadata, ProjectionError> {
        Ok(Metadata::Text(value.to_string()))
    }

    /// Retain the exact source text.
    fn serialize_str(self, value: &str) -> Result<Metadata, ProjectionError> {
        Ok(Metadata::Text(value.to_owned()))
    }

    /// Retain byte strings without spelling them as text or integers.
    fn serialize_bytes(self, value: &[u8]) -> Result<Metadata, ProjectionError> {
        Ok(Metadata::Binary(value.to_vec()))
    }

    /// The empty option has no child.
    fn serialize_none(self) -> Result<Metadata, ProjectionError> {
        Ok(Metadata::Null)
    }

    /// Keep a present option distinct even when its child itself has an empty value.
    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<Metadata, ProjectionError> {
        Ok(Metadata::List(vec![value.serialize(Project)?]))
    }

    /// A unit value has no stored fields.
    fn serialize_unit(self) -> Result<Metadata, ProjectionError> {
        Ok(Metadata::Null)
    }

    /// The caller's model determines the name of a fieldless struct.
    fn serialize_unit_struct(self, _name: &'static str) -> Result<Metadata, ProjectionError> {
        self.serialize_unit()
    }

    /// Identify an enum alternative by its name rather than its source ordinal.
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<Metadata, ProjectionError> {
        Ok(tagged(variant, Metadata::Null))
    }

    /// A nominal wrapper leaves its payload in the declared field domain.
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<Metadata, ProjectionError> {
        value.serialize(Project)
    }

    /// Preserve the enum alternative and its independent payload.
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<Metadata, ProjectionError> {
        Ok(tagged(variant, value.serialize(Project)?))
    }

    /// Preserve sequence order, including for checked parameter and statement lists.
    fn serialize_seq(self, length: Option<usize>) -> Result<Sequence, ProjectionError> {
        Ok(Sequence::new(length.unwrap_or_default(), None))
    }

    /// The containing model owns a tuple's fixed number and types of fields.
    fn serialize_tuple(self, length: usize) -> Result<Sequence, ProjectionError> {
        Ok(Sequence::new(length, None))
    }

    /// Preserve a tuple struct's declared field positions.
    fn serialize_tuple_struct(self, _name: &'static str, length: usize) -> Result<Sequence, ProjectionError> {
        self.serialize_tuple(length)
    }

    /// Preserve the named alternative and the order of its fields.
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        length: usize,
    ) -> Result<Sequence, ProjectionError> {
        Ok(Sequence::new(length, Some(variant)))
    }

    /// Arbitrary map keys keep their typed values, including canonical declaration identities.
    fn serialize_map(self, length: Option<usize>) -> Result<Entries, ProjectionError> {
        Ok(Entries {
            values: Vec::with_capacity(length.unwrap_or_default()),
            key: None,
        })
    }

    /// Give named fields the metadata map's canonical ordering.
    fn serialize_struct(self, _name: &'static str, length: usize) -> Result<Fields, ProjectionError> {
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
    ) -> Result<Fields, ProjectionError> {
        Ok(Fields {
            values: Vec::with_capacity(length),
            variant: Some(variant),
        })
    }

    /// Use the native data contract rather than a type's human-readable projection.
    fn is_human_readable(&self) -> bool {
        false
    }
}

/// A variant name and its payload travel together in a fixed pair.
fn tagged(name: &str, value: Metadata) -> Metadata {
    Metadata::List(vec![Metadata::Text(name.to_owned()), value])
}

/// Ordered children, optionally wrapped in their enclosing enum alternative.
pub(super) struct Sequence {
    values: Vec<Metadata>,
    variant: Option<&'static str>,
}

impl Sequence {
    /// Reserve exactly the supplied sequence capacity.
    fn new(length: usize, variant: Option<&'static str>) -> Self {
        Self {
            values: Vec::with_capacity(length),
            variant,
        }
    }

    /// Move the children into their Crumb list and wrap an enum alternative when needed.
    fn finish(self) -> Metadata {
        let values = Metadata::List(self.values);
        if let Some(variant) = self.variant {
            tagged(variant, values)
        } else {
            values
        }
    }
}

impl SerializeSeq for Sequence {
    type Ok = Metadata;
    type Error = ProjectionError;

    /// Serialize each child once, in source sequence order.
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), ProjectionError> {
        self.values.push(value.serialize(Project)?);
        Ok(())
    }

    /// Complete the list without traversing it a second time.
    fn end(self) -> Result<Metadata, ProjectionError> {
        Ok(self.finish())
    }
}

macro_rules! ordered {
    ($($trait:ident: $method:ident),+ $(,)?) => {$(
        impl $trait for Sequence {
            type Ok = Metadata;
            type Error = ProjectionError;

            /// Preserve the next checked field's position.
            fn $method<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), ProjectionError> {
                SerializeSeq::serialize_element(self, value)
            }

            /// Complete the ordered value under its declared shape.
            fn end(self) -> Result<Metadata, ProjectionError> { Ok(self.finish()) }
        }
    )+};
}

ordered!(SerializeTuple: serialize_element, SerializeTupleStruct: serialize_field, SerializeTupleVariant: serialize_field);

/// Named struct fields and their enclosing enum alternative, if any.
pub(super) struct Fields {
    values: Vec<MetadataEntry>,
    variant: Option<&'static str>,
}

impl SerializeStruct for Fields {
    type Ok = Metadata;
    type Error = ProjectionError;

    /// Make the field name part of the stored value so a consumer only needs the declared model.
    fn serialize_field<T: ?Sized + Serialize>(&mut self, key: &'static str, value: &T) -> Result<(), ProjectionError> {
        self.values.push(MetadataEntry {
            key: key.to_owned(),
            value: value.serialize(Project)?,
        });
        Ok(())
    }

    /// Complete the named value and preserve the alternative which selected those fields.
    fn end(self) -> Result<Metadata, ProjectionError> {
        let values = Metadata::Map(self.values);
        Ok(if let Some(variant) = self.variant {
            tagged(variant, values)
        } else {
            values
        })
    }
}

impl SerializeStructVariant for Fields {
    type Ok = Metadata;
    type Error = ProjectionError;

    /// Project the alternative's named field under the same field contract as any record.
    fn serialize_field<T: ?Sized + Serialize>(&mut self, key: &'static str, value: &T) -> Result<(), ProjectionError> {
        SerializeStruct::serialize_field(self, key, value)
    }

    /// Complete the tagged named value.
    fn end(self) -> Result<Metadata, ProjectionError> {
        SerializeStruct::end(self)
    }
}

/// A sequence of key/value pairs preserves nontext map keys and the producer's deterministic traversal.
pub(super) struct Entries {
    values: Vec<Metadata>,
    key: Option<Metadata>,
}

impl SerializeMap for Entries {
    type Ok = Metadata;
    type Error = ProjectionError;

    /// Hold a typed key only until its value is available.
    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), ProjectionError> {
        if self.key.is_some() {
            return Err(ProjectionError("missing checked map value".into()));
        }
        self.key = Some(key.serialize(Project)?);
        Ok(())
    }

    /// Move one whole pair into the ordered map representation.
    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), ProjectionError> {
        let key = self
            .key
            .take()
            .ok_or_else(|| ProjectionError("missing checked map key".into()))?;
        self.values.push(Metadata::List(vec![key, value.serialize(Project)?]));
        Ok(())
    }

    /// Reject a dangling key rather than publishing an incomplete record.
    fn end(self) -> Result<Metadata, ProjectionError> {
        if self.key.is_some() {
            return Err(ProjectionError("unfinished checked map entry".into()));
        }
        Ok(Metadata::List(self.values))
    }
}

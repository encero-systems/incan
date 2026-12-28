//! Compile the function codec's shape descriptions for positioned modules.

use std::sync::OnceLock;

use sha2::{Digest, Sha256};

use super::schema_body_records::{EXTERNAL_FUNCTION_ITEM, SHAPE_BODY_RECORDS_STORED_TYPE};
use super::schema_function_records::{
    CALL_BORROWING_CLOSURE_ONCE, CALL_LENDING_CLOSURE, CALL_NATIVE_CLOSURE_ONCE,
    SHAPE_FUNCTION_RECORDS_STORED_FUNCTION, SHAPE_FUNCTION_RECORDS_STORED_TARGET, SHAPE_METADATA,
};
use super::schema_layout_type_records::{
    BORROWING_CLOSURE_ONCE, CLOSURE, EXCLUSIVE_CLOSURE, HASHED_ITERATOR, LENDING_CLOSURE, LENDING_CLOSURE_REF,
    NATIVE_CLOSURE_ONCE, SHAPE_LAYOUT_TYPE_RECORDS_STORED_LAYOUT_LIST_LEAF,
    SHAPE_LAYOUT_TYPE_RECORDS_STORED_LAYOUT_PLAN_TYPE, SHAPE_LAYOUT_TYPE_RECORDS_STORED_LAYOUT_TUPLE_ELEMENT,
};
use super::wire_schema::STORED_FUNCTION_SCHEMA;
use crate::wire::{Shape, ShapeBody, ShapeField};

/// Append-only module revisions keep the original tags and digest for values using only earlier alternatives. Every
/// appended alternative is named here with the revision that admits it; one left out would join `Original` and change
/// every earlier digest, and with the stored-protocol digest every positioned interface module's address.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Revision {
    Original,
    StoredProtocol,
    Callable,
    BorrowingOnce,
    ExternalItem,
    NativeOnce,
}

impl Revision {
    const ALL: [Self; 6] = [
        Self::Original,
        Self::StoredProtocol,
        Self::Callable,
        Self::BorrowingOnce,
        Self::ExternalItem,
        Self::NativeOnce,
    ];

    /// Identify the first module revision that admits this alternative in its owning shape.
    fn for_alternative(shape: &Shape, identity: &[u8]) -> Self {
        if [SHAPE_METADATA, HASHED_ITERATOR].contains(&identity) {
            return Self::StoredProtocol;
        }
        let aggregate = shape.selector == SHAPE_LAYOUT_TYPE_RECORDS_STORED_LAYOUT_LIST_LEAF.selector
            || shape.selector == SHAPE_LAYOUT_TYPE_RECORDS_STORED_LAYOUT_TUPLE_ELEMENT.selector;
        if [CALL_LENDING_CLOSURE, LENDING_CLOSURE, LENDING_CLOSURE_REF].contains(&identity)
            || (aggregate && [CLOSURE, EXCLUSIVE_CLOSURE].contains(&identity))
        {
            return Self::Callable;
        }
        if [CALL_BORROWING_CLOSURE_ONCE, BORROWING_CLOSURE_ONCE].contains(&identity) {
            return Self::BorrowingOnce;
        }
        if identity == EXTERNAL_FUNCTION_ITEM {
            return Self::ExternalItem;
        }
        if [NATIVE_CLOSURE_ONCE, CALL_NATIVE_CLOSURE_ONCE].contains(&identity) {
            return Self::NativeOnce;
        }
        Self::Original
    }
}

/// One cell in the positioned module profile. Records and alternatives use their declared field order.
pub(super) enum Cell {
    Text,
    Flag,
    Signed,
    Unsigned,
    Byte,
    Float,
    Binary,
    List(Box<Cell>),
    Optional(Box<Cell>),
    Shape(usize),
}

/// A module-wide table of structurally equal cells. The order also defines which tables may reference earlier tables.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Table {
    Layout,
    Type,
    Target,
}

impl Table {
    pub(super) const ALL: [Self; 3] = [Self::Layout, Self::Type, Self::Target];

    /// Find a table's shape in the shared function profile.
    pub(super) fn shape(self) -> Result<usize, String> {
        let shape = match self {
            Self::Layout => &SHAPE_LAYOUT_TYPE_RECORDS_STORED_LAYOUT_PLAN_TYPE,
            Self::Type => &SHAPE_BODY_RECORDS_STORED_TYPE,
            Self::Target => &SHAPE_FUNCTION_RECORDS_STORED_TARGET,
        };
        shape_index(|candidate| candidate.selector == shape.selector)
    }

    /// Find the shape's shared table, if it is an interned native type or call target.
    fn for_shape(shape: &Shape) -> Option<Self> {
        if shape.selector == SHAPE_LAYOUT_TYPE_RECORDS_STORED_LAYOUT_PLAN_TYPE.selector {
            Some(Self::Layout)
        } else if shape.selector == SHAPE_BODY_RECORDS_STORED_TYPE.selector {
            Some(Self::Type)
        } else if shape.selector == SHAPE_FUNCTION_RECORDS_STORED_TARGET.selector {
            Some(Self::Target)
        } else {
            None
        }
    }

    /// The table's zero-based ordinal in the module row.
    pub(super) fn index(self) -> usize {
        match self {
            Self::Layout => 0,
            Self::Type => 1,
            Self::Target => 2,
        }
    }
}

/// A field with its original identity and its compiled module storage.
pub(super) struct Field {
    pub(super) identity: &'static [u8],
    pub(super) cell: Cell,
}

/// An enum alternative with its original identity and positional payload.
pub(super) struct Variant {
    pub(super) identity: &'static [u8],
    pub(super) fields: Vec<Field>,
    pub(super) revision: Revision,
}

/// A closed record or enum in its declared field order.
pub(super) enum Body {
    Record(Vec<Field>),
    Enum(Vec<Variant>),
}

/// A function codec shape as used by the module profile.
pub(super) struct ValueShape {
    pub(super) body: Body,
    pub(super) table: Option<Table>,
}

/// The function schema is bound once per module and shared across all module reads in this process.
pub(super) struct Profile {
    digests: [[u8; 32]; Revision::ALL.len()],
    pub(super) function: usize,
    pub(super) shapes: Vec<ValueShape>,
}

impl Profile {
    /// Resolve the shape list and all declared field types once, including the latest compatible alternatives.
    pub(super) fn get() -> Result<&'static Self, String> {
        static PROFILE: OnceLock<Result<Profile, String>> = OnceLock::new();
        PROFILE.get_or_init(Self::compile).as_ref().map_err(Clone::clone)
    }

    /// Bind the exact descriptions as well as their order, because alternative indices depend on that order.
    fn compile() -> Result<Self, String> {
        let shapes = STORED_FUNCTION_SCHEMA
            .shapes()
            .iter()
            .map(|shape| ValueShape::compile(shape, Self::fields))
            .collect::<Result<_, _>>()?;
        let function = shape_index(|shape| shape.selector == SHAPE_FUNCTION_RECORDS_STORED_FUNCTION.selector)?;
        Ok(Self {
            digests: Revision::ALL.map(Self::compile_digest),
            function,
            shapes,
        })
    }

    /// Bind the retained description order and exactly the revisions a module can refer to.
    fn compile_digest(revision: Revision) -> [u8; 32] {
        let mut digest = Sha256::new();
        for description in STORED_FUNCTION_SCHEMA
            .profile_descriptions(|shape, alternative| Revision::for_alternative(shape, alternative) <= revision)
        {
            digest.update(Sha256::digest(description));
        }
        digest.finalize().into()
    }

    /// Name the complete description closure for the newest alternative this module uses.
    pub(super) fn digest(&self, revision: Revision) -> &[u8; 32] {
        &self.digests[revision as usize]
    }

    /// Identify the exact admitted schema before reading any positioned tags.
    pub(super) fn revision(&self, digest: &[u8]) -> Result<Revision, String> {
        Revision::ALL
            .into_iter()
            .find(|&revision| self.digest(revision).as_slice() == digest)
            .ok_or_else(|| "unrecognized positioned module schema".to_owned())
    }

    /// Compile the existing field contracts without copying names or declaring a second set of type relationships.
    fn fields(fields: &[ShapeField]) -> Result<Vec<Field>, String> {
        fields
            .iter()
            .map(|field| {
                Ok(Field {
                    identity: field.identity,
                    cell: Cell::compile(field.storage)?,
                })
            })
            .collect()
    }
}

impl ValueShape {
    /// Keep the declared field layout and include the latest alternatives of each revised enum.
    fn compile(shape: &'static Shape, fields: fn(&[ShapeField]) -> Result<Vec<Field>, String>) -> Result<Self, String> {
        let body = match shape.body {
            ShapeBody::Record(record) => Body::Record(fields(record)?),
            ShapeBody::Enum(base) => {
                let variants = base
                    .iter()
                    .chain(STORED_FUNCTION_SCHEMA.latest_alternatives(shape.selector));
                Body::Enum(
                    variants
                        .map(|variant| {
                            Ok(Variant {
                                identity: variant.identity,
                                fields: fields(variant.fields)?,
                                revision: Revision::for_alternative(shape, variant.identity),
                            })
                        })
                        .collect::<Result<_, String>>()?,
                )
            }
        };
        Ok(Self {
            body,
            table: Table::for_shape(shape),
        })
    }
}

impl Cell {
    /// Resolve only the field types in the stored function profile. An added type needs an explicit representation.
    fn compile(storage: &str) -> Result<Self, String> {
        if let Some(inner) = storage.strip_prefix("list<").and_then(|inner| inner.strip_suffix('>')) {
            return Ok(Self::List(Box::new(Self::compile(inner)?)));
        }
        if let Some(inner) = storage
            .strip_prefix("option<")
            .and_then(|inner| inner.strip_suffix('>'))
        {
            return Ok(Self::Optional(Box::new(Self::compile(inner)?)));
        }
        if let Some(key) = storage
            .strip_prefix("record@")
            .or_else(|| storage.strip_prefix("enum@"))
        {
            return Ok(Self::Shape(shape_index(|shape| matches_selector(shape.selector, key))?));
        }
        match storage {
            "string" => Ok(Self::Text),
            "boolean" => Ok(Self::Flag),
            "i64" => Ok(Self::Signed),
            "u64" => Ok(Self::Unsigned),
            "u8" => Ok(Self::Byte),
            "fp64" => Ok(Self::Float),
            "binary" => Ok(Self::Binary),
            _ => Err(format!("unknown positioned function field type {storage}")),
        }
    }
}

/// Match the hexadecimal spelling used for a referenced shape's six-byte selector.
fn matches_selector(selector: &[u8], key: &str) -> bool {
    let Some(prefix) = selector.strip_suffix(&[0]) else {
        return false;
    };
    let hex = b"0123456789abcdef";
    key.len() == prefix.len() * 2
        && prefix
            .iter()
            .zip(key.as_bytes().chunks_exact(2))
            .all(|(&byte, pair)| pair == [hex[usize::from(byte >> 4)], hex[usize::from(byte & 0x0f)]])
}

/// Resolve a shape against the same closed profile used for an ordinary stored function.
fn shape_index(matches: impl FnMut(&&Shape) -> bool) -> Result<usize, String> {
    STORED_FUNCTION_SCHEMA
        .shapes()
        .iter()
        .position(matches)
        .ok_or_else(|| "positioned function schema refers to an absent description".to_owned())
}

#[cfg(test)]
#[path = "module_schema_tests.rs"]
mod tests;

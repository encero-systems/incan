//! Immutable data for one demand-selected stored shape accessor.

use serde::{Deserialize, Serialize};

use crate::FieldLifecycle;
use crate::FieldMetadata;

/// The root and selector-ordered closure emitted as immutable values of the checked ShapeInfo layout.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredShape {
    /// The exact shape requested by the caller.
    pub root: ShapeDeclaration,
    /// All declarations named by reachable selectors, excluding the root itself.
    pub declarations: Vec<ShapeDeclaration>,
}

/// One checked stored declaration without its surrounding closure.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShapeDeclaration {
    /// Diagnostic type name.
    pub name: String,
    /// Canonical six-byte declaration identity when the producer has a scoped package.
    pub identity: Option<Vec<i64>>,
    /// Checked declaration rename history.
    pub renamed_from: Vec<String>,
    /// Optional lifecycle labels of the declaration rename.
    pub renamed_from_lifecycle: Option<FieldLifecycle>,
    /// Closed storage selector, which may be absent independently of the identity.
    pub selector: Option<String>,
    /// Structural spelling used by codecs, including recursively folded field types.
    pub spelling: Option<String>,
    /// Stored model fields ordered by identity.
    pub fields: Vec<FieldMetadata>,
    /// Stored enum alternatives ordered by identity.
    pub variants: Vec<ShapeVariant>,
    /// Why the producer did not supply a persistent package identity, when applicable.
    pub identity_absence: Option<String>,
}

/// The data of one enum alternative with positional payload metadata.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShapeVariant {
    /// Declared variant name.
    pub name: String,
    /// Canonical six-byte identity derived from the earliest name.
    pub identity: Vec<i64>,
    /// Checked variant rename history.
    pub renamed_from: Vec<String>,
    /// Optional lifecycle labels of the variant rename.
    pub renamed_from_lifecycle: Option<FieldLifecycle>,
    /// Payload fields in declared positions.
    pub fields: Vec<FieldMetadata>,
}

/// A demand-selected shape shared between call sites within one lowering request.
#[derive(Clone, Debug, PartialEq)]
pub struct SharedShape(std::sync::Arc<StoredShape>);

impl From<StoredShape> for SharedShape {
    /// Share the immutable shape without copying its tables.
    fn from(shape: StoredShape) -> Self {
        Self(std::sync::Arc::new(shape))
    }
}

impl std::ops::Deref for SharedShape {
    type Target = StoredShape;

    /// Borrow the declaration table while writing or emitting it.
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Serialize for SharedShape {
    /// Retain the checked data independently of this process's shared owner.
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.as_ref().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SharedShape {
    /// Restore the data under one immutable owner.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        StoredShape::deserialize(deserializer).map(Self::from)
    }
}

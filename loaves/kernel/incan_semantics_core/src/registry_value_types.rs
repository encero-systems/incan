//! Storage shape of a checked registry value, carried from the type owner to graph publication.

use serde::Serialize;

/// Declared types of both values in a checked registry entry.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct RegistryValueTypes {
    /// Domain key type from the registry definition.
    pub key: RegistryValueType,
    /// Descriptor type from the registry definition.
    pub descriptor: RegistryValueType,
}

/// One finite checked source type that a structural registry value can inhabit.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum RegistryValueType {
    /// A signed or unsigned integer with the compiler registry's canonical spelling.
    Integer(String),
    /// A target-sized integer with the declared pointer-width identity.
    PointerInteger(bool),
    /// A binary float with the compiler registry's canonical spelling.
    Float(String),
    /// A boolean.
    Boolean,
    /// An ordinary string.
    Text,
    /// A frozen string.
    FrozenText,
    /// Ordinary bytes.
    Bytes,
    /// Frozen bytes.
    FrozenBytes,
    /// The unit value.
    Unit,
    /// A concrete type token. The declared type matters even when this occurs inside an empty collection.
    TypeToken(String),
    /// A fieldless enum whose projected values retain a source path.
    Enum(String),
    /// An option with its complete declared inner type.
    Option(Box<Self>),
    /// A frozen list with its complete declared inner type.
    List(Box<Self>),
    /// A frozen dictionary with its declared key and value types.
    Dict(Box<Self>, Box<Self>),
    /// A source-owned nominal newtype and its underlying type.
    Newtype(String, Box<Self>),
    /// A source-owned descriptor model and its stored field identities.
    Model(String, Vec<RegistryValueField>),
}

/// A source model's member in a registry descriptor.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct RegistryValueField {
    /// Compiler-derived identity of the source field, including rename history.
    pub identity: Vec<u8>,
    /// Current source field name for the inspection projection.
    pub name: String,
    /// Declared field type from the model owner.
    pub ty: RegistryValueType,
}

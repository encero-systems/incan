//! Checked declarations and operations on persistent cells.

use incan_semantics_core::{CanonicalSymbolId, IncanType};

use super::{CheckedComparison, ClosureBranch, FrameFieldRead, NativeOperandFacts};

/// Exact source method and checked storage supplies for a whole static receiver.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StaticMethodFacts {
    /// Checked declaration of the called method.
    pub target: CanonicalSymbolId,
    /// Syntactic member retained beside the canonical target to select owner implementations.
    pub member: String,
    /// Canonical declaration of the static storage.
    pub storage: CanonicalSymbolId,
    /// Checked type belonging to the original static identifier.
    pub storage_type: IncanType,
    /// Whether the source may lend the cell's value through its exclusive guard.
    pub mutable: bool,
    /// Byte offset of the call in the checked source.
    pub start: usize,
    /// Field storage and lexical forwarder site for a method that borrows a projected receiver.
    pub projection: Option<StaticReceiverProjection>,
}

/// The exact guarded field and native helper site of a checked method call.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StaticReceiverProjection {
    /// Canonical field path from the guarded root to its method receiver.
    pub fields: Vec<FrameFieldRead>,
    /// Checked statement ordinal within the lexical block.
    pub statement: usize,
    /// Enclosing checked branches from the callable root.
    pub branches: Vec<ClosureBranch>,
}

/// One checked access to whole persistent storage in the selected native unit.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StaticAccessFacts {
    /// Canonical declaration of the cell.
    pub storage: CanonicalSymbolId,
    /// Exact checked storage type used together with the identity.
    pub storage_type: IncanType,
    /// Source offset of the checked access.
    pub start: usize,
}

/// A checked value committed through a structural field under its static cell's exclusive guard.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StaticFieldWriteFacts {
    /// Canonical cell and the write's source location.
    pub storage: StaticAccessFacts,
    /// Structural field path and the guard helper's lexical address.
    pub field: StaticReceiverProjection,
    /// A written value that needs native preparation before the replacement.
    pub operand: Option<NativeOperandFacts>,
}

/// One checker-selected operation admitted under a static cell's shared guard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum StaticCollectionOperation {
    /// Set membership or dictionary key membership.
    Membership,
    /// Dictionary lookup, key listing or value listing.
    Dictionary(incan_lang::lang::surface::dict_methods::DictMethodId),
    /// An indexed dictionary entry copied under the cell's shared guard.
    DictionaryEntry,
    /// Comparison of guarded text against an already evaluated text operand.
    TextComparison(CheckedComparison),
    /// A selected field copied under the guard for an owned boundary.
    FieldCopy,
    /// A selected value rendered under the guard through its checked formatter.
    Format(incan_semantics_core::body_ir::FormatStyle),
    /// A mutation forwarding inputs through a dictionary cell's exclusive guard.
    DictionaryWrite(incan_lang::lang::surface::dict_methods::DictMethodId),
}

impl StaticCollectionOperation {
    /// Whether this operation accepts the retained count of ordinary operands.
    pub fn accepts_arity(self, arity: usize) -> bool {
        use incan_lang::lang::surface::dict_methods::DictMethodId;
        match self {
            Self::Membership | Self::TextComparison(_) | Self::DictionaryEntry => arity == 1,
            Self::Dictionary(DictMethodId::Get) => (1..=2).contains(&arity),
            Self::DictionaryWrite(DictMethodId::Insert) => arity == 2,
            Self::DictionaryWrite(DictMethodId::Clear) => arity == 0,
            Self::Dictionary(DictMethodId::Keys | DictMethodId::Values) | Self::FieldCopy | Self::Format(_) => {
                arity == 0
            }
            _ => false,
        }
    }
}

/// A checked static read and the lexical site naming its guard helper.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StaticCollectionReadFacts {
    /// Canonical cell storing the receiver or its enclosing model.
    pub storage: StaticAccessFacts,
    /// Canonical fields and exact lexical helper address.
    pub receiver: StaticReceiverProjection,
    /// Typed operation selected by checking.
    pub operation: StaticCollectionOperation,
    /// Number of written inputs after the guarded receiver.
    pub arity: usize,
    /// Whole checked destination when its intrinsic result selects linkage.
    pub result: Option<usize>,
    /// Written inputs whose owned native carrier can need preparation.
    pub operands: Vec<NativeOperandFacts>,
}

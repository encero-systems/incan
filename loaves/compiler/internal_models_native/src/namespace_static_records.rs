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

impl StaticAccessFacts {
    /// Whether this cell holds a module-owned decorator replacement named by its callable.
    pub fn is_callable_cell(&self) -> bool {
        matches!(
            self.storage.kind,
            incan_semantics_core::SemanticSourceTargetKind::Function
                | incan_semantics_core::SemanticSourceTargetKind::Method
        ) && matches!(self.storage_type.callable_view_signature(), IncanType::Function { .. })
    }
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

/// One checker-selected operation on a guarded static cell or its snapshot.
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
    /// Compare a guarded structural carrier with the selected, evaluated argument.
    StructuralComparison(CheckedComparison),
    /// A selected field copied under the guard for an owned boundary.
    FieldCopy,
    /// A selected value rendered under the guard through its checked formatter.
    Format(incan_semantics_core::body_ir::FormatStyle),
    /// A mutation forwarding inputs through a dictionary cell's exclusive guard.
    DictionaryWrite(incan_lang::lang::surface::dict_methods::DictMethodId),
    /// A mutation forwarding inputs through a set cell's exclusive guard.
    SetWrite(incan_lang::lang::surface::set_methods::SetMethodId),
    /// Select a match arm and copy its bindings before releasing the cell.
    PatternMatch,
    /// Mutate a whole vector snapshot and commit it to the same static cell.
    ListSnapshotWrite(incan_lang::lang::surface::list_methods::ListMethodId),
    /// Read a range from a whole static vector's owned snapshot.
    ListSnapshotSlice,
    /// Read one element from a whole static vector's owned snapshot.
    ListSnapshotIndex,
    /// Read a whole runtime-backed scalar from its declaring unit.
    ScalarRead,
    /// Replace a whole runtime-backed scalar in its declaring unit.
    ScalarWrite,
}

impl StaticCollectionOperation {
    /// Whether this extended operation addresses a whole static cell.
    pub fn uses_whole_cell_selection(self) -> bool {
        matches!(
            self,
            Self::ListSnapshotWrite(_)
                | Self::ListSnapshotSlice
                | Self::ListSnapshotIndex
                | Self::ScalarRead
                | Self::ScalarWrite
        )
    }

    /// The direction of a runtime-backed scalar operation, when this selection has one.
    pub fn scalar_store(self) -> Option<bool> {
        match self {
            Self::ScalarRead => Some(false),
            Self::ScalarWrite => Some(true),
            _ => None,
        }
    }

    /// Whether this operation accepts the retained count of ordinary operands.
    pub fn accepts_arity(self, arity: usize) -> bool {
        use incan_lang::lang::surface::dict_methods::DictMethodId;
        use incan_lang::lang::surface::list_methods::ListMethodId;
        use incan_lang::lang::surface::set_methods::SetMethodId;
        match self {
            Self::SetWrite(SetMethodId::Add) => arity == 1,
            Self::SetWrite(SetMethodId::Clear) => arity == 0,
            Self::StructuralComparison(CheckedComparison::Equal | CheckedComparison::Unequal) => arity <= 1,
            Self::Membership
            | Self::TextComparison(_)
            | Self::StructuralComparison(_)
            | Self::DictionaryEntry
            | Self::ListSnapshotIndex => arity == 1,
            Self::Dictionary(DictMethodId::Get) => (1..=2).contains(&arity),
            Self::DictionaryWrite(DictMethodId::Insert) => arity == 2,
            Self::DictionaryWrite(DictMethodId::Clear) => arity == 0,
            Self::ListSnapshotWrite(ListMethodId::Clear | ListMethodId::Pop) => arity == 0,
            Self::ListSnapshotWrite(
                ListMethodId::Append
                | ListMethodId::Extend
                | ListMethodId::Remove
                | ListMethodId::Reserve
                | ListMethodId::ReserveExact,
            ) => arity == 1,
            Self::ListSnapshotWrite(ListMethodId::Swap) => arity == 2,
            Self::Dictionary(DictMethodId::Keys | DictMethodId::Values)
            | Self::FieldCopy
            | Self::Format(_)
            | Self::ListSnapshotSlice
            | Self::ScalarRead
            | Self::ScalarWrite
            | Self::PatternMatch => arity == 0,
            _ => false,
        }
    }
}

/// One local in a guarded match result, in first-binding order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StaticMatchBinding {
    /// The authored destination local.
    pub local: usize,
    /// The guarded observation can copy independently owned payload storage into this destination.
    pub copy_payload: bool,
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
    /// A guarded comparison's source cell was its right operand.
    #[serde(skip)]
    pub reversed: bool,
    /// Number of written inputs after the guarded receiver.
    pub arity: usize,
    /// Whole checked destination when its intrinsic result selects linkage.
    pub result: Option<usize>,
    /// Written inputs whose owned native carrier can need preparation.
    pub operands: Vec<NativeOperandFacts>,
    /// The guarded match's ordered result slots and their checked copy decisions.
    pub match_bindings: Vec<StaticMatchBinding>,
}

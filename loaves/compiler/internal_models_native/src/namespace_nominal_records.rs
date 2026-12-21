//! Positioned nominal-discovery inputs independent of executable statements.

use incan_lang::lang::surface::dict_methods::DictMethodId;
use incan_lang::lang::surface::list_methods::ListMethodId;
use incan_lang::lang::surface::set_methods::SetMethodId;
use incan_semantics_core::body_ir::{CheckedForeignCall, FormatStyle, TypeMetadataTarget};
use incan_semantics_core::{CanonicalSymbolId, IncanType};

#[path = "namespace_closure_records.rs"]
mod closure_records;
pub use closure_records::{
    CallableItemFacts, ClosureBranch, ClosureCaptureAccess, ClosureCaptureSource, ClosureFrameFacts, ClosureRegion,
};

#[path = "namespace_native_call_records.rs"]
mod native_call_records;
pub use native_call_records::{
    CheckedFutureSite, CheckedOperandAccess, CheckedPayloadStep, NativeCallFacts, NativeOperandFacts,
    fixed_scalar_arguments, is_carrier_predicate, is_frozen_length_method, is_stored_reconstruction,
    is_string_conversion_method,
};

#[path = "namespace_sequence_records.rs"]
mod sequence_records;
pub use sequence_records::{CheckedComparison, CheckedSequenceBuiltin};

#[path = "namespace_static_records.rs"]
mod static_records;
pub use static_records::{
    StaticAccessFacts, StaticCollectionOperation, StaticCollectionReadFacts, StaticFieldWriteFacts, StaticMatchBinding,
    StaticMethodFacts, StaticReceiverProjection,
};

#[path = "namespace_nominal_versions.rs"]
mod versions;
pub use versions::{
    NominalFrameProfile, NominalFrameVersion, NominalOperationDirectory, PositionedOperationDirectory,
    decode_nominal_frame_atoms, encode_nominal_frame_atoms,
};

#[path = "namespace_callable_defaults.rs"]
mod callable_defaults;
pub use callable_defaults::{CallableDefaultInputs, CallableParameterUses, CallableSupplier, CallableSupply};

/// One selected member together with the checked receiver of the invocation.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SelectedMember {
    /// The checked canonical method target.
    pub identity: CanonicalSymbolId,
    /// The receiver type proved by the source call.
    pub receiver: IncanType,
}

/// One checked callable selection with the type inputs that can demand a concrete nominal frame.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GenericCallFacts {
    /// The positioned canonical declaration selected by checking.
    pub target: Option<CanonicalSymbolId>,
    /// The applied owner of a named associated call.
    pub receiver: Option<IncanType>,
    /// Ordered checked method or function arguments before substitution.
    pub arguments: Vec<IncanType>,
    /// Whether the target uses a canonical import locator that can move with its declaration.
    pub rebindable: bool,
}

/// Statement-derived inputs of a declared frame. The same namespace's declaration roster supplies its storage.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct NominalFrameFacts {
    /// Exact declaration node in the selected namespace revision, ordered independently of source traversal.
    pub owner: String,
    /// Positioned canonical declaration corroborating the owner in the selected namespace.
    pub canonical: CanonicalSymbolId,
    /// Number of checked locals in the same revision's declaration roster.
    pub local_count: usize,
    /// Generic calls that can contribute nominal layouts, in checked statement order.
    pub generic_calls: Vec<GenericCallFacts>,
    /// Ordered storage and execution-shape reads used before selecting this callable's Plan.
    pub demands: FrameDemandFacts,
}

/// Statement-derived facts independently usable with any checked specialization of an authored frame.
#[derive(Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FrameDemandFacts {
    /// Checked positions for native operations. Predecessor frames have no position authority.
    #[serde(skip)]
    pub operation_sites: Option<super::namespace_operation_sites::CheckedOperationSites>,
    /// Generic callable suppliers and omission sites selected before body storage is detached.
    pub callable_defaults: CallableDefaultInputs,
    /// Whether this callable owns a yield and needs a generator constructor.
    pub generator: bool,
    /// Checked plain-local assignments eligible to carry a receiver alias, in execution tree order.
    pub receiver_aliases: Vec<(usize, usize)>,
    /// Carrier reads in native layout discovery order.
    pub carriers: Vec<FrameCarrierRead>,
    /// Method targets with the checked place or type token that proves their receiver.
    pub members: Vec<FrameMemberRead>,
    /// Primitive facades selected directly by checked calls, with their original byte offsets.
    pub runtime_calls: Vec<RuntimeCallFacts>,
    /// Verified foreign declarations selected by the checked prefix and their source byte offsets.
    pub foreign_calls: Vec<(CheckedForeignCall, usize)>,
    /// Static field-table operations and their checked source byte offsets.
    pub field_tables: Vec<(TypeMetadataTarget, usize)>,
    /// Checked closure sites with a native capture ABI that does not read the enclosing executable.
    pub closures: Vec<ClosureFrameFacts>,
    /// Direct named call inputs fed by a previously declared literal closure in this frame.
    pub callable_arguments: Vec<CallableArgumentFacts>,
    /// Named callable reads that can require a contextual native input adapter.
    pub callable_items: Vec<CallableItemFacts>,
    /// Direct named uses of checker-selected Rust callable signatures.
    pub native_calls: Vec<NativeCallFacts>,
    /// Checked collection operations with independently declared native effects.
    pub collection_calls: Vec<CollectionCallFacts>,
    /// Checked clone selections whose native operation depends on the receiver's retained layout.
    pub clone_calls: Vec<CloneCallFacts>,
    /// Merge order of the separately stored external effects when lexical offsets can differ from evaluation order.
    pub external_order: Vec<ExternalUseOrder>,
    /// Which checked locals need the cursor representation of this exact frame.
    pub storage: FrameStorageFacts,
    /// Typed formatting operations in the callable itself, excluding lifted evaluators.
    pub formats: Vec<FrameFormatFacts>,
    /// Checked value boundaries and pattern bindings that can copy an owned nominal.
    pub owned_clones: Vec<OwnedCloneFacts>,
    /// Methods that use a static storage guard instead of holding a local receiver.
    pub static_methods: Vec<StaticMethodFacts>,
    /// Whole-cell snapshot reads selected independently of the executable payload.
    pub static_accesses: Vec<StaticAccessFacts>,
    /// Exclusive guarded field replacements in checked statement order.
    pub static_writes: Vec<StaticFieldWriteFacts>,
    /// Checked reads that execute under a static collection's shared guard.
    pub static_collections: Vec<StaticCollectionReadFacts>,
    /// Named Rust constant operands used by this checked body.
    pub rust_items: Vec<String>,
}

impl FrameDemandFacts {
    /// Lend every independently typed operand in this frame, including nested aggregate entry fields.
    pub fn native_operands(&self) -> impl Iterator<Item = &NativeOperandFacts> {
        self.native_calls
            .iter()
            .flat_map(|call| &call.operands)
            .chain(
                self.collection_calls
                    .iter()
                    .flat_map(|call| call.kind.native_operands()),
            )
            .chain(self.static_writes.iter().filter_map(|write| write.operand.as_ref()))
            .chain(self.static_collections.iter().flat_map(|read| &read.operands))
    }
}

/// A native runtime facade selected by checked control flow.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RuntimeCallFacts {
    /// Facade whose exact signature is supplied by native declaration preparation.
    pub path: String,
    /// Byte offset of the operation in the checked source.
    pub start: usize,
    /// Checked storage needed by this facade when its ABI depends on a local carrier.
    pub local: Option<usize>,
}

/// One checked value use whose exact native storage determines its Clone operation.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OwnedCloneFacts {
    /// The local supplying the value or selected pattern payload.
    pub local: usize,
    /// Canonical prefix of the selected value, empty for an unprojected local or payload slot.
    pub fields: Vec<FrameFieldRead>,
    /// Structural tuple slot after the canonical prefix, when that slot supplies the owned value.
    pub tuple_slot: Option<usize>,
    /// Boundary that requests ownership of the selected value.
    pub kind: OwnedCloneKind,
    /// Byte offset of the operation in the checked source.
    pub start: usize,
}

/// Value and pattern copies select different physical storage at the same checked type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum OwnedCloneKind {
    /// A typed value boundary may copy a borrowed owner into its own storage.
    Value,
    /// A pattern copies a selected payload, or forwards an existing reference.
    Pattern,
    /// Display already chooses typed formatting for non-text values and copies only existing text.
    DisplayText,
}

/// One checked place whose selected formatting can inject a native trait operation.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FrameFormatFacts {
    /// Local that owns the selected value or its root storage.
    pub local: usize,
    /// Canonical field path, empty for an unprojected local.
    pub fields: Vec<FrameFieldRead>,
    /// Ordered storage steps of an indexed frozen receiver, empty for an ordinary field path.
    pub indexed: Vec<CloneReceiverStep>,
    /// The checked formatting contract of the exact operand.
    pub style: FormatStyle,
    /// Byte offset of the operation in the checked source.
    pub start: usize,
}

/// One checked clone call, independent of the executable operand it borrows.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CloneCallFacts {
    /// The whole local that determines the native receiver layout.
    pub local: usize,
    /// Checked path from the local to the selected receiver.
    pub projection: Vec<CloneReceiverStep>,
    /// Standard trait slot, or no slot for a checked builtin clone.
    pub trait_slot: Option<CanonicalSymbolId>,
    /// Whether a checked standard trait application already established the authoring slot.
    pub checked_slot: bool,
    /// The lexical source offset of the clone operation.
    pub start: usize,
}

/// One checked projection selecting a stored field or a collection element for Clone.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum CloneReceiverStep {
    /// Canonical field with the identity proved by checking.
    Field(FrameFieldRead),
    /// Positional field on an already checked tuple carrier.
    TupleField(usize),
    /// Checked scalar or text key identifying an independent element read.
    Index(CheckedTextInput),
    /// Written nonnegative index whose closed carrier can select a tuple field.
    LiteralIndex(usize),
}

impl CloneReceiverStep {
    /// Lend the runtime key when this projection observes a collection or slice.
    pub fn index_input(&self) -> Option<CheckedTextInput> {
        match self {
            Self::Index(input) => Some(*input),
            Self::LiteralIndex(_) => Some(CheckedTextInput::Other),
            Self::Field(_) | Self::TupleField(_) => None,
        }
    }
}

/// A checked collection operation's carrier and source position, retained independently of its operands.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CollectionCallFacts {
    /// Storage slot that identifies the carrier, or zero for a returned literal whose result type selects it.
    pub local: usize,
    /// Operations whose argument and result contracts follow from checking.
    pub kind: CollectionCallKind,
    /// First written element that materializes a text literal for this operation.
    pub text_literal: Option<usize>,
    /// Byte offset of the operation in the checked source.
    pub start: usize,
}

/// One canonically selected field in a checked projection of a collection.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FrameFieldRead {
    /// Checked spelling corroborated by the selected owner's physical field layout.
    pub name: String,
    /// Member identity selected by the checker, including inherited requirements.
    pub identity: CanonicalSymbolId,
}

/// A collection operation with a native signature derived from its checked carrier.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum CollectionCallKind {
    /// Prepare one checked operand against its typed tuple element.
    TupleOperand(NativeOperandFacts),
    /// Materialize a checked place or byte literal into the callable's owned return carrier.
    ProjectedReturn(NativeOperandFacts),
    /// Lend a checked byte vector as a shared native slice.
    BytesAsSlice(NativeOperandFacts),
    /// Construct a list without append calls.
    Empty,
    /// Construct a list and append its plain elements.
    Elements,
    /// Borrow a list as a slice and test a shared element.
    Contains(Vec<FrameFieldRead>),
    /// Move an owned Vector into its concrete native iterator.
    IteratorStart,
    /// Advance the concrete owned iterator and select its checked Option output layout.
    IteratorNext,
    /// Read the length of a local collection or a collection selected by checked nominal fields.
    Length(Vec<FrameFieldRead>),
    /// Look up a key with an explicit default using the checked dictionary's key and value types.
    DictionaryDefault(Vec<FrameFieldRead>),
    /// Replace one indexed entry through the checked collection carrier and receiver projection.
    WriteIndex {
        /// Checked nominal prefix of the selected storage.
        fields: Vec<FrameFieldRead>,
        /// Source supplying the replacement, evaluated before the index.
        value: CheckedTextInput,
        /// Selected index or key held by the checked projection.
        index: CheckedTextInput,
        /// Typed value and key operands in the order the indexed assignment evaluates them.
        operands: Vec<NativeOperandFacts>,
    },
    /// Poll the slice lent by an exact checked parameter and write the item to its checked local.
    SliceCursor { item: usize },
    /// Copy a collection operand: the whole checked local, or the value its checked nominal field selectors reach.
    ClonePlace(Vec<FrameFieldRead>),
    /// Begin a checked set or dictionary literal and insert the selected plain entries.
    HashLiteral {
        /// Checked destination projection of the literal.
        fields: Vec<FrameFieldRead>,
        /// Checked text inputs in literal entry order. A set has only the first input in each entry.
        entries: Vec<(CheckedTextInput, Option<CheckedTextInput>)>,
    },
    /// Ordered entries of a list, set, or dictionary literal that needs typed preparation.
    SpreadLiteral {
        /// Checked destination projection of the literal.
        fields: Vec<FrameFieldRead>,
        /// The written elements, pairs and splices in evaluation order.
        entries: Vec<CheckedLiteralEntry>,
    },
    /// Store an operand in a checked field or an owned whole collection slot.
    StoreField {
        /// Checked destination projection.
        fields: Vec<FrameFieldRead>,
        /// Checked source whose storage decides whether the assignment takes a copy.
        value: CheckedTextInput,
        /// Checked source projection and ownership for the exact destination carrier.
        operand: Option<NativeOperandFacts>,
    },
    /// Poll a shared collection cursor that borrows a local or a canonical nominal field.
    BorrowedCursor {
        /// Checked source place's nominal field path.
        fields: Vec<FrameFieldRead>,
        /// Checked slot where the loop stores its next item.
        item: usize,
    },
    /// Poll the list or slice a checked cursor selects through a projection.
    ProjectedCursor {
        /// Checked path to the iterable's storage.
        source: NativeOperandFacts,
        /// Checked destination of each item.
        item: usize,
        /// Whether the iterable's elements stay writable through the cursor.
        writable: bool,
    },
    /// A typed method or membership helper that uses native collection storage.
    Method(CollectionMethodFacts),
    /// Read one index or slice from a checked collection place.
    Read {
        /// Checked nominal field path leading to the collection.
        fields: Vec<FrameFieldRead>,
        /// Exact final projection selected by the source read.
        operation: CheckedSequenceRead,
    },
    /// Concatenate the two checked inputs at the destination's vector ABI.
    Concatenate {
        /// Checked source storage of the two operands, in evaluation order.
        inputs: [CheckedTextInput; 2],
    },
    /// Repeat one checked value into the selected destination vector.
    Repeat(Option<NativeOperandFacts>),
    /// Materialize a checked Option or Result payload.
    CarrierRead(CarrierReadFacts),
    /// Prepare a checked payload at the exact intrinsic carrier it initializes.
    CarrierWrite {
        /// Canonical field path of the destination relative to its checked local.
        fields: Vec<FrameFieldRead>,
        /// Checked intrinsic variant that receives the payload.
        variant: CarrierWriteVariant,
        /// Checked storage or literal evaluated for this payload.
        payload: NativeOperandFacts,
    },
    /// Compare a checked left slot and right slot without taking either operand.
    Compare {
        /// Closed right-operand slot.
        right: usize,
        /// One of the checked equality or ordering operations.
        comparison: CheckedComparison,
    },
    /// Compare two checked places selected through canonical field paths.
    ProjectedCompare {
        /// Closed right-operand slot.
        right: usize,
        /// One of the checked equality or ordering operations.
        comparison: CheckedComparison,
        /// Canonical field paths relative to the two checked operands.
        fields: [Vec<FrameFieldRead>; 2],
    },
    /// Read a checked indexed field when assigning or returning its selected value.
    IndexedFieldValue {
        /// The selected field projection and its source storage.
        source: NativeOperandFacts,
        /// Whether the frame's return carrier determines the value contract.
        returned: bool,
    },
    /// An indexed field read before a native operation uses the independent value.
    IndexedOperand(NativeOperandFacts),
    /// Observe an indexed match scrutinee using the checked place and copy authority.
    IndexedMatch(NativeOperandFacts),
    /// Replace a field or entry through an indexed path; the destination precedes its optional written value.
    IndexedAssignment(Vec<NativeOperandFacts>),
    /// Compare two operands when at least one uses an indexed projection.
    IndexedCompare {
        /// Checked comparison selected before native layouts are closed.
        comparison: CheckedComparison,
        /// Operands in their written evaluation order.
        operands: [NativeOperandFacts; 2],
    },
    /// The builtin's written enumeration input, including a literal without a local carrier.
    Enumerate {
        /// The supplied sequence, selected before materializing its value.
        source: NativeOperandFacts,
    },
    /// Sort or sum the sequence reached through the checked operand.
    SequenceBuiltin {
        /// Checked canonical fields of the sequence operand.
        fields: Vec<FrameFieldRead>,
        /// The checked sorting or summation operation.
        builtin: CheckedSequenceBuiltin,
    },
    /// Read the initialized frozen iterable into an owned vector before polling it.
    FrozenSnapshot,
    /// Prepare a lazy generator's baked first source and its checked expansion.
    FrozenGenerator(FrozenGeneratorFacts),
    /// Create a lazy iterator from the checked list place and its move permission.
    ListGenerator {
        /// Canonical path from the source slot to its list.
        fields: Vec<FrameFieldRead>,
        /// Whether the checked occurrence may transfer an owned vector into the iterator.
        may_move: bool,
    },
    /// An adapter or consumer selected by the checked iterator method registry.
    GeneratorMember(GeneratorMemberFacts),
    /// A capture-free generator expansion whose first source is checked local storage.
    GeneratorExpression(GeneratorExpressionFacts),
    /// The checked result and ordered sources of a builtin zip.
    GeneratorZip([NativeOperandFacts; 2]),
    /// A source-ordered race with a checked native callback for each arm.
    Race(CheckedRace),
    /// Test membership after preparing the checked needle for the collection's stored element or key ABI.
    ContainsOperand {
        /// Checked field path to the observed collection.
        fields: Vec<FrameFieldRead>,
        /// Written needle's typed storage or literal selection.
        needle: NativeOperandFacts,
    },
}

/// Checked storage and lexical address of a native two-arm race.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CheckedRace {
    /// The future and binding slots in source order.
    pub arms: [CheckedRaceArm; 2],
    /// The race's position in its enclosing checked block.
    pub statement: usize,
    /// The checked regions from the enclosing frame to the race.
    pub branches: Vec<ClosureBranch>,
}

/// The frame-local selections supplying one race arm's native callback.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CheckedRaceArm {
    /// The already constructed future consumed by the race.
    pub future: usize,
    /// The checked local initialized with the winning future's value.
    pub binding: usize,
}

/// Checked source operands and lexical identity of one generator method.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GeneratorMemberFacts {
    /// The selected standard iterator operation.
    pub method: incan_lang::lang::surface::iterator_methods::IteratorMethodId,
    /// Written inputs after the owned receiver.
    pub arguments: Vec<NativeOperandFacts>,
    /// The checked destination of an adapter or a consumer retaining its result.
    pub result: Option<usize>,
    /// The source call's position within its checked block.
    pub statement: usize,
    /// Enclosing checked regions, from the frame's root.
    pub branches: Vec<ClosureBranch>,
}

/// The checked first source, item, and lexical identity of a generator expansion.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GeneratorExpressionFacts {
    /// The first source place, including its canonical field and projection path.
    pub source: NativeOperandFacts,
    /// Whether a checked move may transfer the first vector into the cursor.
    pub may_move: bool,
    /// The checked slot bound to one input item.
    pub item: usize,
    /// The expansion's position within its checked block.
    pub statement: usize,
    /// Enclosing checked regions, from the frame's root.
    pub branches: Vec<ClosureBranch>,
}

/// One checked single-clause generator over an immutable literal collection.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FrozenGeneratorFacts {
    /// Closed type of the baked collection selected as the written first source.
    pub source: IncanType,
    /// Checked local that receives one item before the step executes.
    pub item: usize,
    /// Position of the expression within its enclosing statement block.
    pub statement: usize,
    /// Enclosing checked lexical regions used to name the lifted step.
    pub branches: Vec<ClosureBranch>,
}

/// Intrinsic variants whose checked construction can prepare an owned or borrowed payload.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum CarrierWriteVariant {
    /// A present Option value.
    Some,
    /// A successful Result value.
    Ok,
    /// A failed Result value.
    Err,
}

/// A typed literal input that can select ownership effects before its collection stores it.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum CheckedLiteralEntry {
    /// One list or set element with its checked preparation, when needed.
    Value(Option<NativeOperandFacts>),
    /// A dictionary key and value in evaluation order.
    Pair([Option<NativeOperandFacts>; 2]),
    /// A separately evaluated source to splice into the literal.
    Spread(Option<NativeOperandFacts>),
    /// Splice a baked sequence's ordered items or dictionary keys using the checked immutable carrier.
    FrozenSetSpread(IncanType),
}

impl CheckedLiteralEntry {
    /// Lend the retained operand facts in written order to the frame's slot validator.
    pub fn operands(&self) -> impl Iterator<Item = &NativeOperandFacts> {
        let operands: &[Option<NativeOperandFacts>] = match self {
            Self::Value(value) | Self::Spread(value) => std::slice::from_ref(value),
            Self::Pair(pair) => pair,
            Self::FrozenSetSpread(_) => &[],
        };
        operands.iter().filter_map(Option::as_ref)
    }
}

impl CollectionCallKind {
    /// Lend typed input preparations without re-creating the collection operation.
    fn native_operands(&self) -> impl Iterator<Item = &NativeOperandFacts> {
        let direct = match self {
            Self::WriteIndex { operands, .. } | Self::IndexedAssignment(operands) => operands.as_slice(),
            Self::IndexedCompare { operands, .. } => operands,
            Self::Method(method) => method.projected_inputs.as_slice(),
            Self::StoreField { operand, .. } | Self::Repeat(operand) => operand.as_slice(),
            Self::CarrierRead(read) => read.fallback_operand.as_slice(),
            Self::CarrierWrite { payload, .. }
            | Self::IndexedOperand(payload)
            | Self::IndexedMatch(payload)
            | Self::ProjectedCursor { source: payload, .. }
            | Self::IndexedFieldValue { source: payload, .. }
            | Self::Enumerate { source: payload }
            | Self::TupleOperand(payload)
            | Self::BytesAsSlice(payload)
            | Self::ProjectedReturn(payload)
            | Self::ContainsOperand { needle: payload, .. } => std::slice::from_ref(payload),
            _ => &[],
        };
        let entries = if let Self::SpreadLiteral { entries, .. } = self {
            entries.as_slice()
        } else {
            &[]
        };
        direct
            .iter()
            .chain(match self {
                Self::Method(method) => method.receiver_path.as_ref(),
                _ => None,
            })
            .chain(entries.iter().flat_map(CheckedLiteralEntry::operands))
    }
}

/// One eager carrier read, preserving its receiver storage and optional fallback.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CarrierReadFacts {
    /// Canonical field path to the checked receiver.
    pub fields: Vec<FrameFieldRead>,
    /// Whether this operation selects Option rather than Result.
    pub option: bool,
    /// Default evaluated before reading the carrier, or a request to fail on its absent payload.
    pub fallback: Option<CheckedTextInput>,
    /// Type and access of the checked fallback, when its producer retained those facts.
    pub fallback_operand: Option<NativeOperandFacts>,
}

/// A checked value read whose sequence representation determines the native accessor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CheckedSequenceRead {
    /// Copy the element selected by a signed index or an owned dictionary key.
    Index(CheckedTextInput),
    /// Lend an indexed text value to the checked text operation that borrows it.
    BorrowText(CheckedTextInput),
    /// Observe a list element under a shared match loan, or materialize an indexed dictionary value.
    MatchIndex(CheckedTextInput),
    /// Lend the indexed element to its checked reference binding.
    BorrowElement {
        /// The checked index or key at this projection.
        key: CheckedTextInput,
        /// Whether the alias may write through its loan.
        mutable: bool,
    },
    /// Copy the selection of a list or slice with its retained bounds.
    Slice,
    /// Read one element from the owned vector materialized by a preceding range.
    IndexAfterSlice,
}

/// Checked collection operation independent of the receiver's native carrier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CheckedCollectionMethod {
    /// An ordinary vector or lent-slice operation.
    List(ListMethodId),
    /// A dictionary operation.
    Dictionary(DictMethodId),
    /// A set operation.
    Set(SetMethodId),
}

impl CheckedCollectionMethod {
    /// Whether a read-only hashed collection method can take its receiver from indexed storage.
    pub fn reads_indexed_hashed_receiver(self) -> bool {
        match self {
            Self::Dictionary(method) => !incan_lang::lang::surface::dict_methods::changes_receiver(method),
            Self::Set(method) => method == SetMethodId::Contains,
            Self::List(_) => false,
        }
    }

    /// Whether this hashed operation mutates the collection at its checked receiver place.
    pub fn mutates_indexed_hashed_receiver(self) -> bool {
        match self {
            Self::Dictionary(method) => incan_lang::lang::surface::dict_methods::changes_receiver(method),
            Self::Set(method) => incan_lang::lang::surface::set_methods::changes_receiver(method),
            Self::List(_) => false,
        }
    }

    /// Whether the selected method mutates the vector stored at a checked receiver index.
    pub fn mutates_indexed_list(self) -> bool {
        matches!(
            self,
            Self::List(
                ListMethodId::Clear
                    | ListMethodId::Append
                    | ListMethodId::Extend
                    | ListMethodId::Pop
                    | ListMethodId::Remove
                    | ListMethodId::Swap
                    | ListMethodId::Reserve
                    | ListMethodId::ReserveExact
            )
        )
    }
}

/// One method's checked receiver path and operand materialization.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CollectionMethodFacts {
    /// Canonical fields selected from the receiver's local.
    pub fields: Vec<FrameFieldRead>,
    /// Key of the stored element lent exclusively to a checked mutable sequence method.
    pub receiver_index: Option<CheckedTextInput>,
    /// Full path of an indexed receiver that the method copies or reborrows.
    pub receiver_path: Option<NativeOperandFacts>,
    /// Method selected by the checker or by typed membership syntax.
    pub method: CheckedCollectionMethod,
    /// Written inputs after the receiver, in evaluation order.
    pub inputs: Vec<CheckedTextInput>,
    /// Written inputs whose projections require their own checked acquisition before the method.
    pub projected_inputs: Vec<NativeOperandFacts>,
    /// Closed result-slot authority for an optional dictionary lookup.
    pub result: Option<usize>,
}

impl CollectionCallKind {
    /// Identify operations that require an independently checked consuming cursor slot.
    pub fn uses_iterator(&self) -> bool {
        matches!(self, Self::IteratorStart | Self::IteratorNext)
    }
}

/// A checked input that may need materialization at an owned collection or text boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CheckedTextInput {
    /// No whole local or text literal supplies this operand's materialization.
    #[default]
    Other,
    /// A written runtime string literal becomes owned at the destination.
    Literal,
    /// A frozen literal is converted through its formatter.
    Frozen,
    /// The local's declared storage and ownership operation determine whether it needs a copy.
    Local { slot: usize, clone: bool },
    /// Static storage supplies an owned copy in the carrier its destination declares.
    Static,
}

/// Interleave the next checked selection of each separately encoded external effect family.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ExternalUseOrder {
    /// Fixed runtime operation.
    Runtime,
    /// Native callable declaration.
    Native,
    /// Selection of a collection declaration.
    Collection,
    /// A checked copy that may select a linked Clone operation or a text runtime call.
    OwnedClone,
    /// A checked explicit Clone selection on a canonical field.
    ProjectedClone,
    /// Guarded field replacement after its checked value has been prepared.
    StaticWrite,
    /// A shared guard forwards a checked collection read.
    StaticCollectionRead,
}

/// A checked argument and the earlier closure site that supplies its callable carrier.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CallableArgumentFacts {
    /// Regions enclosing the call, in the checked traversal order.
    pub branches: Vec<ClosureBranch>,
    /// Statement position within the enclosing checked block.
    pub statement: usize,
    /// Byte offset of the call, shared by its lending helpers.
    pub start: usize,
    /// Exact declaration responsible for the call's declared argument type.
    pub target: CanonicalSymbolId,
    /// Selected declared parameter slot, following the original binding's evaluation order.
    pub slot: usize,
    /// Exact checked storage of the provided callable.
    pub source: CallableArgumentSource,
    /// Canonical field path for a projected pointer input.
    pub fields: Vec<FrameFieldRead>,
}

impl CallableArgumentFacts {
    /// Compare call sites in the same traversal order as their lifted producers.
    pub fn lexical_address(&self) -> impl Iterator<Item = (usize, Option<ClosureRegion>)> + '_ {
        closure_records::closure_lexical_address(&self.branches, self.statement)
    }

    /// Lend the earlier closure declaration addressed by this argument's checked source.
    pub fn closure_source<'a>(&self, sites: &'a [ClosureFrameFacts]) -> Option<&'a ClosureFrameFacts> {
        match self.source {
            CallableArgumentSource::Local(_) => None,
            CallableArgumentSource::Closure(statement) => {
                let position = sites
                    .binary_search_by_key(&statement, ClosureFrameFacts::root_statement)
                    .ok()?;
                sites.get(position).filter(|site| site.branches.is_empty())
            }
            CallableArgumentSource::ScopedClosure(ordinal) => sites.get(ordinal),
        }
    }

    /// Whether this call needs a complete checked path or a projected pointer.
    pub fn uses_scoped_argument(&self) -> bool {
        !self.branches.is_empty()
            || !self.fields.is_empty()
            || matches!(self.source, CallableArgumentSource::ScopedClosure(_))
    }
}

/// A checked argument's declared callable storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CallableArgumentSource {
    /// A preceding literal closure construction in the same frame.
    Closure(usize),
    /// The ordinal of a preceding evaluator declared in a nested checked block.
    ScopedClosure(usize),
    /// A checked whole local holding a stateless callable.
    Local(usize),
}

/// Declaration-side choices for checked locals that participate in iteration.
#[derive(Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FrameStorageFacts {
    /// One-past-LocalId native slots polled by a builtin iteration.
    pub polls: Vec<i64>,
    /// Polled slots whose checked initializer moves an owned source.
    pub taking: Vec<i64>,
    /// Slots whose producer or alias lends a generator of pairs.
    pub pairs: Vec<i64>,
    /// Checked invariant text roots for each loop, shared through declaration preparation and body opening.
    #[serde(with = "shared_loops")]
    pub text_loops: Option<std::sync::Arc<[TextLoopFacts]>>,
}

/// Keep one borrowed slice of checked roots on the producer side of the receipt.
mod shared_loops {
    use super::TextLoopFacts;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::sync::Arc;

    /// Lend the selected loop facts during receipt encoding.
    pub(super) fn serialize<S: Serializer>(
        loops: &Option<Arc<[TextLoopFacts]>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        loops.as_deref().serialize(serializer)
    }

    /// Bind the decoded roots to the selected frame.
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Arc<[TextLoopFacts]>>, D::Error> {
        Option::<Vec<TextLoopFacts>>::deserialize(deserializer).map(|items| items.map(Arc::from))
    }
}

/// A loop's invariant source roots, selected in checked slot order before observing their native storage.
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TextLoopFacts {
    /// Checked lexical scope of the loop body.
    pub scope: usize,
    /// The loop statement's source byte offset within this owner.
    pub start: usize,
    /// Roots whose indexed observations can share one checkpoint vector.
    pub roots: Vec<usize>,
}

/// One checked method invocation's receiver selection.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FrameMemberRead {
    /// Canonical declaration selected by checking the call.
    pub target: CanonicalSymbolId,
    /// The checked place or static type token that provides the receiver.
    pub receiver: FrameMemberReceiver,
}

/// A checked receiver input, resolved against the current frame's storage.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum FrameMemberReceiver {
    /// The body local whose type may close under specialization.
    Local(usize),
    /// A receiver reached through checked stored fields of a local.
    Fields {
        /// Frame slot whose type supplies the first field owner.
        local: usize,
        /// Exact field identities in projection order.
        path: Vec<CanonicalSymbolId>,
    },
    /// The exact type of a static receiver token in the checked statement.
    Token(IncanType),
}

/// One statement's contribution to the ordered carrier inventory.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum FrameCarrierRead {
    /// Exact function signature applied to these checked arguments.
    Call {
        /// Checked source or Loaf declaration.
        target: CanonicalSymbolId,
        /// Ordered applied type arguments.
        arguments: Vec<IncanType>,
        /// Whether this call reads an edit-local imported locator.
        rebindable: bool,
    },
    /// The checked type of a frozen aggregate argument.
    Argument(IncanType),
    /// The current specialization's local whose type a consuming loop polls.
    Iteration(Option<usize>),
    /// A local whose checked type crosses a static-match binding.
    MatchBinding(usize),
    /// A generated walk can require the iterator carrier of this checked receiver.
    StoredWalk(usize),
}

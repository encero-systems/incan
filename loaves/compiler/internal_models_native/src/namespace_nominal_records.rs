//! Positioned nominal-discovery inputs independent of executable statements.

use std::sync::LazyLock;

use incan_lang::lang::surface::dict_methods::DictMethodId;
use incan_lang::lang::surface::list_methods::ListMethodId;
use incan_lang::lang::surface::set_methods::SetMethodId;
use incan_semantics_core::body_ir::{CheckedForeignCall, FormatStyle, TypeMetadataTarget};
use incan_semantics_core::{CanonicalSymbolId, IncanType};
use internal_models_bindings::Description;

use crate::namespace_rows::{NamespaceAtom, decode_prepared_checked_projection, encode_checked_projection};
use crate::plan_wire_rows::PreparedWireReader;

#[path = "namespace_closure_records.rs"]
mod closure_records;
pub use closure_records::{
    ClosureBranch, ClosureCaptureAccess, ClosureCaptureSource, ClosureFrameFacts, ClosureRegion,
};

#[path = "namespace_native_call_records.rs"]
mod native_call_records;
pub use native_call_records::{CheckedOperandAccess, CheckedPayloadStep, NativeCallFacts, NativeOperandFacts};

#[path = "namespace_sequence_records.rs"]
mod sequence_records;
pub use sequence_records::{CheckedComparison, CheckedSequenceBuiltin};

#[path = "namespace_static_records.rs"]
mod static_records;
pub use static_records::{
    StaticAccessFacts, StaticCollectionOperation, StaticCollectionReadFacts, StaticFieldWriteFacts, StaticMethodFacts,
    StaticReceiverProjection,
};

#[path = "namespace_nominal_schema.rs"]
mod schema;
use schema::descriptions;

const COLLECTION_OPERAND_FRAME_VERSION: &[u8] = b"NSNT\x30";
const INDEXED_RECEIVER_FRAME_VERSION: &[u8] = b"NSNT\x2f";
const TEXT_CHECKPOINT_FRAME_VERSION: &[u8] = b"NSNT\x2e";
const INDEXED_METHOD_FRAME_VERSION: &[u8] = b"NSNT\x2d";
const CALLABLE_INPUT_FRAME_VERSION: &[u8] = b"NSNT\x2c";
const OWNED_BOUNDARY_FRAME_VERSION: &[u8] = b"NSNT\x2b";

const ROOT: &[u8] = b"nstype\x00";
const FOREIGN_FRAME_VERSION: &[u8] = b"NSNT\x05";
const METADATA_FRAME_VERSION: &[u8] = b"NSNT\x06";
const CLOSURE_FRAME_VERSION: &[u8] = b"NSNT\x07";
const NATIVE_CALL_FRAME_VERSION: &[u8] = b"NSNT\x08";
const COMPILED_CALL_FRAME_VERSION: &[u8] = b"NSNT\x09";
const COMPILED_METHOD_FRAME_VERSION: &[u8] = b"NSNT\x0a";
const LIST_FRAME_VERSION: &[u8] = b"NSNT\x0b";
const CLONE_FRAME_VERSION: &[u8] = b"NSNT\x0c";
const LIST_ITERATOR_FRAME_VERSION: &[u8] = b"NSNT\x0d";
const LIST_FIELD_FRAME_VERSION: &[u8] = b"NSNT\x0e";
const SHARED_CLOSURE_FRAME_VERSION: &[u8] = b"NSNT\x0f";
const CONDITIONAL_CLOSURE_FRAME_VERSION: &[u8] = b"NSNT\x10";
const DICTIONARY_DEFAULT_FRAME_VERSION: &[u8] = b"NSNT\x11";
const COLLECTION_ACCESS_FRAME_VERSION: &[u8] = b"NSNT\x12";
const NATIVE_OPERANDS_FRAME_VERSION: &[u8] = b"NSNT\x13";
const SELECTED_EFFECTS_FRAME_VERSION: &[u8] = b"NSNT\x14";
const SEQUENCE_READS_FRAME_VERSION: &[u8] = b"NSNT\x15";
const SOURCE_BOUNDARIES_FRAME_VERSION: &[u8] = b"NSNT\x16";
const STATIC_METHODS_FRAME_VERSION: &[u8] = b"NSNT\x17";
const OPERAND_READS_FRAME_VERSION: &[u8] = b"NSNT\x18";
const SEQUENCE_OPERATIONS_FRAME_VERSION: &[u8] = b"NSNT\x19";
const OPERAND_PROJECTIONS_FRAME_VERSION: &[u8] = b"NSNT\x1a";
const CLOSURE_CAPTURES_FRAME_VERSION: &[u8] = b"NSNT\x1b";
const PROJECTED_READS_FRAME_VERSION: &[u8] = b"NSNT\x1c";
const METHOD_ARGUMENTS_FRAME_VERSION: &[u8] = b"NSNT\x1d";
const TYPED_RUNTIME_FRAME_VERSION: &[u8] = b"NSNT\x1e";
const CARRIER_WRITE_FRAME_VERSION: &[u8] = b"NSNT\x1f";
const PROJECTED_CLONE_FRAME_VERSION: &[u8] = b"NSNT\x20";
const STATIC_PROJECTION_FRAME_VERSION: &[u8] = b"NSNT\x21";
const AGGREGATE_SPREAD_FRAME_VERSION: &[u8] = b"NSNT\x22";
const ENUMERATION_AND_SNAPSHOT_FRAME_VERSION: &[u8] = b"NSNT\x23";
const INDEXED_FIELDS_FRAME_VERSION: &[u8] = b"NSNT\x24";
const STATIC_WRITES_FRAME_VERSION: &[u8] = b"NSNT\x25";
const PROJECTED_COMPARE_FRAME_VERSION: &[u8] = b"NSNT\x26";
const SCALAR_SELECTION_FRAME_VERSION: &[u8] = b"NSNT\x27";
const STATIC_COLLECTION_READ_FRAME_VERSION: &[u8] = b"NSNT\x28";
const CONSTRUCTOR_DEFAULT_FRAME_VERSION: &[u8] = b"NSNT\x29";
const CHECKED_PAYLOAD_FRAME_VERSION: &[u8] = b"NSNT\x2a";
const LEGACY_FRAME_MAGIC: &[u8] = b"CRMB";

/// One selected member together with the checked receiver of the invocation.
#[derive(Clone, Debug, PartialEq)]
pub struct SelectedMember {
    /// The checked canonical method target.
    pub identity: CanonicalSymbolId,
    /// The receiver type proved by the source call.
    pub receiver: IncanType,
}

/// One checked callable selection with the type inputs that can demand a concrete nominal frame.
#[derive(Debug, PartialEq)]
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
#[derive(Debug, PartialEq)]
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
#[derive(Debug, Default, PartialEq)]
pub struct FrameDemandFacts {
    /// Whether this callable owns a yield and needs a generator constructor.
    pub generator: bool,
    /// Checked plain-local assignments eligible to carry a receiver alias, in execution tree order.
    pub receiver_aliases: Vec<(usize, usize)>,
    /// Carrier reads in native layout discovery order.
    pub carriers: Vec<FrameCarrierRead>,
    /// Method targets with the checked local or type token that proves their receiver.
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

/// A native runtime facade selected by checked control flow.
#[derive(Debug, PartialEq)]
pub struct RuntimeCallFacts {
    /// Facade whose exact signature is supplied by native declaration preparation.
    pub path: String,
    /// Byte offset of the operation in the checked source.
    pub start: usize,
    /// Checked storage needed by this facade when its ABI depends on a local carrier.
    pub local: Option<usize>,
}

/// One checked value use whose exact native storage determines its Clone operation.
#[derive(Debug, PartialEq)]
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnedCloneKind {
    /// A typed value boundary may copy a borrowed owner into its own storage.
    Value,
    /// A pattern copies a selected payload, or forwards an existing reference.
    Pattern,
    /// Display already chooses typed formatting for non-text values and copies only existing text.
    DisplayText,
}

/// One checked place whose selected formatting can inject a native trait operation.
#[derive(Debug, PartialEq)]
pub struct FrameFormatFacts {
    /// Local that owns the selected value or its root storage.
    pub local: usize,
    /// Canonical field path, empty for an unprojected local.
    pub fields: Vec<FrameFieldRead>,
    /// The checked formatting contract of the exact operand.
    pub style: FormatStyle,
    /// Byte offset of the operation in the checked source.
    pub start: usize,
}

/// One checked clone call, independent of the executable operand it borrows.
#[derive(Debug, PartialEq)]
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
#[derive(Debug, PartialEq)]
pub enum CloneReceiverStep {
    /// Canonical field with the identity proved by checking.
    Field(FrameFieldRead),
    /// Checked scalar or text key identifying an independent element read.
    Index(CheckedTextInput),
}

/// A checked collection operation's carrier and source position, retained independently of its operands.
#[derive(Debug, PartialEq)]
pub struct CollectionCallFacts {
    /// Storage slot that identifies the collection's native representation.
    pub local: usize,
    /// Operations whose argument and result contracts follow from checking.
    pub kind: CollectionCallKind,
    /// First written element that materializes a text literal for this operation.
    pub text_literal: Option<usize>,
    /// Byte offset of the operation in the checked source.
    pub start: usize,
}

/// One canonically selected field in a checked projection of a collection.
#[derive(Debug, PartialEq)]
pub struct FrameFieldRead {
    /// Checked spelling corroborated by the selected owner's physical field layout.
    pub name: String,
    /// Member identity selected by the checker, including inherited requirements.
    pub identity: CanonicalSymbolId,
}

/// A collection operation with a native signature derived from its checked carrier.
#[derive(Debug, PartialEq)]
pub enum CollectionCallKind {
    /// Prepare one checked operand against its typed tuple element.
    TupleOperand(NativeOperandFacts),
    /// Prepare a projected operand for the callable's owned return carrier.
    ProjectedReturn(NativeOperandFacts),
    /// Lend a checked byte vector as a shared native slice.
    BytesAsSlice(NativeOperandFacts),
    /// Construct a list without append calls.
    Empty,
    /// Construct a list and append its plain elements.
    Elements,
    /// Borrow a list as a slice and test a shared element.
    Contains,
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
    },
    /// Poll the slice lent by an exact checked parameter and write the item to its checked local.
    SliceCursor { item: usize },
    /// Copy an owned collection operand reached by checked nominal field selectors.
    ClonePlace(Vec<FrameFieldRead>),
    /// Begin a checked set or dictionary literal and insert the selected plain entries.
    HashLiteral {
        /// Checked destination projection of the literal.
        fields: Vec<FrameFieldRead>,
        /// Checked text inputs in literal entry order. A set has only the first input in each entry.
        entries: Vec<(CheckedTextInput, Option<CheckedTextInput>)>,
    },
    /// One list, set or dictionary literal with a checked spread in its ordered entries.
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
    },
    /// Poll a shared collection cursor that borrows a local or a canonical nominal field.
    BorrowedCursor {
        /// Checked source place's nominal field path.
        fields: Vec<FrameFieldRead>,
        /// Checked slot where the loop stores its next item.
        item: usize,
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
}

/// Intrinsic variants whose checked construction can prepare an owned or borrowed payload.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CarrierWriteVariant {
    /// A present Option value.
    Some,
    /// A successful Result value.
    Ok,
    /// A failed Result value.
    Err,
}

/// A typed literal input that can select ownership effects before its collection stores it.
#[derive(Debug, PartialEq)]
pub enum CheckedLiteralEntry {
    /// One list or set element with its checked preparation, when needed.
    Value(Option<NativeOperandFacts>),
    /// A dictionary key and value in evaluation order.
    Pair([Option<NativeOperandFacts>; 2]),
    /// A separately evaluated source to splice into the literal.
    Spread(Option<NativeOperandFacts>),
}

impl CheckedLiteralEntry {
    /// Lend the retained operand facts in written order to the frame's slot validator.
    pub fn operands(&self) -> impl Iterator<Item = &NativeOperandFacts> {
        let operands: &[Option<NativeOperandFacts>] = match self {
            Self::Value(value) | Self::Spread(value) => std::slice::from_ref(value),
            Self::Pair(pair) => pair,
        };
        operands.iter().filter_map(Option::as_ref)
    }
}

/// One eager carrier read, preserving its receiver storage and optional fallback.
#[derive(Debug, PartialEq)]
pub struct CarrierReadFacts {
    /// Canonical field path to the checked receiver.
    pub fields: Vec<FrameFieldRead>,
    /// Whether this operation selects Option rather than Result.
    pub option: bool,
    /// Default evaluated before reading the carrier, or a request to fail on its absent payload.
    pub fallback: Option<CheckedTextInput>,
}

/// A checked value read whose sequence representation determines the native accessor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckedSequenceRead {
    /// Copy the element selected by a signed index or an owned dictionary key.
    Index(CheckedTextInput),
    /// Lend an indexed text value to the checked text operation that borrows it.
    BorrowText(CheckedTextInput),
    /// Lend the indexed element to its checked reference binding.
    BorrowElement {
        /// The checked index or key at this projection.
        key: CheckedTextInput,
        /// Whether the alias may write through its loan.
        mutable: bool,
    },
    /// Copy the selection of a list or slice with its retained bounds.
    Slice,
}

/// Checked collection operation independent of the receiver's native carrier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckedCollectionMethod {
    /// An ordinary vector or lent-slice operation.
    List(ListMethodId),
    /// A dictionary operation.
    Dictionary(DictMethodId),
    /// A set operation.
    Set(SetMethodId),
}

impl CheckedCollectionMethod {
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
            )
        )
    }
}

/// One method's checked receiver path and operand materialization.
#[derive(Debug, PartialEq)]
pub struct CollectionMethodFacts {
    /// Canonical fields selected from the receiver's local.
    pub fields: Vec<FrameFieldRead>,
    /// Key of the stored element lent exclusively to a checked mutable sequence method.
    pub receiver_index: Option<CheckedTextInput>,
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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
}

/// Interleave the next checked selection of each separately encoded external effect family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
#[derive(Debug, PartialEq)]
pub struct CallableArgumentFacts {
    /// Statement position within the enclosing frame.
    pub statement: usize,
    /// Byte offset of the call, shared by its lending helpers.
    pub start: usize,
    /// Exact declaration responsible for the call's declared argument type.
    pub target: CanonicalSymbolId,
    /// Selected declared parameter slot, following the original binding's evaluation order.
    pub slot: usize,
    /// Exact checked storage of the provided callable.
    pub source: CallableArgumentSource,
}

/// A checked argument's declared callable storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallableArgumentSource {
    /// A preceding literal closure construction in the same frame.
    Closure(usize),
    /// A checked whole local holding a stateless callable.
    Local(usize),
}

/// Declaration-side choices for checked locals that participate in iteration.
#[derive(Debug, Default, PartialEq)]
pub struct FrameStorageFacts {
    /// One-past-LocalId native slots polled by a builtin iteration.
    pub polls: Vec<i64>,
    /// Polled slots whose checked initializer moves an owned source.
    pub taking: Vec<i64>,
    /// Slots whose producer or alias lends a generator of pairs.
    pub pairs: Vec<i64>,
    /// Checked invariant text roots for each loop, shared through declaration preparation and body opening.
    pub text_loops: Option<std::sync::Arc<[TextLoopFacts]>>,
}

/// A loop's invariant source roots, selected in checked slot order before observing their native storage.
#[derive(Debug, PartialEq, Eq)]
pub struct TextLoopFacts {
    /// Checked lexical scope of the loop body.
    pub scope: usize,
    /// The loop statement's source byte offset within this owner.
    pub start: usize,
    /// Roots whose indexed observations can share one checkpoint vector.
    pub roots: Vec<usize>,
}

/// One checked method invocation's receiver selection.
#[derive(Debug, PartialEq)]
pub struct FrameMemberRead {
    /// Canonical declaration selected by checking the call.
    pub target: CanonicalSymbolId,
    /// The local slot or static type token that provides the receiver.
    pub receiver: FrameMemberReceiver,
}

/// A checked receiver input, resolved against the current frame's storage.
#[derive(Debug, PartialEq)]
pub enum FrameMemberReceiver {
    /// The body local whose type may close under specialization.
    Local(usize),
    /// The exact type of a static receiver token in the checked statement.
    Token(IncanType),
}

/// One statement's contribution to the ordered carrier inventory.
#[derive(Debug, PartialEq)]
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
}

/// Physical layout of a namespace's typed frame demands, ordered by when each field was admitted.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NominalFrameVersion {
    /// Original Crumb row without independent native call facts.
    Storage,
    /// Retained exact foreign ABI facts.
    Foreign,
    /// Additionally retains checked field-table operation targets.
    Metadata,
    /// Additionally retains the callable sites whose storage ABI is proved by checked locals.
    Closure,
    /// Additionally retains exact selectors for metadata-checked native calls.
    NativeCall,
    /// Additionally admits canonical compiled Loaf calls.
    CompiledCall,
    /// Additionally retains the checked receiver of a direct compiled method.
    CompiledMethod,
    /// Additionally retains exact selectors for plain checked list operations.
    List,
    /// Additionally retains exact clone receiver selections.
    Clone,
    /// Additionally admits exact operations on consuming list cursor locals.
    ListIterator,
    /// Additionally admits collection operations through canonically selected nominal fields.
    ListField,
    /// Additionally admits shared owned-string captures for local callbacks.
    SharedClosure,
    /// Additionally admits literal closures at checked conditional statement paths.
    ConditionalClosure,
    /// Additionally admits dictionary lookup with a checked explicit default.
    DictionaryDefault,
    /// Additionally admits direct collection lengths and indexed collection writes.
    CollectionAccess,
    /// Additionally admits native operands and borrowed collection cursors.
    NativeOperands,
    /// Additionally admits collection methods and native formatting for each declaring role.
    SelectedEffects,
    /// Additionally admits index and slice reads and selected owned copies.
    SequenceReads,
    /// Additionally admits operand selectors for source calls and checked constructor fields.
    SourceBoundaries,
    /// Additionally admits exact checked static method guards.
    StaticMethods,
    /// Additionally admits exact intrinsic carrier reads and checked Rust constant operands.
    OperandReads,
    /// Additionally admits native sequence builtins, frozen iteration and comparisons.
    SequenceOperations,
    /// Additionally admits typed generic source and projected argument effects.
    OperandProjections,
    /// Additionally admits wider closure captures in their checked nested regions.
    ClosureCaptures,
    /// Additionally admits indexed aliases that retain the selected element reference.
    ProjectedReads,
    /// Additionally admits ordinary operands of a source instance method.
    MethodArguments,
    /// Additionally admits runtime calls that read a checked local carrier.
    TypedRuntime,
    /// Additionally admits exact checked Option and Result payload construction.
    CarrierWrite,
    /// Additionally admits checked Clone methods on canonical field projections.
    ProjectedClone,
    /// Additionally admits native forwarders for checked static field methods.
    StaticProjection,
    /// Additionally admits ordered aggregate spreads and independent copies into whole collection slots.
    AggregateSpread,
    /// Additionally admits typed enumeration inputs and checked static snapshot reads.
    EnumerationAndSnapshot,
    /// Additionally admits shared indexed paths ending at stored fields.
    IndexedFields,
    /// Additionally admits exclusive replacements of checked static fields.
    StaticFieldWrites,
    /// Typed comparison operands reached through checked nominal fields.
    ProjectedComparisons,
    /// Registry-selected scalar helper calls and sequence extrema.
    ScalarSelections,
    /// Read-only operations that forward through a guarded static collection.
    StaticCollectionReads,
    /// A constructor retains the slots selecting declaration-owned defaults.
    ConstructorDefaults,
    /// A native operand retains its checked union and Option narrowing.
    CheckedPayloads,
    /// Typed constructed fields and byte slice loans.
    OwnedBoundaries,
    /// Typed locals selected as stateless callable inputs.
    CallableInputs,
    /// Typed exclusive collection receivers selected by a checked index.
    IndexedMethods,
    /// Source-selected invariant text checkpoint storage in reached loops.
    TextCheckpoints,
    /// Exact selected element of an indexed nominal receiver.
    IndexedReceivers,
    /// Checked operand paths for collection methods and structural tuple copies.
    CollectionOperands,
}

impl NominalFrameVersion {
    /// Whether this row carries exact foreign ABI declarations.
    pub fn has_foreign(self) -> bool {
        self >= Self::Foreign
    }

    /// Whether this row carries checked field-table declarations.
    pub fn has_field_tables(self) -> bool {
        self >= Self::Metadata
    }

    /// Whether this row lends checked closure sites before opening executable statements.
    pub fn has_closures(self) -> bool {
        self >= Self::Closure
    }

    /// Whether this row lends native callable selectors independently of executable statements.
    pub fn has_native_calls(self) -> bool {
        self >= Self::NativeCall
    }

    /// Whether a native call can select a compiled Loaf declaration.
    pub fn has_compiled_calls(self) -> bool {
        self >= Self::CompiledCall
    }

    /// Whether native call rows can independently admit a checked receiver slot.
    pub fn has_compiled_methods(self) -> bool {
        self >= Self::CompiledMethod
    }

    /// Whether this leaf carries native collection declarations independently of their executable uses.
    pub fn has_collection_calls(self) -> bool {
        self >= Self::List
    }

    /// Whether this leaf carries native clone declarations independently of their executable uses.
    pub fn has_clone_calls(self) -> bool {
        self >= Self::Clone
    }

    /// Whether this leaf admits the explicit consuming iterator operation tags.
    pub fn has_list_iterators(self) -> bool {
        self >= Self::ListIterator
    }

    /// Whether a collection row names the exact checked fields that determine its receiver layout.
    pub fn has_collection_fields(self) -> bool {
        self >= Self::ListField
    }
    /// Whether this row lends the ordinals of checked shared text captures.
    pub fn has_shared_closures(self) -> bool {
        self >= Self::SharedClosure
    }
    /// Whether closure declarations retain their checked enclosing branches.
    pub fn has_closure_branches(self) -> bool {
        self >= Self::ConditionalClosure
    }

    /// Whether this row admits direct lengths and indexed writes.
    pub fn has_collection_access(self) -> bool {
        self >= Self::CollectionAccess
    }

    /// Whether native calls retain the source operands that need boundary materialization.
    pub fn has_native_operands(self) -> bool {
        self >= Self::NativeOperands
    }

    /// Whether this row retains typed formatting and collection method selections.
    pub fn has_selected_effects(self) -> bool {
        self >= Self::SelectedEffects
    }

    /// Whether this row retains exact sequence read projections.
    pub fn has_sequence_reads(self) -> bool {
        self >= Self::SequenceReads
    }

    /// Whether call selectors may describe retained source boundaries.
    pub fn has_source_boundaries(self) -> bool {
        self >= Self::SourceBoundaries
    }

    /// Whether this row retains native guard selectors for source static methods.
    pub fn has_static_methods(self) -> bool {
        self >= Self::StaticMethods
    }

    /// Whether this row admits checked operand reads at native and intrinsic boundaries.
    pub fn has_operand_reads(self) -> bool {
        self >= Self::OperandReads
    }

    /// Whether this row admits the sequence builtin, frozen snapshot and comparison tags.
    pub fn has_sequence_operations(self) -> bool {
        self >= Self::SequenceOperations
    }

    /// Whether this row admits typed generic source and projected argument effects.
    pub fn has_operand_projections(self) -> bool {
        self >= Self::OperandProjections
    }

    /// Whether this row admits retained capture sources and all supported nested closure roles.
    pub fn has_capture_sources(self) -> bool {
        self >= Self::ClosureCaptures
    }

    /// Whether this row admits the declaration tags for retained indexed alias reads.
    pub fn has_projected_reads(self) -> bool {
        self >= Self::ProjectedReads
    }

    /// Whether this row admits ordinary operands of a checked source instance method.
    pub fn has_method_arguments(self) -> bool {
        self >= Self::MethodArguments
    }

    /// Whether a checked runtime effect can name the local that selects its exact ABI.
    pub fn has_typed_runtime(self) -> bool {
        self >= Self::TypedRuntime
    }

    /// Whether this row can name the payload to prepare for a checked carrier variant.
    pub fn has_carrier_write(self) -> bool {
        self >= Self::CarrierWrite
    }

    /// Whether the Clone selector names a projected receiver instead of only a plain local.
    pub fn has_projected_clone(self) -> bool {
        self >= Self::ProjectedClone
    }

    /// Whether a checked static method may select a field and its lexical forwarder site.
    pub fn has_static_projection(self) -> bool {
        self >= Self::StaticProjection
    }

    /// Whether the row can select an ordered splice or an independent whole-collection copy.
    pub fn has_aggregate_spread(self) -> bool {
        self >= Self::AggregateSpread
    }

    /// Whether the row can select the checked operand of an enumeration.
    pub fn has_enumeration(self) -> bool {
        self >= Self::EnumerationAndSnapshot
    }

    /// Whether the row retains whole-cell reads.
    pub fn has_static_accesses(self) -> bool {
        self >= Self::EnumerationAndSnapshot
    }

    /// Whether operands can select an indexed field rather than a whole-element read.
    pub fn has_indexed_fields(self) -> bool {
        self >= Self::IndexedFields
    }

    /// Whether the row retains a guarded field writer's exact helper site and ABI input.
    pub fn has_static_field_writes(self) -> bool {
        self >= Self::StaticFieldWrites
    }

    /// Whether a comparison can retain both canonical operand paths.
    pub fn has_projected_comparisons(self) -> bool {
        self >= Self::ProjectedComparisons
    }

    /// Whether a checked builtin can select an exact scalar helper or sequence extremum.
    pub fn has_scalar_selections(self) -> bool {
        self >= Self::ScalarSelections
    }

    /// Whether a checked static read records the collection operation and its exact guard.
    pub fn has_static_collection_reads(self) -> bool {
        self >= Self::StaticCollectionReads
    }

    /// Whether a checked constructor records its selected omitted slots.
    pub fn has_constructor_defaults(self) -> bool {
        self >= Self::ConstructorDefaults
    }

    /// Whether a checked operand can keep its exact narrowed payload path.
    pub fn has_checked_payloads(self) -> bool {
        self >= Self::CheckedPayloads
    }

    /// Does this record retain exact tuple elements, enum operands and byte slice loans?
    pub fn has_aggregate_operands(self) -> bool {
        self >= Self::OwnedBoundaries
    }

    /// Does this record retain stateless callable local selections as distinct from closure sites?
    pub fn has_callable_inputs(self) -> bool {
        self >= Self::CallableInputs
    }

    /// Does this record retain the checked key that selects an exclusive collection receiver?
    pub fn has_indexed_methods(self) -> bool {
        self >= Self::IndexedMethods
    }

    /// Does this record carry checked text checkpoint storage and the corresponding scalar reads?
    pub fn has_text_checkpoints(self) -> bool {
        self >= Self::TextCheckpoints
    }

    /// Does this record carry indexed nominal method receivers?
    pub fn has_indexed_receivers(self) -> bool {
        self >= Self::IndexedReceivers
    }

    /// Whether this row lends projected collection inputs and positional tuple copy slots.
    pub fn has_collection_operands(self) -> bool {
        self >= Self::CollectionOperands
    }

    /// Whether this row admits the generic dictionary lookup-with-default tag.
    pub fn has_dictionary_defaults(self) -> bool {
        self >= Self::DictionaryDefault
    }
}

impl NominalFrameVersion {
    /// Select the version's immutable dictionary and prepared reader once per process.
    fn schema(
        self,
    ) -> (
        &'static [Description],
        &'static LazyLock<Result<PreparedWireReader, String>>,
    ) {
        macro_rules! prepared_schema {
            ($version:ident, $label:literal $(,)?) => {{
                static DESCRIPTIONS: LazyLock<Vec<Description>> =
                    LazyLock::new(|| descriptions(NominalFrameVersion::$version));
                static READER: LazyLock<Result<PreparedWireReader, String>> =
                    LazyLock::new(|| PreparedWireReader::create(ROOT, &DESCRIPTIONS, $label));
                (&DESCRIPTIONS, &READER)
            }};
        }
        match self {
            Self::Storage => prepared_schema!(Storage, "namespace nominal frames"),
            Self::Foreign => prepared_schema!(Foreign, "namespace nominal frames with foreign uses"),
            Self::Metadata => prepared_schema!(Metadata, "namespace nominal frames with field tables"),
            Self::Closure => prepared_schema!(Closure, "namespace nominal frames with closure sites"),
            Self::NativeCall => prepared_schema!(NativeCall, "namespace nominal frames with native calls"),
            Self::CompiledCall => prepared_schema!(CompiledCall, "namespace nominal frames with compiled calls"),
            Self::CompiledMethod => prepared_schema!(CompiledMethod, "namespace nominal frames with compiled methods"),
            Self::List => prepared_schema!(List, "namespace nominal frames with list uses"),
            Self::Clone => prepared_schema!(Clone, "namespace nominal frames with clone uses"),
            Self::ListIterator => {
                prepared_schema!(ListIterator, "namespace nominal frames with consuming list iterators")
            }
            Self::ListField => prepared_schema!(ListField, "namespace nominal frames with checked list fields"),
            Self::SharedClosure => {
                prepared_schema!(SharedClosure, "namespace nominal frames with shared closure captures")
            }
            Self::ConditionalClosure => prepared_schema!(
                ConditionalClosure,
                "namespace nominal frames with conditional closure paths"
            ),
            Self::DictionaryDefault => {
                prepared_schema!(DictionaryDefault, "namespace nominal frames with dictionary defaults")
            }
            Self::CollectionAccess => prepared_schema!(
                CollectionAccess,
                "namespace nominal frames with checked collection access"
            ),
            Self::NativeOperands => {
                prepared_schema!(NativeOperands, "namespace nominal frames with checked native operands")
            }
            Self::SelectedEffects => {
                prepared_schema!(SelectedEffects, "namespace nominal frames with checked native effects")
            }
            Self::SequenceReads => {
                prepared_schema!(SequenceReads, "namespace nominal frames with checked sequence reads")
            }
            Self::SourceBoundaries => prepared_schema!(
                SourceBoundaries,
                "namespace nominal frames with checked source boundaries"
            ),
            Self::StaticMethods => prepared_schema!(
                StaticMethods,
                "namespace nominal frames with checked static method guards"
            ),
            Self::OperandReads => prepared_schema!(OperandReads, "namespace nominal frames with checked operand reads"),
            Self::SequenceOperations => prepared_schema!(
                SequenceOperations,
                "namespace nominal frames with checked sequence operations"
            ),
            Self::OperandProjections => prepared_schema!(
                OperandProjections,
                "namespace nominal frames with checked operand projections"
            ),
            Self::ClosureCaptures => prepared_schema!(
                ClosureCaptures,
                "namespace nominal frames with checked closure captures"
            ),
            Self::ProjectedReads => {
                prepared_schema!(ProjectedReads, "namespace nominal frames with checked indexed aliases")
            }
            Self::MethodArguments => {
                prepared_schema!(MethodArguments, "namespace nominal frames with checked method operands")
            }
            Self::TypedRuntime => {
                prepared_schema!(TypedRuntime, "namespace nominal frames with checked runtime carriers")
            }
            Self::CarrierWrite => prepared_schema!(
                CarrierWrite,
                "namespace nominal frames with checked carrier payload construction"
            ),
            Self::ProjectedClone => prepared_schema!(
                ProjectedClone,
                "namespace nominal frames with checked projected Clone calls"
            ),
            Self::StaticProjection => prepared_schema!(
                StaticProjection,
                "namespace nominal frames with checked static field methods"
            ),
            Self::AggregateSpread => prepared_schema!(
                AggregateSpread,
                "namespace nominal frames with checked aggregate spreads"
            ),
            Self::EnumerationAndSnapshot => prepared_schema!(
                EnumerationAndSnapshot,
                "namespace nominal frames with enumeration and static snapshot facts",
            ),
            Self::IndexedFields => prepared_schema!(IndexedFields, "namespace nominal frames with indexed fields"),
            Self::StaticFieldWrites => {
                prepared_schema!(StaticFieldWrites, "namespace nominal frames with static field writers")
            }
            Self::ProjectedComparisons => {
                prepared_schema!(
                    ProjectedComparisons,
                    "namespace nominal frames with projected comparisons"
                )
            }
            Self::ScalarSelections => {
                prepared_schema!(ScalarSelections, "namespace nominal frames with scalar selections")
            }
            Self::StaticCollectionReads => {
                prepared_schema!(
                    StaticCollectionReads,
                    "namespace nominal frames with guarded collection reads"
                )
            }
            Self::ConstructorDefaults => {
                prepared_schema!(
                    ConstructorDefaults,
                    "namespace nominal frames with constructor defaults"
                )
            }
            Self::CollectionOperands => {
                prepared_schema!(
                    CollectionOperands,
                    "namespace nominal frames with checked collection operands"
                )
            }
            Self::IndexedReceivers => {
                prepared_schema!(
                    IndexedReceivers,
                    "namespace nominal frames with indexed method receivers"
                )
            }
            Self::TextCheckpoints => {
                prepared_schema!(
                    TextCheckpoints,
                    "namespace nominal frames with checked text checkpoints"
                )
            }
            Self::IndexedMethods => {
                prepared_schema!(
                    IndexedMethods,
                    "namespace nominal frames with checked indexed collection receivers"
                )
            }
            Self::CallableInputs => {
                prepared_schema!(CallableInputs, "namespace nominal frames with checked callable inputs")
            }
            Self::OwnedBoundaries => {
                prepared_schema!(
                    OwnedBoundaries,
                    "namespace nominal frames with typed aggregate and slice boundaries"
                )
            }
            Self::CheckedPayloads => {
                prepared_schema!(
                    CheckedPayloads,
                    "namespace nominal frames with checked payload operands"
                )
            }
        }
    }

    /// Select the persisted discriminator. The initial storage row is plain Crumb.
    fn prefix(self) -> &'static [u8] {
        match self {
            Self::Storage => &[],
            Self::Foreign => FOREIGN_FRAME_VERSION,
            Self::Metadata => METADATA_FRAME_VERSION,
            Self::Closure => CLOSURE_FRAME_VERSION,
            Self::NativeCall => NATIVE_CALL_FRAME_VERSION,
            Self::CompiledCall => COMPILED_CALL_FRAME_VERSION,
            Self::CompiledMethod => COMPILED_METHOD_FRAME_VERSION,
            Self::List => LIST_FRAME_VERSION,
            Self::Clone => CLONE_FRAME_VERSION,
            Self::ListIterator => LIST_ITERATOR_FRAME_VERSION,
            Self::ListField => LIST_FIELD_FRAME_VERSION,
            Self::SharedClosure => SHARED_CLOSURE_FRAME_VERSION,
            Self::ConditionalClosure => CONDITIONAL_CLOSURE_FRAME_VERSION,
            Self::DictionaryDefault => DICTIONARY_DEFAULT_FRAME_VERSION,
            Self::CollectionAccess => COLLECTION_ACCESS_FRAME_VERSION,
            Self::NativeOperands => NATIVE_OPERANDS_FRAME_VERSION,
            Self::SelectedEffects => SELECTED_EFFECTS_FRAME_VERSION,
            Self::SequenceReads => SEQUENCE_READS_FRAME_VERSION,
            Self::SourceBoundaries => SOURCE_BOUNDARIES_FRAME_VERSION,
            Self::StaticMethods => STATIC_METHODS_FRAME_VERSION,
            Self::OperandReads => OPERAND_READS_FRAME_VERSION,
            Self::SequenceOperations => SEQUENCE_OPERATIONS_FRAME_VERSION,
            Self::OperandProjections => OPERAND_PROJECTIONS_FRAME_VERSION,
            Self::ClosureCaptures => CLOSURE_CAPTURES_FRAME_VERSION,
            Self::ProjectedReads => PROJECTED_READS_FRAME_VERSION,
            Self::MethodArguments => METHOD_ARGUMENTS_FRAME_VERSION,
            Self::TypedRuntime => TYPED_RUNTIME_FRAME_VERSION,
            Self::CarrierWrite => CARRIER_WRITE_FRAME_VERSION,
            Self::ProjectedClone => PROJECTED_CLONE_FRAME_VERSION,
            Self::StaticProjection => STATIC_PROJECTION_FRAME_VERSION,
            Self::AggregateSpread => AGGREGATE_SPREAD_FRAME_VERSION,
            Self::EnumerationAndSnapshot => ENUMERATION_AND_SNAPSHOT_FRAME_VERSION,
            Self::IndexedFields => INDEXED_FIELDS_FRAME_VERSION,
            Self::StaticFieldWrites => STATIC_WRITES_FRAME_VERSION,
            Self::ProjectedComparisons => PROJECTED_COMPARE_FRAME_VERSION,
            Self::ScalarSelections => SCALAR_SELECTION_FRAME_VERSION,
            Self::StaticCollectionReads => STATIC_COLLECTION_READ_FRAME_VERSION,
            Self::ConstructorDefaults => CONSTRUCTOR_DEFAULT_FRAME_VERSION,
            Self::CheckedPayloads => CHECKED_PAYLOAD_FRAME_VERSION,
            Self::OwnedBoundaries => OWNED_BOUNDARY_FRAME_VERSION,
            Self::CallableInputs => CALLABLE_INPUT_FRAME_VERSION,
            Self::IndexedMethods => INDEXED_METHOD_FRAME_VERSION,
            Self::TextCheckpoints => TEXT_CHECKPOINT_FRAME_VERSION,
            Self::IndexedReceivers => INDEXED_RECEIVER_FRAME_VERSION,
            Self::CollectionOperands => COLLECTION_OPERAND_FRAME_VERSION,
        }
    }
}

/// Write only the typed projection needed by the selected frame demands, preserving earlier row bytes.
pub fn encode_nominal_frame_atoms(value: &NamespaceAtom, version: NominalFrameVersion) -> Result<Vec<u8>, String> {
    let (descriptions, _) = version.schema();
    let row = encode_checked_projection(ROOT, descriptions, value)?;
    let prefix = version.prefix();
    if prefix.is_empty() {
        return Ok(row);
    }
    let mut encoded = Vec::with_capacity(prefix.len() + row.len());
    encoded.extend_from_slice(prefix);
    encoded.extend(row);
    Ok(encoded)
}

/// Select the exact description before admitting the row, preserving earlier nominal records.
pub fn decode_nominal_frame_atoms(encoded: &[u8]) -> Result<(NamespaceAtom, NominalFrameVersion), String> {
    let (version, row) = if let Some(row) = encoded.strip_prefix(COLLECTION_OPERAND_FRAME_VERSION) {
        (NominalFrameVersion::CollectionOperands, row)
    } else if let Some(row) = encoded.strip_prefix(INDEXED_RECEIVER_FRAME_VERSION) {
        (NominalFrameVersion::IndexedReceivers, row)
    } else if let Some(row) = encoded.strip_prefix(TEXT_CHECKPOINT_FRAME_VERSION) {
        (NominalFrameVersion::TextCheckpoints, row)
    } else if let Some(row) = encoded.strip_prefix(INDEXED_METHOD_FRAME_VERSION) {
        (NominalFrameVersion::IndexedMethods, row)
    } else if let Some(row) = encoded.strip_prefix(CALLABLE_INPUT_FRAME_VERSION) {
        (NominalFrameVersion::CallableInputs, row)
    } else if let Some(row) = encoded.strip_prefix(OWNED_BOUNDARY_FRAME_VERSION) {
        (NominalFrameVersion::OwnedBoundaries, row)
    } else if let Some(row) = encoded.strip_prefix(CHECKED_PAYLOAD_FRAME_VERSION) {
        (NominalFrameVersion::CheckedPayloads, row)
    } else if let Some(row) = encoded.strip_prefix(CONSTRUCTOR_DEFAULT_FRAME_VERSION) {
        (NominalFrameVersion::ConstructorDefaults, row)
    } else if let Some(row) = encoded.strip_prefix(STATIC_COLLECTION_READ_FRAME_VERSION) {
        (NominalFrameVersion::StaticCollectionReads, row)
    } else if let Some(row) = encoded.strip_prefix(SCALAR_SELECTION_FRAME_VERSION) {
        (NominalFrameVersion::ScalarSelections, row)
    } else if let Some(row) = encoded.strip_prefix(PROJECTED_COMPARE_FRAME_VERSION) {
        (NominalFrameVersion::ProjectedComparisons, row)
    } else if let Some(row) = encoded.strip_prefix(STATIC_WRITES_FRAME_VERSION) {
        (NominalFrameVersion::StaticFieldWrites, row)
    } else if let Some(row) = encoded.strip_prefix(INDEXED_FIELDS_FRAME_VERSION) {
        (NominalFrameVersion::IndexedFields, row)
    } else if let Some(row) = encoded.strip_prefix(ENUMERATION_AND_SNAPSHOT_FRAME_VERSION) {
        (NominalFrameVersion::EnumerationAndSnapshot, row)
    } else if let Some(row) = encoded.strip_prefix(AGGREGATE_SPREAD_FRAME_VERSION) {
        (NominalFrameVersion::AggregateSpread, row)
    } else if let Some(row) = encoded.strip_prefix(STATIC_PROJECTION_FRAME_VERSION) {
        (NominalFrameVersion::StaticProjection, row)
    } else if let Some(row) = encoded.strip_prefix(PROJECTED_CLONE_FRAME_VERSION) {
        (NominalFrameVersion::ProjectedClone, row)
    } else if let Some(row) = encoded.strip_prefix(CARRIER_WRITE_FRAME_VERSION) {
        (NominalFrameVersion::CarrierWrite, row)
    } else if let Some(row) = encoded.strip_prefix(TYPED_RUNTIME_FRAME_VERSION) {
        (NominalFrameVersion::TypedRuntime, row)
    } else if let Some(row) = encoded.strip_prefix(METHOD_ARGUMENTS_FRAME_VERSION) {
        (NominalFrameVersion::MethodArguments, row)
    } else if let Some(row) = encoded.strip_prefix(PROJECTED_READS_FRAME_VERSION) {
        (NominalFrameVersion::ProjectedReads, row)
    } else if let Some(row) = encoded.strip_prefix(CLOSURE_CAPTURES_FRAME_VERSION) {
        (NominalFrameVersion::ClosureCaptures, row)
    } else if let Some(row) = encoded.strip_prefix(OPERAND_PROJECTIONS_FRAME_VERSION) {
        (NominalFrameVersion::OperandProjections, row)
    } else if let Some(row) = encoded.strip_prefix(SEQUENCE_OPERATIONS_FRAME_VERSION) {
        (NominalFrameVersion::SequenceOperations, row)
    } else if let Some(row) = encoded.strip_prefix(OPERAND_READS_FRAME_VERSION) {
        (NominalFrameVersion::OperandReads, row)
    } else if let Some(row) = encoded.strip_prefix(STATIC_METHODS_FRAME_VERSION) {
        (NominalFrameVersion::StaticMethods, row)
    } else if let Some(row) = encoded.strip_prefix(SOURCE_BOUNDARIES_FRAME_VERSION) {
        (NominalFrameVersion::SourceBoundaries, row)
    } else if let Some(row) = encoded.strip_prefix(SEQUENCE_READS_FRAME_VERSION) {
        (NominalFrameVersion::SequenceReads, row)
    } else if let Some(row) = encoded.strip_prefix(SELECTED_EFFECTS_FRAME_VERSION) {
        (NominalFrameVersion::SelectedEffects, row)
    } else if let Some(row) = encoded.strip_prefix(NATIVE_OPERANDS_FRAME_VERSION) {
        (NominalFrameVersion::NativeOperands, row)
    } else if let Some(row) = encoded.strip_prefix(COLLECTION_ACCESS_FRAME_VERSION) {
        (NominalFrameVersion::CollectionAccess, row)
    } else if let Some(row) = encoded.strip_prefix(DICTIONARY_DEFAULT_FRAME_VERSION) {
        (NominalFrameVersion::DictionaryDefault, row)
    } else if let Some(row) = encoded.strip_prefix(CONDITIONAL_CLOSURE_FRAME_VERSION) {
        (NominalFrameVersion::ConditionalClosure, row)
    } else if let Some(row) = encoded.strip_prefix(SHARED_CLOSURE_FRAME_VERSION) {
        (NominalFrameVersion::SharedClosure, row)
    } else if let Some(row) = encoded.strip_prefix(LIST_FIELD_FRAME_VERSION) {
        (NominalFrameVersion::ListField, row)
    } else if let Some(row) = encoded.strip_prefix(LIST_ITERATOR_FRAME_VERSION) {
        (NominalFrameVersion::ListIterator, row)
    } else if let Some(row) = encoded.strip_prefix(CLONE_FRAME_VERSION) {
        (NominalFrameVersion::Clone, row)
    } else if let Some(row) = encoded.strip_prefix(LIST_FRAME_VERSION) {
        (NominalFrameVersion::List, row)
    } else if let Some(row) = encoded.strip_prefix(COMPILED_METHOD_FRAME_VERSION) {
        (NominalFrameVersion::CompiledMethod, row)
    } else if let Some(row) = encoded.strip_prefix(COMPILED_CALL_FRAME_VERSION) {
        (NominalFrameVersion::CompiledCall, row)
    } else if let Some(row) = encoded.strip_prefix(NATIVE_CALL_FRAME_VERSION) {
        (NominalFrameVersion::NativeCall, row)
    } else if let Some(row) = encoded.strip_prefix(CLOSURE_FRAME_VERSION) {
        (NominalFrameVersion::Closure, row)
    } else if let Some(row) = encoded.strip_prefix(METADATA_FRAME_VERSION) {
        (NominalFrameVersion::Metadata, row)
    } else if let Some(row) = encoded.strip_prefix(FOREIGN_FRAME_VERSION) {
        (NominalFrameVersion::Foreign, row)
    } else if encoded.starts_with(LEGACY_FRAME_MAGIC) {
        (NominalFrameVersion::Storage, encoded)
    } else {
        return Err("unsupported namespace nominal frame version".into());
    };
    let (_, reader) = version.schema();
    Ok((
        decode_prepared_checked_projection(reader.as_ref().map_err(Clone::clone)?, row)?,
        version,
    ))
}

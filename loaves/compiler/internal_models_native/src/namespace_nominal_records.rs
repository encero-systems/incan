//! Positioned nominal-discovery inputs independent of executable statements.

use std::sync::LazyLock;

use incan_lang::lang::surface::dict_methods::DictMethodId;
use incan_lang::lang::surface::list_methods::ListMethodId;
use incan_lang::lang::surface::set_methods::SetMethodId;
use incan_semantics_core::body_ir::{CheckedForeignCall, FormatStyle, TypeMetadataTarget};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind, SymbolOrigin};
use internal_models_bindings::Description;

use crate::crumb_rows::{ModelField, model_description};
use crate::namespace_rows::{NamespaceAtom, decode_prepared_checked_projection, encode_checked_projection};
use crate::namespace_schema::executable_type_descriptions;
use crate::plan_wire_rows::PreparedWireReader;

#[path = "namespace_closure_records.rs"]
mod closure_records;
pub use closure_records::{
    ClosureBranch, ClosureCaptureAccess, ClosureCaptureSource, ClosureFrameFacts, ClosureRegion,
};

#[path = "namespace_sequence_records.rs"]
mod sequence_records;
pub use sequence_records::{CheckedComparison, CheckedSequenceBuiltin};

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
    pub runtime_calls: Vec<(String, usize)>,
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
    /// Named Rust constant operands used by this checked body.
    pub rust_items: Vec<String>,
}

/// Exact source method and checked storage supplies for a whole static receiver.
#[derive(Debug, PartialEq)]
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
}

/// One checked value use whose exact native storage determines its Clone operation.
#[derive(Debug, PartialEq)]
pub struct OwnedCloneFacts {
    /// The local supplying the value or selected pattern payload.
    pub local: usize,
    /// Canonical prefix of the selected value, empty for an unprojected local or payload slot.
    pub fields: Vec<FrameFieldRead>,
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

/// A checked native call's declaration selector, with its source site and plain result slot.
#[derive(Debug, PartialEq)]
pub struct NativeCallFacts {
    /// Canonical Rust item or compiled Loaf callable selected by the checker.
    pub target: CanonicalSymbolId,
    /// The call's native type arguments in checked declaration order.
    pub arguments: Vec<IncanType>,
    /// The whole checked receiver local when a source or compiled method selects the signature.
    pub receiver: Option<usize>,
    /// The whole checked destination local, when the call directly initializes one.
    pub result: Option<usize>,
    /// Written operands that can require boundary effects once the selected ABI is available.
    pub operands: Vec<NativeOperandFacts>,
    /// Source byte offset for the selected native declaration.
    pub start: usize,
}

impl NativeCallFacts {
    /// Determine whether the checked selector uses source operands beyond the original Rust-item format.
    pub fn uses_source_boundary(&self) -> bool {
        !self.operands.is_empty()
            && self.receiver.is_none()
            && matches!(
                self.target.origin,
                SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }
            )
            && (self.target.kind == SemanticSourceTargetKind::Function
                || matches!(
                    self.target.kind,
                    SemanticSourceTargetKind::Model
                        | SemanticSourceTargetKind::Class
                        | SemanticSourceTargetKind::Newtype
                ) && self.arguments.is_empty()
                    && self.result.is_some())
    }

    /// Whether this boundary retains the ordinary arguments of a selected source instance method.
    pub fn uses_method_arguments(&self) -> bool {
        !self.operands.is_empty()
            && self.receiver.is_some()
            && self.arguments.is_empty()
            && self.target.kind == SemanticSourceTargetKind::Method
            && matches!(
                self.target.origin,
                SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }
            )
    }

    /// Whether this boundary uses an exact generic application or a projected native operand.
    pub fn uses_operand_projection(&self) -> bool {
        self.uses_source_boundary() && !self.arguments.is_empty()
            || self
                .operands
                .iter()
                .any(|operand| operand.access != CheckedOperandAccess::Direct)
    }
}

/// A checked argument's declared slot and source storage, without its executable expression.
#[derive(Debug, PartialEq)]
pub struct NativeOperandFacts {
    /// Declared parameter slot, retaining the checker's binding.
    pub parameter: usize,
    /// Source local or literal and the checked ownership decision.
    pub value: CheckedTextInput,
    /// Canonical field path from the source local to the stored argument.
    pub fields: Vec<FrameFieldRead>,
    /// How the checked source selects its stored argument or materializes an exact literal.
    pub access: CheckedOperandAccess,
}

/// The selection from a canonical operand prefix needed by a typed call boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CheckedOperandAccess {
    /// Pass the retained place or text literal directly through its parameter boundary.
    #[default]
    Direct,
    /// Read one retained sequence element or dictionary key.
    Index {
        /// Checked source of key or index, when it needs native materialization.
        key: CheckedTextInput,
        /// The checked source can lend this element to a shared argument slot.
        borrowed: bool,
    },
    /// Materialize a new vector for the checked bounds of a slice.
    Slice,
    /// Materialize a byte vector, with writes only when the literal supplies bytes.
    BytesLiteral { nonempty: bool },
}

/// One checked clone call, independent of the executable operand it borrows.
#[derive(Debug, PartialEq)]
pub struct CloneCallFacts {
    /// The whole local that determines the native receiver layout.
    pub local: usize,
    /// Standard trait slot, or no slot for a checked builtin clone.
    pub trait_slot: Option<CanonicalSymbolId>,
    /// Whether a checked standard trait application already established the authoring slot.
    pub checked_slot: bool,
    /// The lexical source offset of the clone operation.
    pub start: usize,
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
    /// Store an operand in a checked field, owning the collection or text that field holds.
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
    /// Materialize a checked Option or Result payload.
    CarrierRead(CarrierReadFacts),
    /// Compare a checked left slot and right slot without taking either operand.
    Compare {
        /// Closed right-operand slot.
        right: usize,
        /// One of the checked equality or ordering operations.
        comparison: CheckedComparison,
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

/// One method's checked receiver path and operand materialization.
#[derive(Debug, PartialEq)]
pub struct CollectionMethodFacts {
    /// Canonical fields selected from the receiver's local.
    pub fields: Vec<FrameFieldRead>,
    /// Method selected by the checker or by typed membership syntax.
    pub method: CheckedCollectionMethod,
    /// Written inputs after the receiver, in evaluation order.
    pub inputs: Vec<CheckedTextInput>,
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
    /// Earlier literal closure statement that produced the argument's current value.
    pub source: usize,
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

    /// Whether this row admits the generic dictionary lookup-with-default tag.
    pub fn has_dictionary_defaults(self) -> bool {
        self >= Self::DictionaryDefault
    }
}

/// Keep the same checked type dictionary while admitting versioned frame-demand tuples.
fn descriptions(selected: NominalFrameVersion) -> Vec<Description> {
    let mut descriptions = executable_type_descriptions(false);
    let common = concat!(
        "list<tuple<string,string,u64,",
        "list<tuple<option<string>,option<enum@b0e0f36c4c22>,list<enum@b0e0f36c4c22>,boolean>>,",
        "tuple<boolean,list<tuple<u64,u64>>,",
        "list<tuple<i64,option<string>,list<enum@b0e0f36c4c22>,option<u64>,boolean>>,",
        "list<tuple<string,option<u64>,option<enum@b0e0f36c4c22>>>,",
        "list<tuple<string,u64>>,tuple<list<i64>,list<i64>,list<i64>>",
    );
    let foreign = concat!(
        ",list<tuple<string,string,string,string,string,string,boolean,string,",
        "list<enum@b0e0f36c4c22>,enum@b0e0f36c4c22,u64>>",
    );
    let field_table = "list<tuple<string,string,enum@b0e0f36c4c22,u64>>";
    let closure = "list<tuple<u64,u64,u64,list<u64>,list<boolean>,boolean,boolean,boolean>>";
    let shared_closure = "list<tuple<u64,u64,u64,list<u64>,list<boolean>,boolean,boolean,boolean,list<u64>>>";
    let conditional_closure =
        "list<tuple<u64,u64,u64,list<u64>,list<boolean>,boolean,boolean,boolean,list<u64>,list<tuple<u64,boolean>>>>";
    let callback = "list<tuple<u64,u64,string,u64,u64>>";
    let native_call = "list<tuple<string,list<enum@b0e0f36c4c22>,option<u64>,u64>>";
    let compiled_method = "list<tuple<string,list<enum@b0e0f36c4c22>,option<u64>,u64,option<u64>>>";
    let native_operands = if selected.has_operand_projections() {
        concat!(
            "list<tuple<string,list<enum@b0e0f36c4c22>,option<u64>,u64,option<u64>,",
            "list<tuple<u64,tuple<u64,option<u64>,boolean>,list<tuple<string,string>>,",
            "tuple<u64,option<tuple<u64,option<u64>,boolean>>,boolean>>>>>",
        )
    } else {
        concat!(
            "list<tuple<string,list<enum@b0e0f36c4c22>,option<u64>,u64,option<u64>,",
            "list<tuple<u64,tuple<u64,option<u64>,boolean>,list<tuple<string,string>>>>>>",
        )
    };
    let list_effects = "list<tuple<u64,u64,u64,option<u64>>>,list<u64>";
    let list_field_effects = "list<tuple<u64,u64,u64,option<u64>,list<tuple<string,string>>>>,list<u64>";
    let collection_access = concat!(
        "list<tuple<u64,u64,u64,option<u64>,list<tuple<string,string>>,option<u64>,",
        "list<tuple<tuple<u64,option<u64>,boolean>,option<tuple<u64,option<u64>,boolean>>>>>>,list<u64>",
    );
    let method_access = concat!(
        "list<tuple<u64,u64,u64,option<u64>,list<tuple<string,string>>,option<u64>,",
        "list<tuple<tuple<u64,option<u64>,boolean>,option<tuple<u64,option<u64>,boolean>>>>,option<string>>>,list<u64>",
    );
    let format_uses = "list<tuple<u64,u64,u64,list<tuple<string,string>>>>";
    let static_methods = "list<tuple<string,string,string,enum@b0e0f36c4c22,boolean,u64>>";
    let owned_clones = "list<tuple<u64,u64,boolean,list<tuple<string,string>>>>";
    let formatted_closure = if selected.has_capture_sources() {
        format!(
            "list<tuple<u64,u64,u64,list<u64>,list<boolean>,boolean,boolean,boolean,list<u64>,list<tuple<u64,u64,option<u64>>>,{format_uses},list<tuple<u64,u64,u64>>>>"
        )
    } else {
        format!(
            "list<tuple<u64,u64,u64,list<u64>,list<boolean>,boolean,boolean,boolean,list<u64>,list<tuple<u64,boolean>>,{format_uses}>>"
        )
    };
    let clones = "list<tuple<u64,option<string>,boolean,u64>>";
    let (version, tail) = match selected {
        NominalFrameVersion::Storage => ("incan.compiler.namespace-nominal-frames/4", String::new()),
        NominalFrameVersion::Foreign => ("incan.compiler.namespace-nominal-frames/5", foreign.to_owned()),
        NominalFrameVersion::Metadata => (
            "incan.compiler.namespace-nominal-frames/6",
            format!("{foreign},{field_table}"),
        ),
        NominalFrameVersion::Closure => (
            "incan.compiler.namespace-nominal-frames/7",
            format!("{foreign},{field_table},{closure},{callback}"),
        ),
        NominalFrameVersion::NativeCall => (
            "incan.compiler.namespace-nominal-frames/8",
            format!("{foreign},{field_table},{closure},{callback},{native_call}"),
        ),
        NominalFrameVersion::CompiledCall => (
            "incan.compiler.namespace-nominal-frames/9",
            format!("{foreign},{field_table},{closure},{callback},{native_call}"),
        ),
        NominalFrameVersion::CompiledMethod => (
            "incan.compiler.namespace-nominal-frames/10",
            format!("{foreign},{field_table},{closure},{callback},{compiled_method}"),
        ),
        NominalFrameVersion::List => (
            "incan.compiler.namespace-nominal-frames/11",
            format!("{foreign},{field_table},{closure},{callback},{compiled_method},{list_effects}"),
        ),
        NominalFrameVersion::Clone => (
            "incan.compiler.namespace-nominal-frames/12",
            format!("{foreign},{field_table},{closure},{callback},{compiled_method},{list_effects},{clones}"),
        ),
        NominalFrameVersion::ListIterator => (
            "incan.compiler.namespace-nominal-frames/13",
            format!("{foreign},{field_table},{closure},{callback},{compiled_method},{list_effects},{clones}"),
        ),
        NominalFrameVersion::ListField => (
            "incan.compiler.namespace-nominal-frames/14",
            format!("{foreign},{field_table},{closure},{callback},{compiled_method},{list_field_effects},{clones}"),
        ),
        NominalFrameVersion::SharedClosure => (
            "incan.compiler.namespace-nominal-frames/15",
            format!(
                "{foreign},{field_table},{shared_closure},{callback},{compiled_method},{list_field_effects},{clones}"
            ),
        ),
        NominalFrameVersion::ConditionalClosure => (
            "incan.compiler.namespace-nominal-frames/16",
            format!(
                "{foreign},{field_table},{conditional_closure},{callback},{compiled_method},{list_field_effects},{clones}"
            ),
        ),
        NominalFrameVersion::DictionaryDefault => (
            "incan.compiler.namespace-nominal-frames/17",
            format!(
                "{foreign},{field_table},{conditional_closure},{callback},{compiled_method},{list_field_effects},{clones}"
            ),
        ),
        NominalFrameVersion::CollectionAccess => (
            "incan.compiler.namespace-nominal-frames/18",
            format!(
                "{foreign},{field_table},{conditional_closure},{callback},{compiled_method},{collection_access},{clones}"
            ),
        ),
        NominalFrameVersion::NativeOperands => (
            "incan.compiler.namespace-nominal-frames/19",
            format!(
                "{foreign},{field_table},{conditional_closure},{callback},{native_operands},{collection_access},{clones}"
            ),
        ),
        NominalFrameVersion::SelectedEffects
        | NominalFrameVersion::SequenceReads
        | NominalFrameVersion::SourceBoundaries
        | NominalFrameVersion::StaticMethods
        | NominalFrameVersion::OperandReads
        | NominalFrameVersion::SequenceOperations
        | NominalFrameVersion::OperandProjections
        | NominalFrameVersion::ClosureCaptures
        | NominalFrameVersion::ProjectedReads
        | NominalFrameVersion::MethodArguments => (
            match selected {
                NominalFrameVersion::MethodArguments => "incan.compiler.namespace-nominal-frames/29",
                NominalFrameVersion::ProjectedReads => "incan.compiler.namespace-nominal-frames/28",
                NominalFrameVersion::ClosureCaptures => "incan.compiler.namespace-nominal-frames/27",
                NominalFrameVersion::OperandProjections => "incan.compiler.namespace-nominal-frames/26",
                NominalFrameVersion::SequenceOperations => "incan.compiler.namespace-nominal-frames/25",
                NominalFrameVersion::OperandReads => "incan.compiler.namespace-nominal-frames/24",
                NominalFrameVersion::StaticMethods => "incan.compiler.namespace-nominal-frames/23",
                NominalFrameVersion::SourceBoundaries => "incan.compiler.namespace-nominal-frames/22",
                NominalFrameVersion::SequenceReads => "incan.compiler.namespace-nominal-frames/21",
                _ => "incan.compiler.namespace-nominal-frames/20",
            },
            format!(
                "{foreign},{field_table},{formatted_closure},{callback},{native_operands},{method_access},{clones},{format_uses}{}{}{}",
                if selected.has_sequence_reads() {
                    format!(",{owned_clones}")
                } else {
                    String::new()
                },
                if selected.has_static_methods() {
                    format!(",{static_methods}")
                } else {
                    String::new()
                },
                if selected.has_operand_reads() {
                    ",list<string>"
                } else {
                    ""
                },
            ),
        ),
    };
    descriptions.push(model_description(
        ROOT,
        version,
        &[ModelField::new(b"frames", "frames", &format!("{common}{tail}>>>"))],
    ));
    descriptions
}

impl NominalFrameVersion {
    /// Select the version's immutable dictionary and prepared reader once per process.
    fn schema(
        self,
    ) -> (
        &'static [Description],
        &'static LazyLock<Result<PreparedWireReader, String>>,
    ) {
        static LEGACY_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::Storage));
        static FOREIGN_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::Foreign));
        static METADATA_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::Metadata));
        static CLOSURE_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::Closure));
        static NATIVE_CALL_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::NativeCall));
        static COMPILED_CALL_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::CompiledCall));
        static COMPILED_METHOD_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::CompiledMethod));
        static LIST_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::List));
        static CLONE_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::Clone));
        static LIST_ITERATOR_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::ListIterator));
        static LIST_FIELD_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::ListField));
        static SHARED_CLOSURE_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::SharedClosure));
        static CONDITIONAL_CLOSURE_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::ConditionalClosure));
        static DICTIONARY_DEFAULT_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::DictionaryDefault));
        static COLLECTION_ACCESS_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::CollectionAccess));
        static NATIVE_OPERANDS_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::NativeOperands));
        static SELECTED_EFFECTS_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::SelectedEffects));
        static SEQUENCE_READS_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::SequenceReads));
        static SOURCE_BOUNDARIES_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::SourceBoundaries));
        static STATIC_METHODS_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::StaticMethods));
        static OPERAND_READS_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::OperandReads));
        static SEQUENCE_OPERATIONS_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::SequenceOperations));
        static OPERAND_PROJECTIONS_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::OperandProjections));
        static CLOSURE_CAPTURES_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::ClosureCaptures));
        static PROJECTED_READS_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::ProjectedReads));
        static METHOD_ARGUMENTS_DESCRIPTIONS: LazyLock<Vec<Description>> =
            LazyLock::new(|| descriptions(NominalFrameVersion::MethodArguments));
        static LEGACY_READER: LazyLock<Result<PreparedWireReader, String>> =
            LazyLock::new(|| PreparedWireReader::create(ROOT, &LEGACY_DESCRIPTIONS, "namespace nominal frames"));
        static FOREIGN_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &FOREIGN_DESCRIPTIONS,
                "namespace nominal frames with foreign uses",
            )
        });
        static METADATA_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &METADATA_DESCRIPTIONS,
                "namespace nominal frames with field tables",
            )
        });
        static CLOSURE_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &CLOSURE_DESCRIPTIONS,
                "namespace nominal frames with closure sites",
            )
        });
        static NATIVE_CALL_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &NATIVE_CALL_DESCRIPTIONS,
                "namespace nominal frames with native calls",
            )
        });
        static COMPILED_CALL_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &COMPILED_CALL_DESCRIPTIONS,
                "namespace nominal frames with compiled calls",
            )
        });
        static COMPILED_METHOD_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &COMPILED_METHOD_DESCRIPTIONS,
                "namespace nominal frames with compiled methods",
            )
        });
        static LIST_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(ROOT, &LIST_DESCRIPTIONS, "namespace nominal frames with list uses")
        });
        static CLONE_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(ROOT, &CLONE_DESCRIPTIONS, "namespace nominal frames with clone uses")
        });
        static LIST_ITERATOR_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &LIST_ITERATOR_DESCRIPTIONS,
                "namespace nominal frames with consuming list iterators",
            )
        });
        static LIST_FIELD_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &LIST_FIELD_DESCRIPTIONS,
                "namespace nominal frames with checked list fields",
            )
        });
        static SHARED_CLOSURE_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &SHARED_CLOSURE_DESCRIPTIONS,
                "namespace nominal frames with shared closure captures",
            )
        });
        static CONDITIONAL_CLOSURE_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &CONDITIONAL_CLOSURE_DESCRIPTIONS,
                "namespace nominal frames with conditional closure paths",
            )
        });
        static DICTIONARY_DEFAULT_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &DICTIONARY_DEFAULT_DESCRIPTIONS,
                "namespace nominal frames with dictionary defaults",
            )
        });
        static COLLECTION_ACCESS_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &COLLECTION_ACCESS_DESCRIPTIONS,
                "namespace nominal frames with checked collection access",
            )
        });
        static NATIVE_OPERANDS_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &NATIVE_OPERANDS_DESCRIPTIONS,
                "namespace nominal frames with checked native operands",
            )
        });
        static SELECTED_EFFECTS_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &SELECTED_EFFECTS_DESCRIPTIONS,
                "namespace nominal frames with checked native effects",
            )
        });
        static SEQUENCE_READS_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &SEQUENCE_READS_DESCRIPTIONS,
                "namespace nominal frames with checked sequence reads",
            )
        });
        static SOURCE_BOUNDARIES_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &SOURCE_BOUNDARIES_DESCRIPTIONS,
                "namespace nominal frames with checked source boundaries",
            )
        });
        static STATIC_METHODS_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &STATIC_METHODS_DESCRIPTIONS,
                "namespace nominal frames with checked static method guards",
            )
        });
        static OPERAND_READS_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &OPERAND_READS_DESCRIPTIONS,
                "namespace nominal frames with checked operand reads",
            )
        });
        static SEQUENCE_OPERATIONS_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &SEQUENCE_OPERATIONS_DESCRIPTIONS,
                "namespace nominal frames with checked sequence operations",
            )
        });
        static OPERAND_PROJECTIONS_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &OPERAND_PROJECTIONS_DESCRIPTIONS,
                "namespace nominal frames with checked operand projections",
            )
        });
        static CLOSURE_CAPTURES_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &CLOSURE_CAPTURES_DESCRIPTIONS,
                "namespace nominal frames with checked closure captures",
            )
        });
        static PROJECTED_READS_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &PROJECTED_READS_DESCRIPTIONS,
                "namespace nominal frames with checked indexed aliases",
            )
        });
        static METHOD_ARGUMENTS_READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
            PreparedWireReader::create(
                ROOT,
                &METHOD_ARGUMENTS_DESCRIPTIONS,
                "namespace nominal frames with checked method operands",
            )
        });
        match self {
            Self::Storage => (&LEGACY_DESCRIPTIONS, &LEGACY_READER),
            Self::Foreign => (&FOREIGN_DESCRIPTIONS, &FOREIGN_READER),
            Self::Metadata => (&METADATA_DESCRIPTIONS, &METADATA_READER),
            Self::Closure => (&CLOSURE_DESCRIPTIONS, &CLOSURE_READER),
            Self::NativeCall => (&NATIVE_CALL_DESCRIPTIONS, &NATIVE_CALL_READER),
            Self::CompiledCall => (&COMPILED_CALL_DESCRIPTIONS, &COMPILED_CALL_READER),
            Self::CompiledMethod => (&COMPILED_METHOD_DESCRIPTIONS, &COMPILED_METHOD_READER),
            Self::List => (&LIST_DESCRIPTIONS, &LIST_READER),
            Self::Clone => (&CLONE_DESCRIPTIONS, &CLONE_READER),
            Self::ListIterator => (&LIST_ITERATOR_DESCRIPTIONS, &LIST_ITERATOR_READER),
            Self::ListField => (&LIST_FIELD_DESCRIPTIONS, &LIST_FIELD_READER),
            Self::SharedClosure => (&SHARED_CLOSURE_DESCRIPTIONS, &SHARED_CLOSURE_READER),
            Self::ConditionalClosure => (&CONDITIONAL_CLOSURE_DESCRIPTIONS, &CONDITIONAL_CLOSURE_READER),
            Self::DictionaryDefault => (&DICTIONARY_DEFAULT_DESCRIPTIONS, &DICTIONARY_DEFAULT_READER),
            Self::CollectionAccess => (&COLLECTION_ACCESS_DESCRIPTIONS, &COLLECTION_ACCESS_READER),
            Self::NativeOperands => (&NATIVE_OPERANDS_DESCRIPTIONS, &NATIVE_OPERANDS_READER),
            Self::SelectedEffects => (&SELECTED_EFFECTS_DESCRIPTIONS, &SELECTED_EFFECTS_READER),
            Self::SequenceReads => (&SEQUENCE_READS_DESCRIPTIONS, &SEQUENCE_READS_READER),
            Self::SourceBoundaries => (&SOURCE_BOUNDARIES_DESCRIPTIONS, &SOURCE_BOUNDARIES_READER),
            Self::StaticMethods => (&STATIC_METHODS_DESCRIPTIONS, &STATIC_METHODS_READER),
            Self::OperandReads => (&OPERAND_READS_DESCRIPTIONS, &OPERAND_READS_READER),
            Self::SequenceOperations => (&SEQUENCE_OPERATIONS_DESCRIPTIONS, &SEQUENCE_OPERATIONS_READER),
            Self::OperandProjections => (&OPERAND_PROJECTIONS_DESCRIPTIONS, &OPERAND_PROJECTIONS_READER),
            Self::ClosureCaptures => (&CLOSURE_CAPTURES_DESCRIPTIONS, &CLOSURE_CAPTURES_READER),
            Self::ProjectedReads => (&PROJECTED_READS_DESCRIPTIONS, &PROJECTED_READS_READER),
            Self::MethodArguments => (&METHOD_ARGUMENTS_DESCRIPTIONS, &METHOD_ARGUMENTS_READER),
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
    let (version, row) = if let Some(row) = encoded.strip_prefix(METHOD_ARGUMENTS_FRAME_VERSION) {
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

//! Select and authenticate the physical checked nominal-frame version.

use std::sync::LazyLock;

use internal_models_bindings::Description;

use crate::namespace_rows::{NamespaceAtom, decode_prepared_checked_projection, encode_checked_projection};
use crate::plan_wire_rows::PreparedWireReader;

#[path = "namespace_nominal_schema.rs"]
mod schema;
use schema::descriptions;

const GENERATOR_OPERATION_FRAME_VERSION: &[u8] = b"NSNT\x4c";
const DECORATED_ITEM_FRAME_VERSION: &[u8] = b"NSNT\x4d";
const LIST_GENERATOR_FRAME_VERSION: &[u8] = b"NSNT\x4b";
const FROZEN_OBSERVATION_FRAME_VERSION: &[u8] = b"NSNT\x4a";
const STATIC_SNAPSHOT_CONVERSION_FRAME_VERSION: &[u8] = b"NSNT\x49";
const STATIC_MATCH_FRAME_VERSION: &[u8] = b"NSNT\x48";
const ORDINARY_DEFAULT_FRAME_VERSION: &[u8] = b"NSNT\x47";
const CALLABLE_DEFAULT_FRAME_VERSION: &[u8] = b"NSNT\x46";
const TYPED_HASH_ENTRY_FRAME_VERSION: &[u8] = b"NSNT\x45";
const LITERAL_INDEX_PATH_FRAME_VERSION: &[u8] = b"NSNT\x44";
const NATIVE_RECORD_CONSTRUCTOR_FRAME_VERSION: &[u8] = b"NSNT\x43";
const PROJECTED_CURSOR_FRAME_VERSION: &[u8] = b"NSNT\x42";
const PROJECTED_VECTOR_METHOD_FRAME_VERSION: &[u8] = b"NSNT\x41";
const NESTED_ASSIGNMENT_FRAME_VERSION: &[u8] = b"NSNT\x40";
const SEQUENCE_OBSERVATIONS_FRAME_VERSION: &[u8] = b"NSNT\x3f";
const GUARDED_ENTRY_FRAME_VERSION: &[u8] = b"NSNT\x3e";
const INDEXED_MATCH_FRAME_VERSION: &[u8] = b"NSNT\x3d";
const PROJECTED_CAPTURE_FRAME_VERSION: &[u8] = b"NSNT\x3c";
const SCOPED_CALLABLE_ARGUMENT_FRAME_VERSION: &[u8] = b"NSNT\x3b";
const ELEMENT_COMPARISON_FRAME_VERSION: &[u8] = b"NSNT\x3a";
const ASSOCIATED_APPLICATION_FRAME_VERSION: &[u8] = b"NSNT\x39";
const FUTURE_SITE_FRAME_VERSION: &[u8] = b"NSNT\x38";
const SELECTED_METHOD_FRAME_VERSION: &[u8] = b"NSNT\x37";
const INDEXED_OPERAND_FRAME_VERSION: &[u8] = b"NSNT\x36";
const INDEXED_MATCH_AND_TUPLE_FRAME_VERSION: &[u8] = b"NSNT\x35";
const CALLABLE_ITEM_FRAME_VERSION: &[u8] = b"NSNT\x34";
const CARRIER_FALLBACK_FRAME_VERSION: &[u8] = b"NSNT\x33";
const STATIC_OBSERVATION_FRAME_VERSION: &[u8] = b"NSNT\x32";
const INDEXED_WRITE_OPERAND_FRAME_VERSION: &[u8] = b"NSNT\x31";
const COLLECTION_OPERAND_FRAME_VERSION: &[u8] = b"NSNT\x30";
const INDEXED_RECEIVER_FRAME_VERSION: &[u8] = b"NSNT\x2f";
const TEXT_CHECKPOINT_FRAME_VERSION: &[u8] = b"NSNT\x2e";
const INDEXED_METHOD_FRAME_VERSION: &[u8] = b"NSNT\x2d";
const CALLABLE_INPUT_FRAME_VERSION: &[u8] = b"NSNT\x2c";
const OWNED_BOUNDARY_FRAME_VERSION: &[u8] = b"NSNT\x2b";

const ROOT: &[u8] = b"nstype\x00";
const STORAGE_FRAME_VERSION: &[u8] = b"NSNT\x04";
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

/// Physical layout of a namespace's typed frame demands, ordered by when each field was admitted.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NominalFrameVersion {
    /// Assembly frame record with canonical member receiver paths and no native demand lists.
    MemberPaths,
    /// Adds storage selectors without independent native call facts.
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
    /// Typed write operands, including literal vectors and projected storage.
    IndexedWriteOperands,
    /// Guarded observations whose helper ABI is fixed by the selected static field and operation.
    StaticObservations,
    /// Owned fallback arguments prepared before checked Option and Result reads.
    CarrierFallbackOperands,
    /// Checked named function items with contextual forwarding inputs.
    CallableItems,
    /// Checked indexed match subjects and structural tuple fields in shared index paths.
    IndexedMatchAndTuple,
    /// Independently materialized indexed operands at native computation boundaries.
    IndexedOperands,
    /// A receiver call carries its exact trait adoption and method binders.
    SelectedMethods,
    /// A native future can name the checked statement that constructs it.
    FutureSites,
    /// A named associated call closes its applied owner and method binders.
    AssociatedApplications,
    /// A comparison can close a plain indexed element as well as an indexed field.
    ElementComparisons,
    /// A callable input retains its checked regions and projected pointer storage.
    ScopedCallableArguments,
    /// A checked capture can lend a projected field or an explicit referent.
    ProjectedCaptures,
    /// An indexed match keeps the scrutinee's place and checked copy authority.
    IndexedMatches,
    /// A keyed static dictionary lookup retains the exact guard helper and input.
    GuardedEntries,
    /// Vector membership retains a projected receiver and frozen length retains a constant's checked carrier.
    SequenceObservations,
    /// An assignment or selected method retains its exact indexed path and receiver mode.
    NestedAssignments,
    /// Vector methods retain the full checked indexed receiver and its materialization.
    ProjectedVectorMethods,
    /// A cursor retains the checked projected storage it prepares before polling each item.
    ProjectedCursors,
    /// A native operand row distinguishes a Rust record construction from a Rust function call.
    NativeRecordConstructors,
    /// A written literal index can select a positional field after a checked indexed path.
    LiteralIndexPaths,
    /// Ordered hash entries can require operand preparation without any collection spread.
    TypedHashEntries,
    /// Immutable callable suppliers and omission sites.
    CallableDefaults,
    /// Ordinary named calls retain their selected declaration-owned default slots.
    OrdinaryDefaults,
    /// Retains guarded match results and writable indexed hashed receiver paths.
    StaticMatches,
    /// Retains static snapshot operations and the selected string conversion input.
    StaticSnapshotsAndConversions,
    /// Retains the baked source of a set spread and the indexed projection of a display operand.
    FrozenObservations,
    /// Retains the checked list iterator's receiver and transfer permission.
    ListGeneratorCalls,
    /// Retains generator construction, adapter, and consumer inputs before executable demand.
    GeneratorOperations,
    /// Checked named callable reads distinguish the decorated binding from its original value.
    DecoratedItems,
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

    /// Whether an indexed assignment can carry its typed value and key.
    pub fn has_indexed_write_operands(self) -> bool {
        self >= Self::IndexedWriteOperands
    }

    /// Whether a checked static read can identify its guarded comparison.
    pub fn has_static_observations(self) -> bool {
        self >= Self::StaticObservations
    }

    /// Whether guarded match observations can name their ordered result bindings.
    pub fn has_static_matches(self) -> bool {
        self >= Self::StaticMatches
    }

    /// Whether whole vectors and module-owned decorated bindings can retain their snapshot reads.
    pub fn has_static_snapshots(self) -> bool {
        self >= Self::StaticSnapshotsAndConversions
    }

    /// Whether checked demands can carry baked spreads and indexed formatting paths.
    pub fn has_frozen_observations(self) -> bool {
        self >= Self::FrozenObservations
    }

    /// Whether a list generator can declare its selected loan or transfer.
    pub fn has_list_generator_calls(self) -> bool {
        self >= Self::ListGeneratorCalls
    }

    /// Whether generator operations can carry their checked operands and lexical identity.
    pub fn has_generator_operations(self) -> bool {
        self >= Self::GeneratorOperations
    }

    /// Whether a checked named item records the original callable role.
    pub fn has_decorated_items(self) -> bool {
        self >= Self::DecoratedItems
    }

    /// Whether a standard string conversion call can retain its checked receiver type.
    pub fn has_string_conversion_inputs(self) -> bool {
        self >= Self::StaticSnapshotsAndConversions
    }

    /// Whether a sequence read can retain an index into a slice materialized by that read.
    pub fn has_sliced_index_reads(self) -> bool {
        self >= Self::StaticSnapshotsAndConversions
    }

    /// Whether a checked indexed hashed method can retain an exclusive receiver path.
    pub fn has_writable_indexed_hashed_receivers(self) -> bool {
        self >= Self::StaticMatches
    }

    /// Whether a checked carrier read can declare its fallback operand preparation.
    pub fn has_carrier_fallback_operands(self) -> bool {
        self >= Self::CarrierFallbackOperands
    }

    /// Whether a checked frame can name contextual adapters for named function values.
    pub fn has_callable_items(self) -> bool {
        self >= Self::CallableItems
    }

    /// Whether a checked frame can retain a match read with a borrowed list path.
    pub fn has_match_indexes(self) -> bool {
        self >= Self::IndexedMatchAndTuple
    }

    /// Whether an indexed read or explicit Clone can retain a checked tuple field ordinal.
    pub fn has_tuple_index_paths(self) -> bool {
        self >= Self::IndexedMatchAndTuple
    }

    /// Whether a checked frame can retain an independent indexed native operand.
    pub fn has_indexed_value_operands(self) -> bool {
        self >= Self::IndexedOperands
    }

    /// Whether an ordinary instance method retains its trait adoption alongside its method binders.
    pub fn has_selected_methods(self) -> bool {
        self >= Self::SelectedMethods
    }

    /// Whether a checked call carries the lexical address of its native future constructor.
    pub fn has_future_sites(self) -> bool {
        self >= Self::FutureSites
    }

    /// Whether a named associated call can specify its applied owner and method arguments.
    pub fn has_associated_applications(self) -> bool {
        self >= Self::AssociatedApplications
    }

    /// Whether indexed comparisons can retain a direct collection element.
    pub fn has_element_comparisons(self) -> bool {
        self >= Self::ElementComparisons
    }

    /// Whether call argument rows retain lexical regions and canonical fields.
    pub fn has_scoped_callable_arguments(self) -> bool {
        self >= Self::ScopedCallableArguments
    }

    /// Whether typed capture sources retain a projected place.
    pub fn has_projected_captures(self) -> bool {
        self >= Self::ProjectedCaptures
    }

    /// Whether collection demand rows can name an indexed match.
    pub fn has_indexed_matches(self) -> bool {
        self >= Self::IndexedMatches
    }

    /// Whether a checked static read can identify an owned dictionary entry.
    pub fn has_guarded_entries(self) -> bool {
        self >= Self::GuardedEntries
    }

    /// Whether collection observations can select projected membership and frozen constant lengths.
    pub fn has_sequence_observations(self) -> bool {
        self >= Self::SequenceObservations
    }

    /// Whether a checked write or method receiver can retain its indexed path.
    pub fn has_nested_assignments(self) -> bool {
        self >= Self::NestedAssignments
    }

    /// Whether a checked cursor keeps an indexed or sliced source path.
    pub fn has_projected_cursors(self) -> bool {
        self >= Self::ProjectedCursors
    }

    /// Whether a checked operand row identifies the Rust record's constructor field contract.
    pub fn has_native_record_constructors(self) -> bool {
        self >= Self::NativeRecordConstructors
    }

    /// Whether a checked operand path records the value of a literal index.
    pub fn has_literal_index_paths(self) -> bool {
        self >= Self::LiteralIndexPaths
    }

    /// Whether the frame carries selected callable suppliers and the parameter omission tape.
    pub fn has_callable_defaults(self) -> bool {
        self >= Self::CallableDefaults
    }

    /// Whether the existing omission field grants default computation selections for named calls.
    pub fn has_ordinary_defaults(self) -> bool {
        self >= Self::OrdinaryDefaults
    }

    /// Whether a row retains generated stored reconstruction and hashed walk demands.
    pub fn has_stored_operations(self) -> bool {
        self >= Self::CallableDefaults
    }

    /// Whether a checked read-only hashed collection method retains its indexed receiver.
    pub fn has_indexed_hashed_receivers(self) -> bool {
        self >= Self::CallableDefaults
    }

    /// Whether a checked length call retains the index of its nested list.
    pub fn has_indexed_list_lengths(self) -> bool {
        self >= Self::CallableDefaults
    }

    /// Whether a checked typed hash literal can hold only written keys and values.
    pub fn has_typed_hash_entries(self) -> bool {
        self >= Self::TypedHashEntries
    }

    /// Whether a checked vector method can retain a receiver with a full indexed path.
    pub fn has_projected_vector_methods(self) -> bool {
        self >= Self::ProjectedVectorMethods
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
            Self::MemberPaths => prepared_schema!(MemberPaths, "assembly namespace nominal frames"),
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
            Self::CallableDefaults => {
                prepared_schema!(CallableDefaults, "namespace nominal frames with callable defaults")
            }
            Self::OrdinaryDefaults => {
                prepared_schema!(OrdinaryDefaults, "namespace nominal frames with ordinary default slots")
            }
            Self::StaticMatches => {
                prepared_schema!(StaticMatches, "namespace nominal frames with guarded static matches")
            }
            Self::StaticSnapshotsAndConversions => {
                prepared_schema!(
                    StaticSnapshotsAndConversions,
                    "namespace nominal frames with static snapshots and string conversions"
                )
            }
            Self::FrozenObservations => {
                prepared_schema!(FrozenObservations, "namespace nominal frames with frozen observations")
            }
            Self::ListGeneratorCalls => {
                prepared_schema!(ListGeneratorCalls, "namespace nominal frames with list generator calls")
            }
            Self::GeneratorOperations => {
                prepared_schema!(
                    GeneratorOperations,
                    "namespace nominal frames with generator operations"
                )
            }
            Self::DecoratedItems => {
                prepared_schema!(DecoratedItems, "namespace nominal frames with original decorator items")
            }
            Self::TypedHashEntries => {
                prepared_schema!(TypedHashEntries, "namespace nominal frames with typed hash entries")
            }
            Self::LiteralIndexPaths => prepared_schema!(
                LiteralIndexPaths,
                "namespace nominal frames with checked literal indexes"
            ),
            Self::NativeRecordConstructors => prepared_schema!(
                NativeRecordConstructors,
                "namespace nominal frames with checked native record constructors"
            ),
            Self::ProjectedCursors => prepared_schema!(
                ProjectedCursors,
                "namespace nominal frames with projected collection cursors"
            ),
            Self::ProjectedVectorMethods => prepared_schema!(
                ProjectedVectorMethods,
                "namespace nominal frames with projected vector methods"
            ),
            Self::NestedAssignments => prepared_schema!(
                NestedAssignments,
                "namespace nominal frames with nested indexed assignments"
            ),
            Self::SequenceObservations => prepared_schema!(
                SequenceObservations,
                "namespace nominal frames with sequence observations"
            ),
            Self::GuardedEntries => {
                prepared_schema!(GuardedEntries, "namespace nominal frames with keyed static entries")
            }
            Self::IndexedMatches => prepared_schema!(IndexedMatches, "namespace nominal frames with indexed matches"),
            Self::ProjectedCaptures => prepared_schema!(
                ProjectedCaptures,
                "namespace nominal frames with checked capture projections"
            ),
            Self::ScopedCallableArguments => prepared_schema!(
                ScopedCallableArguments,
                "namespace nominal frames with checked callable argument paths"
            ),
            Self::ElementComparisons => prepared_schema!(
                ElementComparisons,
                "namespace nominal frames with checked element comparisons"
            ),
            Self::AssociatedApplications => prepared_schema!(
                AssociatedApplications,
                "namespace nominal frames with checked associated applications"
            ),
            Self::FutureSites => prepared_schema!(FutureSites, "namespace nominal frames with checked future sites"),
            Self::SelectedMethods => prepared_schema!(
                SelectedMethods,
                "namespace nominal frames with checked method selections"
            ),
            Self::IndexedOperands => prepared_schema!(
                IndexedOperands,
                "namespace nominal frames with checked indexed value operands"
            ),
            Self::IndexedMatchAndTuple => prepared_schema!(
                IndexedMatchAndTuple,
                "namespace nominal frames with indexed matches and tuple fields"
            ),
            Self::CallableItems => {
                prepared_schema!(CallableItems, "namespace nominal frames with checked callable items")
            }
            Self::CarrierFallbackOperands => prepared_schema!(
                CarrierFallbackOperands,
                "namespace nominal frames with checked carrier fallback operands"
            ),
            Self::StaticObservations => {
                prepared_schema!(
                    StaticObservations,
                    "namespace nominal frames with checked static observations"
                )
            }
            Self::IndexedWriteOperands => {
                prepared_schema!(
                    IndexedWriteOperands,
                    "namespace nominal frames with checked indexed writes"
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

    /// Select the persisted discriminator. The assembly's member row is plain Crumb.
    fn prefix(self) -> &'static [u8] {
        match self {
            Self::MemberPaths => &[],
            Self::Storage => STORAGE_FRAME_VERSION,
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
            Self::IndexedWriteOperands => INDEXED_WRITE_OPERAND_FRAME_VERSION,
            Self::StaticObservations => STATIC_OBSERVATION_FRAME_VERSION,
            Self::CarrierFallbackOperands => CARRIER_FALLBACK_FRAME_VERSION,
            Self::CallableItems => CALLABLE_ITEM_FRAME_VERSION,
            Self::IndexedMatchAndTuple => INDEXED_MATCH_AND_TUPLE_FRAME_VERSION,
            Self::IndexedOperands => INDEXED_OPERAND_FRAME_VERSION,
            Self::SelectedMethods => SELECTED_METHOD_FRAME_VERSION,
            Self::FutureSites => FUTURE_SITE_FRAME_VERSION,
            Self::AssociatedApplications => ASSOCIATED_APPLICATION_FRAME_VERSION,
            Self::ElementComparisons => ELEMENT_COMPARISON_FRAME_VERSION,
            Self::ScopedCallableArguments => SCOPED_CALLABLE_ARGUMENT_FRAME_VERSION,
            Self::ProjectedCaptures => PROJECTED_CAPTURE_FRAME_VERSION,
            Self::IndexedMatches => INDEXED_MATCH_FRAME_VERSION,
            Self::GuardedEntries => GUARDED_ENTRY_FRAME_VERSION,
            Self::SequenceObservations => SEQUENCE_OBSERVATIONS_FRAME_VERSION,
            Self::NestedAssignments => NESTED_ASSIGNMENT_FRAME_VERSION,
            Self::ProjectedVectorMethods => PROJECTED_VECTOR_METHOD_FRAME_VERSION,
            Self::ProjectedCursors => PROJECTED_CURSOR_FRAME_VERSION,
            Self::NativeRecordConstructors => NATIVE_RECORD_CONSTRUCTOR_FRAME_VERSION,
            Self::LiteralIndexPaths => LITERAL_INDEX_PATH_FRAME_VERSION,
            Self::TypedHashEntries => TYPED_HASH_ENTRY_FRAME_VERSION,
            Self::CallableDefaults => CALLABLE_DEFAULT_FRAME_VERSION,
            Self::OrdinaryDefaults => ORDINARY_DEFAULT_FRAME_VERSION,
            Self::StaticMatches => STATIC_MATCH_FRAME_VERSION,
            Self::StaticSnapshotsAndConversions => STATIC_SNAPSHOT_CONVERSION_FRAME_VERSION,
            Self::FrozenObservations => FROZEN_OBSERVATION_FRAME_VERSION,
            Self::ListGeneratorCalls => LIST_GENERATOR_FRAME_VERSION,
            Self::GeneratorOperations => GENERATOR_OPERATION_FRAME_VERSION,
            Self::DecoratedItems => DECORATED_ITEM_FRAME_VERSION,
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
    let (version, row) = if let Some(row) = encoded.strip_prefix(DECORATED_ITEM_FRAME_VERSION) {
        (NominalFrameVersion::DecoratedItems, row)
    } else if let Some(row) = encoded.strip_prefix(GENERATOR_OPERATION_FRAME_VERSION) {
        (NominalFrameVersion::GeneratorOperations, row)
    } else if let Some(row) = encoded.strip_prefix(LIST_GENERATOR_FRAME_VERSION) {
        (NominalFrameVersion::ListGeneratorCalls, row)
    } else if let Some(row) = encoded.strip_prefix(FROZEN_OBSERVATION_FRAME_VERSION) {
        (NominalFrameVersion::FrozenObservations, row)
    } else if let Some(row) = encoded.strip_prefix(STATIC_SNAPSHOT_CONVERSION_FRAME_VERSION) {
        (NominalFrameVersion::StaticSnapshotsAndConversions, row)
    } else if let Some(row) = encoded.strip_prefix(STATIC_MATCH_FRAME_VERSION) {
        (NominalFrameVersion::StaticMatches, row)
    } else if let Some(row) = encoded.strip_prefix(ORDINARY_DEFAULT_FRAME_VERSION) {
        (NominalFrameVersion::OrdinaryDefaults, row)
    } else if let Some(row) = encoded.strip_prefix(CALLABLE_DEFAULT_FRAME_VERSION) {
        (NominalFrameVersion::CallableDefaults, row)
    } else if let Some(row) = encoded.strip_prefix(TYPED_HASH_ENTRY_FRAME_VERSION) {
        (NominalFrameVersion::TypedHashEntries, row)
    } else if let Some(row) = encoded.strip_prefix(LITERAL_INDEX_PATH_FRAME_VERSION) {
        (NominalFrameVersion::LiteralIndexPaths, row)
    } else if let Some(row) = encoded.strip_prefix(NATIVE_RECORD_CONSTRUCTOR_FRAME_VERSION) {
        (NominalFrameVersion::NativeRecordConstructors, row)
    } else if let Some(row) = encoded.strip_prefix(PROJECTED_CURSOR_FRAME_VERSION) {
        (NominalFrameVersion::ProjectedCursors, row)
    } else if let Some(row) = encoded.strip_prefix(PROJECTED_VECTOR_METHOD_FRAME_VERSION) {
        (NominalFrameVersion::ProjectedVectorMethods, row)
    } else if let Some(row) = encoded.strip_prefix(NESTED_ASSIGNMENT_FRAME_VERSION) {
        (NominalFrameVersion::NestedAssignments, row)
    } else if let Some(row) = encoded.strip_prefix(SEQUENCE_OBSERVATIONS_FRAME_VERSION) {
        (NominalFrameVersion::SequenceObservations, row)
    } else if let Some(row) = encoded.strip_prefix(GUARDED_ENTRY_FRAME_VERSION) {
        (NominalFrameVersion::GuardedEntries, row)
    } else if let Some(row) = encoded.strip_prefix(INDEXED_MATCH_FRAME_VERSION) {
        (NominalFrameVersion::IndexedMatches, row)
    } else if let Some(row) = encoded.strip_prefix(PROJECTED_CAPTURE_FRAME_VERSION) {
        (NominalFrameVersion::ProjectedCaptures, row)
    } else if let Some(row) = encoded.strip_prefix(SCOPED_CALLABLE_ARGUMENT_FRAME_VERSION) {
        (NominalFrameVersion::ScopedCallableArguments, row)
    } else if let Some(row) = encoded.strip_prefix(ELEMENT_COMPARISON_FRAME_VERSION) {
        (NominalFrameVersion::ElementComparisons, row)
    } else if let Some(row) = encoded.strip_prefix(ASSOCIATED_APPLICATION_FRAME_VERSION) {
        (NominalFrameVersion::AssociatedApplications, row)
    } else if let Some(row) = encoded.strip_prefix(FUTURE_SITE_FRAME_VERSION) {
        (NominalFrameVersion::FutureSites, row)
    } else if let Some(row) = encoded.strip_prefix(SELECTED_METHOD_FRAME_VERSION) {
        (NominalFrameVersion::SelectedMethods, row)
    } else if let Some(row) = encoded.strip_prefix(INDEXED_OPERAND_FRAME_VERSION) {
        (NominalFrameVersion::IndexedOperands, row)
    } else if let Some(row) = encoded.strip_prefix(INDEXED_MATCH_AND_TUPLE_FRAME_VERSION) {
        (NominalFrameVersion::IndexedMatchAndTuple, row)
    } else if let Some(row) = encoded.strip_prefix(CALLABLE_ITEM_FRAME_VERSION) {
        (NominalFrameVersion::CallableItems, row)
    } else if let Some(row) = encoded.strip_prefix(CARRIER_FALLBACK_FRAME_VERSION) {
        (NominalFrameVersion::CarrierFallbackOperands, row)
    } else if let Some(row) = encoded.strip_prefix(STATIC_OBSERVATION_FRAME_VERSION) {
        (NominalFrameVersion::StaticObservations, row)
    } else if let Some(row) = encoded.strip_prefix(INDEXED_WRITE_OPERAND_FRAME_VERSION) {
        (NominalFrameVersion::IndexedWriteOperands, row)
    } else if let Some(row) = encoded.strip_prefix(COLLECTION_OPERAND_FRAME_VERSION) {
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
    } else if let Some(row) = encoded.strip_prefix(STORAGE_FRAME_VERSION) {
        (NominalFrameVersion::Storage, row)
    } else if encoded.starts_with(LEGACY_FRAME_MAGIC) {
        (NominalFrameVersion::MemberPaths, encoded)
    } else {
        return Err("unsupported namespace nominal frame version".into());
    };
    let (_, reader) = version.schema();
    Ok((
        decode_prepared_checked_projection(reader.as_ref().map_err(Clone::clone)?, row)?,
        version,
    ))
}

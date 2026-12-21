//! Select and authenticate the physical checked nominal-frame version.

use std::borrow::Cow;
use std::sync::LazyLock;

use crate::namespace_rows::{NamespaceAtom, decode_prepared_checked_projection, encode_prepared_checked_projection};
use crate::plan_wire_rows::PreparedWireReader;

#[path = "namespace_nominal_schema.rs"]
mod schema;
use schema::descriptions;

const ROOT: &[u8] = b"nstype\x00";
const TAGGED_FRAME_MAGIC: &[u8; 4] = b"NSNT";
const LEGACY_FRAME_MAGIC: &[u8] = b"CRMB";
const POSITIONED_TAG: u8 = 86;

/// One nominal demand projection and the physical placement of its checked operation directory.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NominalFrameProfile {
    /// An existing unprefixed or version-tagged nominal frame format.
    Historical(NominalFrameVersion),
    /// Use the smallest demand profile independently of the position directory.
    Positioned {
        /// Demand fields encoded in the same authenticated Crumb root.
        demands: NominalFrameVersion,
        /// Physical representation of the checked directory.
        directory: PositionedOperationDirectory,
    },
}

/// Physical directory formats layered on the smallest sufficient ordinary demand fields.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PositionedOperationDirectory {
    /// Every frame issued an empty directory, so no directory field is stored.
    Empty = 0,
    /// A separately described directory with compact positions and fact references.
    Compact = 1,
    /// The same compact fields nested in the enclosing frame demand row.
    Inline = 2,
}

/// How the nominal frame proves whether its checked operation directory was issued.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NominalOperationDirectory {
    /// The frame profile predates checked operation admission.
    Absent,
    /// Every frame issued an empty directory without a separate stored field.
    Empty,
    /// The earlier directory uses a typed alternative per selector.
    Expanded,
    /// The directory uses the registered selector identities in its compact fields.
    Compact,
    /// The compact fields are present directly in the frame's demand tuple.
    Inline,
}

impl NominalFrameProfile {
    /// Select the version that controls the nominal demand fields.
    pub fn demands(self) -> NominalFrameVersion {
        match self {
            Self::Historical(version) | Self::Positioned { demands: version, .. } => version,
        }
    }

    /// Identify the operation directory independently of the ordinary demand layout.
    pub fn operation_directory(self) -> NominalOperationDirectory {
        match self {
            Self::Historical(NominalFrameVersion::OperationSites) => NominalOperationDirectory::Expanded,
            Self::Historical(NominalFrameVersion::CompactOperationSites | NominalFrameVersion::StoragePlaces)
            | Self::Positioned {
                directory: PositionedOperationDirectory::Compact,
                ..
            } => NominalOperationDirectory::Compact,
            Self::Historical(NominalFrameVersion::EmptyOperationSites)
            | Self::Positioned {
                directory: PositionedOperationDirectory::Empty,
                ..
            } => NominalOperationDirectory::Empty,
            Self::Positioned {
                directory: PositionedOperationDirectory::Inline,
                ..
            } => NominalOperationDirectory::Inline,
            Self::Historical(_) => NominalOperationDirectory::Absent,
        }
    }

    /// Bind the reader to the unchanged historical name or the new positioned root.
    pub(super) fn model(self) -> Cow<'static, str> {
        match self {
            Self::Historical(version) => Cow::Borrowed(version.model()),
            Self::Positioned { demands, directory } => Cow::Owned(format!(
                "{}/positioned-86/{}",
                demands.model(),
                match directory {
                    PositionedOperationDirectory::Empty => "empty",
                    PositionedOperationDirectory::Compact => "directory",
                    PositionedOperationDirectory::Inline => "inline",
                },
            )),
        }
    }

    /// Reuse one prepared declaration dictionary per physical profile.
    fn schema(self) -> &'static LazyLock<Result<PreparedWireReader, String>> {
        let positioned = match self {
            Self::Historical(_) => None,
            Self::Positioned { directory, .. } => Some(directory),
        };
        self.demands().schema(positioned)
    }
}

/// Write the one tagged namespace frame prefix before the Crumb row.
const fn tagged_prefix(tag: u8) -> [u8; 5] {
    let [a, b, c, d] = *TAGGED_FRAME_MAGIC;
    [a, b, c, d, tag]
}

// A profile declares its discriminator, model number, and error label in one place.
// The unprefixed assembly row retains its separate admission boundary.
macro_rules! nominal_profiles {
    ($(#[$legacy_doc:meta])* $legacy:ident = $legacy_model:literal, $legacy_label:literal;
     $($(#[$doc:meta])* $version:ident = $tag:literal, $label:literal;)*) => {
        /// Physical layout of a namespace's typed frame demands, ordered by when each field was admitted.
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        pub enum NominalFrameVersion {
            $(#[$legacy_doc])*
            $legacy,
            $($(#[$doc])* $version,)*
        }

        impl NominalFrameVersion {
            #[cfg(test)]
            const RETAINED: &[Self] = &[Self::$legacy, $(Self::$version,)*];

            /// Select the physical prefix used by the writer. Assembly rows have no outer discriminator.
            fn prefix(self) -> &'static [u8] {
                match self {
                    Self::$legacy => &[],
                    $(Self::$version => const { &tagged_prefix($tag) },)*
                }
            }

            /// Resolve a tagged profile in constant work without reading its payload.
            fn from_tag(tag: u8) -> Option<Self> {
                match tag {
                    $($tag => Some(Self::$version),)*
                    _ => None,
                }
            }

            /// Return the record model associated with the selected physical profile.
            fn model(self) -> &'static str {
                match self {
                    Self::$legacy => concat!("incan.compiler.namespace-nominal-frames/", stringify!($legacy_model)),
                    $(Self::$version => concat!("incan.compiler.namespace-nominal-frames/", stringify!($tag)),)*
                }
            }

            /// Reuse the selected profile's prepared dictionary for the lifetime of the process.
            fn schema(self, positioned: Option<PositionedOperationDirectory>) -> &'static LazyLock<Result<PreparedWireReader, String>> {
                macro_rules! prepared_schema {
                    ($profile:expr, $description:expr) => {{
                        static READER: LazyLock<Result<PreparedWireReader, String>> =
                            LazyLock::new(|| PreparedWireReader::create(ROOT, &descriptions($profile), $description));
                        &READER
                    }};
                }
                macro_rules! schema_modes {
                    ($item:ident, $description:literal) => {{
                        match positioned {
                            None => prepared_schema!(NominalFrameProfile::Historical(NominalFrameVersion::$item), $description),
                            Some(PositionedOperationDirectory::Compact) => prepared_schema!(
                                NominalFrameProfile::Positioned { demands: NominalFrameVersion::$item, directory: PositionedOperationDirectory::Compact },
                                "namespace nominal frames with positioned operations"
                            ),
                            Some(PositionedOperationDirectory::Empty) => prepared_schema!(
                                NominalFrameProfile::Positioned { demands: NominalFrameVersion::$item, directory: PositionedOperationDirectory::Empty },
                                "namespace nominal frames with positioned empty directories"
                            ),
                            Some(PositionedOperationDirectory::Inline) => prepared_schema!(
                                NominalFrameProfile::Positioned { demands: NominalFrameVersion::$item, directory: PositionedOperationDirectory::Inline },
                                "namespace nominal frames with enclosing position rows"
                            ),
                        }
                    }};
                }
                match self {
                    Self::$legacy => schema_modes!($legacy, $legacy_label),
                    $(Self::$version => schema_modes!($version, $label),)*
                }
            }
        }
    };
}

nominal_profiles! {
    /// Assembly frame record with canonical member receiver paths and no native demand lists.
    MemberPaths = 3, "assembly namespace nominal frames";
    /// Adds storage selectors without independent native call facts.
    Storage = 4, "namespace nominal frames";
    /// Retained exact foreign ABI facts.
    Foreign = 5, "namespace nominal frames with foreign uses";
    /// Additionally retains checked field-table operation targets.
    Metadata = 6, "namespace nominal frames with field tables";
    /// Additionally retains the callable sites whose storage ABI is proved by checked locals.
    Closure = 7, "namespace nominal frames with closure sites";
    /// Additionally retains exact selectors for metadata-checked native calls.
    NativeCall = 8, "namespace nominal frames with native calls";
    /// Additionally admits canonical compiled Loaf calls.
    CompiledCall = 9, "namespace nominal frames with compiled calls";
    /// Additionally retains the checked receiver of a direct compiled method.
    CompiledMethod = 10, "namespace nominal frames with compiled methods";
    /// Additionally retains exact selectors for plain checked list operations.
    List = 11, "namespace nominal frames with list uses";
    /// Additionally retains exact clone receiver selections.
    Clone = 12, "namespace nominal frames with clone uses";
    /// Additionally admits exact operations on consuming list cursor locals.
    ListIterator = 13, "namespace nominal frames with consuming list iterators";
    /// Additionally admits collection operations through canonically selected nominal fields.
    ListField = 14, "namespace nominal frames with checked list fields";
    /// Additionally admits shared owned-string captures for local callbacks.
    SharedClosure = 15, "namespace nominal frames with shared closure captures";
    /// Additionally admits literal closures at checked conditional statement paths.
    ConditionalClosure = 16, "namespace nominal frames with conditional closure paths";
    /// Additionally admits dictionary lookup with a checked explicit default.
    DictionaryDefault = 17, "namespace nominal frames with dictionary defaults";
    /// Additionally admits direct collection lengths and indexed collection writes.
    CollectionAccess = 18, "namespace nominal frames with checked collection access";
    /// Additionally admits native operands and borrowed collection cursors.
    NativeOperands = 19, "namespace nominal frames with checked native operands";
    /// Additionally admits collection methods and native formatting for each declaring role.
    SelectedEffects = 20, "namespace nominal frames with checked native effects";
    /// Additionally admits index and slice reads and selected owned copies.
    SequenceReads = 21, "namespace nominal frames with checked sequence reads";
    /// Additionally admits operand selectors for source calls and checked constructor fields.
    SourceBoundaries = 22, "namespace nominal frames with checked source boundaries";
    /// Additionally admits exact checked static method guards.
    StaticMethods = 23, "namespace nominal frames with checked static method guards";
    /// Additionally admits exact intrinsic carrier reads and checked Rust constant operands.
    OperandReads = 24, "namespace nominal frames with checked operand reads";
    /// Additionally admits native sequence builtins, frozen iteration and comparisons.
    SequenceOperations = 25, "namespace nominal frames with checked sequence operations";
    /// Additionally admits typed generic source and projected argument effects.
    OperandProjections = 26, "namespace nominal frames with checked operand projections";
    /// Additionally admits wider closure captures in their checked nested regions.
    ClosureCaptures = 27, "namespace nominal frames with checked closure captures";
    /// Additionally admits indexed aliases that retain the selected element reference.
    ProjectedReads = 28, "namespace nominal frames with checked indexed aliases";
    /// Additionally admits ordinary operands of a source instance method.
    MethodArguments = 29, "namespace nominal frames with checked method operands";
    /// Additionally admits runtime calls that read a checked local carrier.
    TypedRuntime = 30, "namespace nominal frames with checked runtime carriers";
    /// Additionally admits exact checked Option and Result payload construction.
    CarrierWrite = 31, "namespace nominal frames with checked carrier payload construction";
    /// Additionally admits checked Clone methods on canonical field projections.
    ProjectedClone = 32, "namespace nominal frames with checked projected Clone calls";
    /// Additionally admits native forwarders for checked static field methods.
    StaticProjection = 33, "namespace nominal frames with checked static field methods";
    /// Additionally admits ordered aggregate spreads and independent copies into whole collection slots.
    AggregateSpread = 34, "namespace nominal frames with checked aggregate spreads";
    /// Additionally admits typed enumeration inputs and checked static snapshot reads.
    EnumerationAndSnapshot = 35, "namespace nominal frames with enumeration and static snapshot facts";
    /// Additionally admits shared indexed paths ending at stored fields.
    IndexedFields = 36, "namespace nominal frames with indexed fields";
    /// Additionally admits exclusive replacements of checked static fields.
    StaticFieldWrites = 37, "namespace nominal frames with static field writers";
    /// Typed comparison operands reached through checked nominal fields.
    ProjectedComparisons = 38, "namespace nominal frames with projected comparisons";
    /// Registry-selected scalar helper calls and sequence extrema.
    ScalarSelections = 39, "namespace nominal frames with scalar selections";
    /// Read-only operations that forward through a guarded static collection.
    StaticCollectionReads = 40, "namespace nominal frames with guarded collection reads";
    /// A constructor retains the slots selecting declaration-owned defaults.
    ConstructorDefaults = 41, "namespace nominal frames with constructor defaults";
    /// A native operand retains its checked union and Option narrowing.
    CheckedPayloads = 42, "namespace nominal frames with checked payload operands";
    /// Typed constructed fields and byte slice loans.
    OwnedBoundaries = 43, "namespace nominal frames with typed aggregate and slice boundaries";
    /// Typed locals selected as stateless callable inputs.
    CallableInputs = 44, "namespace nominal frames with checked callable inputs";
    /// Typed exclusive collection receivers selected by a checked index.
    IndexedMethods = 45, "namespace nominal frames with checked indexed collection receivers";
    /// Source-selected invariant text checkpoint storage in reached loops.
    TextCheckpoints = 46, "namespace nominal frames with checked text checkpoints";
    /// Exact selected element of an indexed nominal receiver.
    IndexedReceivers = 47, "namespace nominal frames with indexed method receivers";
    /// Checked operand paths for collection methods and structural tuple copies.
    CollectionOperands = 48, "namespace nominal frames with checked collection operands";
    /// Typed write operands, including literal vectors and projected storage.
    IndexedWriteOperands = 49, "namespace nominal frames with checked indexed writes";
    /// Guarded observations whose helper ABI is fixed by the selected static field and operation.
    StaticObservations = 50, "namespace nominal frames with checked static observations";
    /// Owned fallback arguments prepared before checked Option and Result reads.
    CarrierFallbackOperands = 51, "namespace nominal frames with checked carrier fallback operands";
    /// Checked named function items with contextual forwarding inputs.
    CallableItems = 52, "namespace nominal frames with checked callable items";
    /// Checked indexed match subjects and structural tuple fields in shared index paths.
    IndexedMatchAndTuple = 53, "namespace nominal frames with indexed matches and tuple fields";
    /// Independently materialized indexed operands at native computation boundaries.
    IndexedOperands = 54, "namespace nominal frames with checked indexed value operands";
    /// A receiver call carries its exact trait adoption and method binders.
    SelectedMethods = 55, "namespace nominal frames with checked method selections";
    /// A native future can name the checked statement that constructs it.
    FutureSites = 56, "namespace nominal frames with checked future sites";
    /// A named associated call closes its applied owner and method binders.
    AssociatedApplications = 57, "namespace nominal frames with checked associated applications";
    /// A comparison can close a plain indexed element as well as an indexed field.
    ElementComparisons = 58, "namespace nominal frames with checked element comparisons";
    /// A callable input retains its checked regions and projected pointer storage.
    ScopedCallableArguments = 59, "namespace nominal frames with checked callable argument paths";
    /// A checked capture can lend a projected field or an explicit referent.
    ProjectedCaptures = 60, "namespace nominal frames with checked capture projections";
    /// An indexed match keeps the scrutinee's place and checked copy authority.
    IndexedMatches = 61, "namespace nominal frames with indexed matches";
    /// A keyed static dictionary lookup retains the exact guard helper and input.
    GuardedEntries = 62, "namespace nominal frames with keyed static entries";
    /// Vector membership retains a projected receiver and frozen length retains a constant's checked carrier.
    SequenceObservations = 63, "namespace nominal frames with sequence observations";
    /// An assignment or selected method retains its exact indexed path and receiver mode.
    NestedAssignments = 64, "namespace nominal frames with nested indexed assignments";
    /// Vector methods retain the full checked indexed receiver and its materialization.
    ProjectedVectorMethods = 65, "namespace nominal frames with projected vector methods";
    /// A cursor retains the checked projected storage it prepares before polling each item.
    ProjectedCursors = 66, "namespace nominal frames with projected collection cursors";
    /// A native operand row distinguishes a Rust record construction from a Rust function call.
    NativeRecordConstructors = 67, "namespace nominal frames with checked native record constructors";
    /// A written literal index can select a positional field after a checked indexed path.
    LiteralIndexPaths = 68, "namespace nominal frames with checked literal indexes";
    /// Ordered hash entries can require operand preparation without any collection spread.
    TypedHashEntries = 69, "namespace nominal frames with typed hash entries";
    /// Immutable callable suppliers and omission sites.
    CallableDefaults = 70, "namespace nominal frames with callable defaults";
    /// Ordinary named calls retain their selected declaration-owned default slots.
    OrdinaryDefaults = 71, "namespace nominal frames with ordinary default slots";
    /// Retains guarded match results and writable indexed hashed receiver paths.
    StaticMatches = 72, "namespace nominal frames with guarded static matches";
    /// Retains static snapshot operations and the selected string conversion input.
    StaticSnapshotsAndConversions = 73, "namespace nominal frames with static snapshots and string conversions";
    /// Retains the baked source of a set spread and the indexed projection of a display operand.
    FrozenObservations = 74, "namespace nominal frames with frozen observations";
    /// Retains the checked list iterator's receiver and transfer permission.
    ListGeneratorCalls = 75, "namespace nominal frames with list generator calls";
    /// Retains generator construction, adapter, and consumer inputs before executable demand.
    GeneratorOperations = 76, "namespace nominal frames with generator operations";
    /// Checked named callable reads distinguish the decorated binding from its original value.
    DecoratedItems = 77, "namespace nominal frames with original decorator items";
    /// Retains registry-selected mutations of guarded sets.
    GuardedSetWrites = 78, "namespace nominal frames with guarded set writes";
    /// Retains sort, reduction and extrema on indexed sequence inputs.
    IndexedSequenceOperations = 79, "namespace nominal frames with indexed sequence operations";
    /// Retains guarded comparison operands for concrete structural carriers.
    GuardedStructuralComparisons = 80, "namespace nominal frames with guarded structural comparisons";
    /// Retains the exact native storage and ordered callback address of races.
    RaceCallbacks = 81, "namespace nominal frames with checked race callbacks";
    /// Callable default facts have field-addressed parameter uses and supplier alternatives.
    TypedCallableDefaults = 82, "namespace nominal frames with typed callable defaults";
    /// Checked native operation addresses and references to existing positioned input facts.
    OperationSites = 83, "namespace nominal frames with checked operation sites";
    /// Every checked frame in the shard already issued its empty operation directory.
    EmptyOperationSites = 84, "namespace nominal frames with issued empty operation sites";
    /// Retains positioned operations using registered selectors without repeating variant dictionaries.
    CompactOperationSites = 85, "namespace nominal frames with compact operation sites";
    /// Additionally names the storage earlier rows leave out: a call argument copied out of static storage, and a
    /// writable cursor over a whole collection or its field. Any operation directory is compact.
    StoragePlaces = 87, "namespace nominal frames with complete storage places";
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

    /// Whether callable default evidence uses the typed field dictionary.
    pub fn has_typed_callable_defaults(self) -> bool {
        self >= Self::TypedCallableDefaults
    }

    /// Whether the row carries an explicit directory and the comparison order that refers to it.
    pub fn has_operation_sites(self) -> bool {
        matches!(
            self,
            Self::OperationSites | Self::CompactOperationSites | Self::StoragePlaces
        )
    }

    /// Whether a row may name static storage as an operand and lend a whole collection to a writable cursor.
    pub fn has_storage_places(self) -> bool {
        self >= Self::StoragePlaces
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

/// Write only the typed projection needed by the selected frame demands, preserving earlier row bytes.
pub fn encode_nominal_frame_atoms(value: &NamespaceAtom, profile: NominalFrameProfile) -> Result<Vec<u8>, String> {
    let positioned;
    let prefix = match profile {
        NominalFrameProfile::Historical(version) => version.prefix(),
        NominalFrameProfile::Positioned { demands, directory } => {
            if !(NominalFrameVersion::Storage..=NominalFrameVersion::TypedCallableDefaults).contains(&demands) {
                return Err("unsupported nominal demand version for positioned facts".into());
            }
            let [a, b, c, d, tag] = demands.prefix() else {
                return Err("positioned nominal facts require a tagged demand profile".into());
            };
            positioned = [*a, *b, *c, *d, POSITIONED_TAG, *tag, directory as u8];
            &positioned
        }
    };
    let reader = profile.schema().as_ref().map_err(Clone::clone)?;
    let row = encode_prepared_checked_projection(reader, value)?;
    if prefix.is_empty() {
        return Ok(row);
    }
    let mut encoded = Vec::with_capacity(prefix.len() + row.len());
    encoded.extend_from_slice(prefix);
    encoded.extend(row);
    Ok(encoded)
}

/// Select the exact description before admitting the row, preserving earlier nominal records.
pub fn decode_nominal_frame_atoms(encoded: &[u8]) -> Result<(NamespaceAtom, NominalFrameProfile), String> {
    let (profile, row) = select_nominal_frame(encoded).ok_or("unsupported namespace nominal frame version")?;
    let reader = profile.schema().as_ref().map_err(Clone::clone)?;
    Ok((decode_prepared_checked_projection(reader, row)?, profile))
}

/// Fence the unprefixed assembly row from all tagged profiles before opening any fields.
fn select_nominal_frame(encoded: &[u8]) -> Option<(NominalFrameProfile, &[u8])> {
    if encoded.starts_with(LEGACY_FRAME_MAGIC) {
        return Some((
            NominalFrameProfile::Historical(NominalFrameVersion::MemberPaths),
            encoded,
        ));
    }
    let (&tag, row) = encoded.strip_prefix(TAGGED_FRAME_MAGIC)?.split_first()?;
    if tag != POSITIONED_TAG {
        return Some((
            NominalFrameProfile::Historical(NominalFrameVersion::from_tag(tag)?),
            row,
        ));
    }
    let (&base, tail) = row.split_first()?;
    let (&directory, row) = tail.split_first()?;
    let demands = NominalFrameVersion::from_tag(base)?;
    if !(NominalFrameVersion::Storage..=NominalFrameVersion::TypedCallableDefaults).contains(&demands) {
        return None;
    }
    let directory = match directory {
        0 => PositionedOperationDirectory::Empty,
        1 => PositionedOperationDirectory::Compact,
        2 => PositionedOperationDirectory::Inline,
        _ => return None,
    };
    Some((NominalFrameProfile::Positioned { demands, directory }, row))
}

#[cfg(test)]
mod tests {
    use super::{
        NominalFrameProfile, NominalFrameVersion, POSITIONED_TAG, PositionedOperationDirectory, ROOT,
        decode_nominal_frame_atoms, descriptions, encode_nominal_frame_atoms, select_nominal_frame,
    };
    use crate::namespace_rows::{NamespaceAtom, NamespaceField, encode_checked_projection};

    /// A shared dictionary must produce the exact legacy writer's bytes for the same profile.
    fn verify_writer_bytes(value: &NamespaceAtom, bytes: &[u8], profile: NominalFrameProfile) -> Result<(), String> {
        let (_, row) = select_nominal_frame(bytes).ok_or("test profile lost its prefix")?;
        assert_eq!(row, encode_checked_projection(ROOT, &descriptions(profile), value)?);
        Ok(())
    }

    /// Round-trip a checked row through every retained discriminator and reject an unknown one.
    #[test]
    fn retained_nominal_profiles() -> Result<(), String> {
        let empty = NamespaceAtom::Fields(vec![NamespaceField {
            identity: u64::from_be_bytes(*b"\0\0frames"),
            value: NamespaceAtom::Items(Vec::new()),
        }]);
        for &version in NominalFrameVersion::RETAINED {
            let profile = NominalFrameProfile::Historical(version);
            let bytes = encode_nominal_frame_atoms(&empty, profile)?;
            verify_writer_bytes(&empty, &bytes, profile)?;
            let (decoded, found) = decode_nominal_frame_atoms(&bytes)?;
            assert!(found == profile);
            assert_eq!(decoded, empty);
            if (NominalFrameVersion::Storage..=NominalFrameVersion::TypedCallableDefaults).contains(&version) {
                for directory in [
                    PositionedOperationDirectory::Empty,
                    PositionedOperationDirectory::Compact,
                    PositionedOperationDirectory::Inline,
                ] {
                    let profile = NominalFrameProfile::Positioned {
                        demands: version,
                        directory,
                    };
                    let mut bytes = encode_nominal_frame_atoms(&empty, profile)?;
                    verify_writer_bytes(&empty, &bytes, profile)?;
                    let (decoded, found) = decode_nominal_frame_atoms(&bytes)?;
                    assert!(found == profile);
                    assert_eq!(decoded, empty);
                    assert_eq!(bytes[4], POSITIONED_TAG);
                    bytes[6] = (bytes[6] + 1) % 3;
                    assert!(decode_nominal_frame_atoms(&bytes).is_err());
                }
            }
        }
        let profile = NominalFrameProfile::Positioned {
            demands: NominalFrameVersion::NativeCall,
            directory: PositionedOperationDirectory::Empty,
        };
        let mut bytes = encode_nominal_frame_atoms(&empty, profile)?;
        bytes[5] = NominalFrameVersion::CompiledCall.prefix()[4];
        assert!(decode_nominal_frame_atoms(&bytes).is_err());
        assert!(decode_nominal_frame_atoms(b"NSNT\xff").is_err());
        Ok(())
    }
}

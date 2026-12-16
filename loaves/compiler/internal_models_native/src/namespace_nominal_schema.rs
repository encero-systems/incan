//! Describe namespace frame wire schemas independently of the prepared readers.

use internal_models_bindings::Description;

use crate::crumb_rows::{ModelField, model_description};
use crate::namespace_schema::executable_type_descriptions;

use super::{NominalFrameVersion, ROOT};

/// Keep the same checked type dictionary while admitting versioned frame-demand tuples.
pub(super) fn descriptions(selected: NominalFrameVersion) -> Vec<Description> {
    let mut descriptions = executable_type_descriptions(false);
    if selected.has_decorated_items() {
        descriptions.push(model_description(
            b"ncalli\0",
            "incan.compiler.namespace-callable-item-role/1",
            &[ModelField::new(b"origin", "original", "boolean")],
        ));
    }
    let runtime = if selected.has_typed_runtime() {
        "list<tuple<string,u64,option<u64>>>"
    } else {
        "list<tuple<string,u64>>"
    };
    let checkpoints = if selected.has_text_checkpoints() {
        ",option<list<tuple<u64,u64,list<u64>>>>"
    } else {
        ""
    };
    let storage = if selected == NominalFrameVersion::MemberPaths {
        String::new()
    } else {
        format!(",{runtime},tuple<list<i64>,list<i64>,list<i64>{checkpoints}>")
    };
    let common = format!(
        concat!(
            "list<tuple<string,string,u64,",
            "list<tuple<option<string>,option<enum@b0e0f36c4c22>,list<enum@b0e0f36c4c22>,boolean>>,",
            "tuple<boolean,list<tuple<u64,u64>>,",
            "list<tuple<i64,option<string>,list<enum@b0e0f36c4c22>,option<u64>,boolean>>,",
            "list<tuple<string,option<u64>,list<string>,option<enum@b0e0f36c4c22>>>{}",
        ),
        storage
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
    let callback = if selected.has_scoped_callable_arguments() {
        "list<tuple<u64,u64,string,u64,tuple<u64,u64>,list<tuple<u64,u64,option<u64>>>,list<tuple<string,string>>>>"
    } else if selected.has_callable_inputs() {
        "list<tuple<u64,u64,string,u64,tuple<u64,u64>>>"
    } else {
        "list<tuple<u64,u64,string,u64,u64>>"
    };
    let native_call = "list<tuple<string,list<enum@b0e0f36c4c22>,option<u64>,u64>>";
    let compiled_method = "list<tuple<string,list<enum@b0e0f36c4c22>,option<u64>,u64,option<u64>>>";
    let place_steps = if selected.has_tuple_index_paths() {
        "list<tuple<option<tuple<string,string>>,option<tuple<u64,option<u64>,boolean>>,option<u64>>>"
    } else {
        "list<tuple<option<tuple<string,string>>,option<tuple<u64,option<u64>,boolean>>>>"
    };
    let indexed_field = if selected.has_indexed_fields() {
        format!(",{place_steps}")
    } else {
        String::new()
    };
    let payload = if selected.has_checked_payloads() {
        ",list<tuple<enum@b0e0f36c4c22,option<enum@b0e0f36c4c22>>>"
    } else {
        ""
    };
    let projected_operand = format!(
        "tuple<u64,tuple<u64,option<u64>,boolean>,list<tuple<string,string>>,tuple<u64,option<tuple<u64,option<u64>,boolean>>,boolean>{indexed_field}{payload}>",
    );
    let operand = if selected.has_operand_projections() {
        projected_operand.as_str()
    } else {
        "tuple<u64,tuple<u64,option<u64>,boolean>,list<tuple<string,string>>>"
    };
    let defaults = if selected.has_constructor_defaults() {
        ",list<u64>"
    } else {
        ""
    };
    let trait_arguments = if selected.has_selected_methods() {
        ",option<list<enum@b0e0f36c4c22>>"
    } else {
        ""
    };
    let future_site = if selected.has_future_sites() {
        ",option<tuple<u64,list<tuple<u64,u64,option<u64>>>>>"
    } else {
        ""
    };
    let native_operands = format!(
        "list<tuple<string,list<enum@b0e0f36c4c22>,option<u64>,u64,option<u64>,list<{operand}>{defaults}{trait_arguments}{future_site}{}>>",
        if selected.has_native_record_constructors() {
            ",boolean"
        } else {
            ""
        },
    );
    let list_effects = "list<tuple<u64,u64,u64,option<u64>>>,list<u64>";
    let list_field_effects = "list<tuple<u64,u64,u64,option<u64>,list<tuple<string,string>>>>,list<u64>";
    let collection_access = concat!(
        "list<tuple<u64,u64,u64,option<u64>,list<tuple<string,string>>,option<u64>,",
        "list<tuple<tuple<u64,option<u64>,boolean>,option<tuple<u64,option<u64>,boolean>>>>>>,list<u64>",
    );
    let mut method_tail = if selected.has_carrier_write() {
        format!(",option<{projected_operand}>")
    } else {
        String::new()
    };
    if selected.has_aggregate_spread() {
        let source = if selected.has_frozen_observations() {
            ",option<enum@b0e0f36c4c22>"
        } else {
            ""
        };
        method_tail.push_str(&format!(
            ",list<tuple<u64,option<{projected_operand}>,option<{projected_operand}>{source}>>"
        ));
    }
    if selected.has_projected_comparisons() {
        method_tail.push_str(",option<tuple<list<tuple<string,string>>,list<tuple<string,string>>>>");
    }
    if selected.has_collection_operands() {
        method_tail.push_str(&format!(",list<{projected_operand}>"));
    }
    if selected.has_frozen_observations() {
        method_tail.push_str(",option<tuple<enum@b0e0f36c4c22,u64,u64,list<tuple<u64,u64,option<u64>>>>>");
    }
    if selected.has_generator_operations() {
        let branches = "list<tuple<u64,u64,option<u64>>>";
        method_tail.push_str(&format!(
            ",option<tuple<option<tuple<string,list<{operand}>,option<u64>,u64,{branches}>>,option<tuple<{operand},boolean,u64,u64,{branches}>>,option<tuple<{operand},{operand}>>>>"
        ));
    }
    let method_access = format!(
        concat!(
            "list<tuple<u64,u64,u64,option<u64>,list<tuple<string,string>>,option<u64>,",
            "list<tuple<tuple<u64,option<u64>,boolean>,option<tuple<u64,option<u64>,boolean>>>>,option<string>{}>>,list<u64>",
        ),
        method_tail,
    );
    let indexed_format = if selected.has_frozen_observations() {
        format!(",{place_steps}")
    } else {
        String::new()
    };
    let format_uses = format!("list<tuple<u64,u64,u64,list<tuple<string,string>>{indexed_format}>>");
    let static_access = "tuple<string,enum@b0e0f36c4c22,u64>";
    let static_projection = "tuple<list<tuple<string,string>>,u64,list<tuple<u64,u64,option<u64>>>>";
    let static_methods = if selected.has_static_projection() {
        concat!(
            "list<tuple<string,string,string,enum@b0e0f36c4c22,boolean,u64,",
            "option<tuple<list<tuple<string,string>>,u64,list<tuple<u64,u64,option<u64>>>>>>>",
        )
    } else {
        "list<tuple<string,string,string,enum@b0e0f36c4c22,boolean,u64>>"
    };
    let owned_clones = if selected.has_collection_operands() {
        "list<tuple<u64,u64,u64,list<tuple<string,string>>,option<u64>>>"
    } else {
        "list<tuple<u64,u64,u64,list<tuple<string,string>>>>"
    };
    let capture_place = if selected.has_projected_captures() {
        ",boolean,list<tuple<string,string>>"
    } else {
        ""
    };
    let formatted_closure = if selected.has_capture_sources() {
        format!(
            "list<tuple<u64,u64,u64,list<u64>,list<boolean>,boolean,boolean,boolean,list<u64>,list<tuple<u64,u64,option<u64>>>,{format_uses},list<tuple<u64,u64,u64{capture_place}>>>>"
        )
    } else {
        format!(
            "list<tuple<u64,u64,u64,list<u64>,list<boolean>,boolean,boolean,boolean,list<u64>,list<tuple<u64,boolean>>,{format_uses}>>"
        )
    };
    let clones = if selected.has_projected_clone() {
        format!("list<tuple<u64,option<string>,boolean,u64,{place_steps}>>")
    } else {
        "list<tuple<u64,option<string>,boolean,u64>>".to_owned()
    };
    let (version, tail) = match selected {
        NominalFrameVersion::MemberPaths => ("incan.compiler.namespace-nominal-frames/3", String::new()),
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
        | NominalFrameVersion::MethodArguments
        | NominalFrameVersion::TypedRuntime
        | NominalFrameVersion::CarrierWrite
        | NominalFrameVersion::ProjectedClone
        | NominalFrameVersion::StaticProjection
        | NominalFrameVersion::AggregateSpread
        | NominalFrameVersion::EnumerationAndSnapshot
        | NominalFrameVersion::IndexedFields
        | NominalFrameVersion::StaticFieldWrites
        | NominalFrameVersion::ProjectedComparisons
        | NominalFrameVersion::ScalarSelections
        | NominalFrameVersion::StaticCollectionReads
        | NominalFrameVersion::ConstructorDefaults
        | NominalFrameVersion::CheckedPayloads
        | NominalFrameVersion::OwnedBoundaries
        | NominalFrameVersion::CallableInputs
        | NominalFrameVersion::IndexedMethods
        | NominalFrameVersion::TextCheckpoints
        | NominalFrameVersion::IndexedReceivers
        | NominalFrameVersion::CollectionOperands
        | NominalFrameVersion::IndexedWriteOperands
        | NominalFrameVersion::StaticObservations
        | NominalFrameVersion::CarrierFallbackOperands
        | NominalFrameVersion::CallableItems
        | NominalFrameVersion::IndexedMatchAndTuple
        | NominalFrameVersion::IndexedOperands
        | NominalFrameVersion::SelectedMethods
        | NominalFrameVersion::FutureSites
        | NominalFrameVersion::AssociatedApplications
        | NominalFrameVersion::ElementComparisons
        | NominalFrameVersion::ScopedCallableArguments
        | NominalFrameVersion::ProjectedCaptures
        | NominalFrameVersion::IndexedMatches
        | NominalFrameVersion::GuardedEntries
        | NominalFrameVersion::SequenceObservations
        | NominalFrameVersion::NestedAssignments
        | NominalFrameVersion::ProjectedVectorMethods
        | NominalFrameVersion::ProjectedCursors
        | NominalFrameVersion::NativeRecordConstructors
        | NominalFrameVersion::LiteralIndexPaths
        | NominalFrameVersion::TypedHashEntries
        | NominalFrameVersion::CallableDefaults
        | NominalFrameVersion::OrdinaryDefaults
        | NominalFrameVersion::StaticMatches
        | NominalFrameVersion::StaticSnapshotsAndConversions
        | NominalFrameVersion::FrozenObservations
        | NominalFrameVersion::ListGeneratorCalls
        | NominalFrameVersion::GeneratorOperations
        | NominalFrameVersion::DecoratedItems => (
            match selected {
                NominalFrameVersion::StaticFieldWrites => "incan.compiler.namespace-nominal-frames/37",
                NominalFrameVersion::ProjectedComparisons => "incan.compiler.namespace-nominal-frames/38",
                NominalFrameVersion::ScalarSelections => "incan.compiler.namespace-nominal-frames/39",
                NominalFrameVersion::StaticCollectionReads => "incan.compiler.namespace-nominal-frames/40",
                NominalFrameVersion::ConstructorDefaults => "incan.compiler.namespace-nominal-frames/41",
                NominalFrameVersion::CheckedPayloads => "incan.compiler.namespace-nominal-frames/42",
                NominalFrameVersion::OwnedBoundaries => "incan.compiler.namespace-nominal-frames/43",
                NominalFrameVersion::CallableInputs => "incan.compiler.namespace-nominal-frames/44",
                NominalFrameVersion::IndexedMethods => "incan.compiler.namespace-nominal-frames/45",
                NominalFrameVersion::TextCheckpoints => "incan.compiler.namespace-nominal-frames/46",
                NominalFrameVersion::IndexedReceivers => "incan.compiler.namespace-nominal-frames/47",
                NominalFrameVersion::CollectionOperands => "incan.compiler.namespace-nominal-frames/48",
                NominalFrameVersion::IndexedWriteOperands => "incan.compiler.namespace-nominal-frames/49",
                NominalFrameVersion::StaticObservations => "incan.compiler.namespace-nominal-frames/50",
                NominalFrameVersion::CarrierFallbackOperands => "incan.compiler.namespace-nominal-frames/51",
                NominalFrameVersion::CallableItems => "incan.compiler.namespace-nominal-frames/52",
                NominalFrameVersion::IndexedMatchAndTuple => "incan.compiler.namespace-nominal-frames/53",
                NominalFrameVersion::IndexedOperands => "incan.compiler.namespace-nominal-frames/54",
                NominalFrameVersion::SelectedMethods => "incan.compiler.namespace-nominal-frames/55",
                NominalFrameVersion::FutureSites => "incan.compiler.namespace-nominal-frames/56",
                NominalFrameVersion::AssociatedApplications => "incan.compiler.namespace-nominal-frames/57",
                NominalFrameVersion::ElementComparisons => "incan.compiler.namespace-nominal-frames/58",
                NominalFrameVersion::ScopedCallableArguments => "incan.compiler.namespace-nominal-frames/59",
                NominalFrameVersion::ProjectedCaptures => "incan.compiler.namespace-nominal-frames/60",
                NominalFrameVersion::IndexedMatches => "incan.compiler.namespace-nominal-frames/61",
                NominalFrameVersion::GuardedEntries => "incan.compiler.namespace-nominal-frames/62",
                NominalFrameVersion::SequenceObservations => "incan.compiler.namespace-nominal-frames/63",
                NominalFrameVersion::NestedAssignments => "incan.compiler.namespace-nominal-frames/64",
                NominalFrameVersion::ProjectedVectorMethods => "incan.compiler.namespace-nominal-frames/65",
                NominalFrameVersion::ProjectedCursors => "incan.compiler.namespace-nominal-frames/66",
                NominalFrameVersion::NativeRecordConstructors => "incan.compiler.namespace-nominal-frames/67",
                NominalFrameVersion::LiteralIndexPaths => "incan.compiler.namespace-nominal-frames/68",
                NominalFrameVersion::TypedHashEntries => "incan.compiler.namespace-nominal-frames/69",
                NominalFrameVersion::CallableDefaults => "incan.compiler.namespace-nominal-frames/70",
                NominalFrameVersion::OrdinaryDefaults => "incan.compiler.namespace-nominal-frames/71",
                NominalFrameVersion::StaticMatches => "incan.compiler.namespace-nominal-frames/72",
                NominalFrameVersion::StaticSnapshotsAndConversions => "incan.compiler.namespace-nominal-frames/73",
                NominalFrameVersion::FrozenObservations => "incan.compiler.namespace-nominal-frames/74",
                NominalFrameVersion::ListGeneratorCalls => "incan.compiler.namespace-nominal-frames/75",
                NominalFrameVersion::GeneratorOperations => "incan.compiler.namespace-nominal-frames/76",
                NominalFrameVersion::DecoratedItems => "incan.compiler.namespace-nominal-frames/77",
                NominalFrameVersion::IndexedFields => "incan.compiler.namespace-nominal-frames/36",
                NominalFrameVersion::EnumerationAndSnapshot => "incan.compiler.namespace-nominal-frames/35",
                NominalFrameVersion::AggregateSpread => "incan.compiler.namespace-nominal-frames/34",
                NominalFrameVersion::StaticProjection => "incan.compiler.namespace-nominal-frames/33",
                NominalFrameVersion::ProjectedClone => "incan.compiler.namespace-nominal-frames/32",
                NominalFrameVersion::CarrierWrite => "incan.compiler.namespace-nominal-frames/31",
                NominalFrameVersion::TypedRuntime => "incan.compiler.namespace-nominal-frames/30",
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
                "{foreign},{field_table},{formatted_closure},{callback},{native_operands},{method_access},{clones},{format_uses}{}{}{}{}{}{}{}",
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
                if selected.has_static_accesses() {
                    format!(",list<{static_access}>")
                } else {
                    String::new()
                },
                if selected.has_static_field_writes() {
                    let mut writes = format!(",list<tuple<{static_access},{static_projection},option<{operand}>>>");
                    if selected.has_static_collection_reads() {
                        let observation = if selected.has_static_observations() {
                            ",option<u64>"
                        } else {
                            ""
                        };
                        let match_bindings = if selected.has_static_matches() {
                            ",list<tuple<u64,boolean>>"
                        } else {
                            ""
                        };
                        writes.push_str(&format!(
                            ",list<tuple<{static_access},{static_projection},option<string>,u64,option<u64>,list<{projected_operand}>{observation}{match_bindings}>>"
                        ));
                    }
                    writes
                } else {
                    String::new()
                },
                if selected.has_decorated_items() {
                    ",list<tuple<string,list<enum@b0e0f36c4c22>,u64,u64,u64,list<tuple<u64,u64,option<u64>>>,record@6e63616c6c69>>"
                } else if selected.has_callable_items() {
                    ",list<tuple<string,list<enum@b0e0f36c4c22>,u64,u64,u64,list<tuple<u64,u64,option<u64>>>>>"
                } else {
                    ""
                },
                if selected.has_callable_defaults() {
                    ",binary"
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

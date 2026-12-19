//! Describe namespace frame wire schemas independently of the prepared readers.

use internal_models_bindings::Description;

use crate::crumb_rows::{ModelField, model_description};
use crate::namespace_schema::executable_type_descriptions;
use crate::plan_wire_rows::{enum_schema, variant_schema};

use super::{NominalFrameProfile, NominalFrameVersion, NominalOperationDirectory, ROOT};

const FOREIGN: &str = concat!(
    ",list<tuple<string,string,string,string,string,string,boolean,string,",
    "list<enum@b0e0f36c4c22>,enum@b0e0f36c4c22,u64>>",
);
const FIELD_TABLE: &str = "list<tuple<string,string,enum@b0e0f36c4c22,u64>>";

/// Keep the same checked type dictionary while admitting versioned frame-demand tuples.
pub(super) fn descriptions(profile: NominalFrameProfile) -> Vec<Description> {
    let selected = profile.demands();
    let directory = profile.operation_directory();
    let mut descriptions = executable_type_descriptions(false);
    if selected.has_decorated_items() {
        descriptions.push(model_description(
            b"ncalli\0",
            "incan.compiler.namespace-callable-item-role/1",
            &[ModelField::new(b"origin", "original", "boolean")],
        ));
    }
    if selected.has_typed_callable_defaults() {
        descriptions.extend(callable_default_shapes());
    }
    if directory == NominalOperationDirectory::Expanded {
        descriptions.extend(crate::namespace_operation_sites::checked_operation_descriptions());
    } else if directory == NominalOperationDirectory::Compact {
        descriptions.push(crate::namespace_operation_sites::compact_operation_description());
    }
    let common = common_fields(selected);
    let mut tail = if selected >= NominalFrameVersion::SelectedEffects {
        checked_access_tail(selected)
    } else {
        predecessor_tail(selected)
    };
    match directory {
        NominalOperationDirectory::Expanded | NominalOperationDirectory::Compact => {
            tail.push_str(",option<record@6e6f70736974>")
        }
        NominalOperationDirectory::Inline => {
            use crate::namespace_operation_sites::{COMPACT_OPERATION_FIELDS, COMPACT_SITE_FIELDS};
            tail.push_str(&format!(
                ",option<tuple<{COMPACT_SITE_FIELDS},{COMPACT_OPERATION_FIELDS}>>"
            ));
        }
        NominalOperationDirectory::Empty | NominalOperationDirectory::Absent => {}
    }
    descriptions.push(model_description(
        ROOT,
        &profile.model(),
        &[ModelField::new(b"frames", "frames", &format!("{common}{tail}>>>"))],
    ));
    descriptions
}

/// The owner header and optional runtime and storage selectors shared by the retained frames.
fn common_fields(selected: NominalFrameVersion) -> String {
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
    format!(
        concat!(
            "list<tuple<string,string,u64,",
            "list<tuple<option<string>,option<enum@b0e0f36c4c22>,list<enum@b0e0f36c4c22>,boolean>>,",
            "tuple<boolean,list<tuple<u64,u64>>,",
            "list<tuple<i64,option<string>,list<enum@b0e0f36c4c22>,option<u64>,boolean>>,",
            "list<tuple<string,option<u64>,list<string>,option<enum@b0e0f36c4c22>>>{}",
        ),
        storage
    )
}

/// The predecessor families retain their original ordered additions before checked access fields.
fn predecessor_tail(selected: NominalFrameVersion) -> String {
    let callback = callback_fields(selected);
    let steps = place_steps(selected);
    let clones = clone_fields(selected, steps);
    let closure = "list<tuple<u64,u64,u64,list<u64>,list<boolean>,boolean,boolean,boolean>>";
    let shared_closure = "list<tuple<u64,u64,u64,list<u64>,list<boolean>,boolean,boolean,boolean,list<u64>>>";
    let conditional_closure =
        "list<tuple<u64,u64,u64,list<u64>,list<boolean>,boolean,boolean,boolean,list<u64>,list<tuple<u64,boolean>>>>";
    let native_call = "list<tuple<string,list<enum@b0e0f36c4c22>,option<u64>,u64>>";
    let compiled_method = "list<tuple<string,list<enum@b0e0f36c4c22>,option<u64>,u64,option<u64>>>";
    let list_effects = "list<tuple<u64,u64,u64,option<u64>>>,list<u64>";
    let list_field_effects = "list<tuple<u64,u64,u64,option<u64>,list<tuple<string,string>>>>,list<u64>";
    let collection_access = concat!(
        "list<tuple<u64,u64,u64,option<u64>,list<tuple<string,string>>,option<u64>,",
        "list<tuple<tuple<u64,option<u64>,boolean>,option<tuple<u64,option<u64>,boolean>>>>>>,list<u64>",
    );
    match selected {
        NominalFrameVersion::MemberPaths => String::new(),
        NominalFrameVersion::Storage => String::new(),
        NominalFrameVersion::Foreign => FOREIGN.to_owned(),
        NominalFrameVersion::Metadata => format!("{FOREIGN},{FIELD_TABLE}"),
        NominalFrameVersion::Closure => format!("{FOREIGN},{FIELD_TABLE},{closure},{callback}"),
        NominalFrameVersion::NativeCall => format!("{FOREIGN},{FIELD_TABLE},{closure},{callback},{native_call}"),
        NominalFrameVersion::CompiledCall => format!("{FOREIGN},{FIELD_TABLE},{closure},{callback},{native_call}"),
        NominalFrameVersion::CompiledMethod => {
            format!("{FOREIGN},{FIELD_TABLE},{closure},{callback},{compiled_method}")
        }
        NominalFrameVersion::List => {
            format!("{FOREIGN},{FIELD_TABLE},{closure},{callback},{compiled_method},{list_effects}")
        }
        NominalFrameVersion::Clone => {
            format!("{FOREIGN},{FIELD_TABLE},{closure},{callback},{compiled_method},{list_effects},{clones}")
        }
        NominalFrameVersion::ListIterator => {
            format!("{FOREIGN},{FIELD_TABLE},{closure},{callback},{compiled_method},{list_effects},{clones}")
        }
        NominalFrameVersion::ListField => {
            format!("{FOREIGN},{FIELD_TABLE},{closure},{callback},{compiled_method},{list_field_effects},{clones}")
        }
        NominalFrameVersion::SharedClosure => format!(
            "{FOREIGN},{FIELD_TABLE},{shared_closure},{callback},{compiled_method},{list_field_effects},{clones}"
        ),
        NominalFrameVersion::ConditionalClosure => format!(
            "{FOREIGN},{FIELD_TABLE},{conditional_closure},{callback},{compiled_method},{list_field_effects},{clones}"
        ),
        NominalFrameVersion::DictionaryDefault => format!(
            "{FOREIGN},{FIELD_TABLE},{conditional_closure},{callback},{compiled_method},{list_field_effects},{clones}"
        ),
        NominalFrameVersion::CollectionAccess => format!(
            "{FOREIGN},{FIELD_TABLE},{conditional_closure},{callback},{compiled_method},{collection_access},{clones}"
        ),
        NominalFrameVersion::NativeOperands => {
            let projected = projected_operand_fields(selected, steps);
            let native_operands = native_operand_fields(selected, operand_fields(selected, &projected));
            format!(
                "{FOREIGN},{FIELD_TABLE},{conditional_closure},{callback},{native_operands},{collection_access},{clones}"
            )
        }
        _ => String::new(),
    }
}

/// The checked access profile extends the closure, method and operand facts with selected effects.
fn checked_access_tail(selected: NominalFrameVersion) -> String {
    let callback = callback_fields(selected);
    let place_steps = place_steps(selected);
    let projected_operand = projected_operand_fields(selected, place_steps);
    let operand = operand_fields(selected, &projected_operand);
    let native_operands = native_operand_fields(selected, operand);
    let method_access = method_access_fields(selected, &projected_operand, operand);
    let clones = clone_fields(selected, place_steps);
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
    format!(
        "{FOREIGN},{FIELD_TABLE},{formatted_closure},{callback},{native_operands},{method_access},{clones},{format_uses}{}{}{}{}{}{}{}",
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
                let operand_order = if selected.has_operation_sites() { ",boolean" } else { "" };
                writes.push_str(&format!(
                            ",list<tuple<{static_access},{static_projection},option<string>,u64,option<u64>,list<{projected_operand}>{observation}{match_bindings}{operand_order}>>"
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
        if selected.has_typed_callable_defaults() {
            ",record@6e6364656673"
        } else if selected.has_callable_defaults() {
            ",binary"
        } else {
            ""
        },
    )
}

/// Frame-local callable parameter uses and supplier facts, under their own field and alternative identities.
fn callable_default_shapes() -> [Description; 3] {
    [
        model_description(
            b"ncdefs\0",
            "incan.compiler.namespace-callable-defaults/1",
            &[
                ModelField::new(b"params", "parameters", "list<tuple<u64,record@6e6364706172>>"),
                ModelField::new(
                    b"supply",
                    "supplies",
                    "list<tuple<u64,list<tuple<u64,enum@6e6364737263>>>>",
                ),
            ],
        ),
        model_description(
            b"ncdpar\0",
            "incan.compiler.namespace-callable-parameter-uses/1",
            &[
                ModelField::new(b"invoks", "invokes", "list<tuple<u64,list<u64>>>"),
                ModelField::new(b"forwds", "forwards", "list<tuple<record@28cdd429f7ec,u64>>"),
                ModelField::new(b"mutabl", "mutable", "boolean"),
            ],
        ),
        enum_schema(
            b"ncdsrc\0",
            "incan.compiler.namespace-callable-supplier/1",
            vec![
                variant_schema(
                    b"named_",
                    "Named",
                    &[
                        ModelField::new(b"target", "target", "record@28cdd429f7ec"),
                        ModelField::new(b"tyargs", "type_arguments", "list<enum@b0e0f36c4c22>"),
                    ],
                ),
                variant_schema(
                    b"frwdrd",
                    "Forwarded",
                    &[ModelField::new(b"slot__", "parameter", "u64")],
                ),
            ],
        ),
    ]
}

/// The callback shape with the profile's authored argument bindings.
fn callback_fields(selected: NominalFrameVersion) -> &'static str {
    if selected.has_scoped_callable_arguments() {
        "list<tuple<u64,u64,string,u64,tuple<u64,u64>,list<tuple<u64,u64,option<u64>>>,list<tuple<string,string>>>>"
    } else if selected.has_callable_inputs() {
        "list<tuple<u64,u64,string,u64,tuple<u64,u64>>>"
    } else {
        "list<tuple<u64,u64,string,u64,u64>>"
    }
}

/// The checked steps that can identify an indexed or positional field.
fn place_steps(selected: NominalFrameVersion) -> &'static str {
    if selected.has_tuple_index_paths() {
        "list<tuple<option<tuple<string,string>>,option<tuple<u64,option<u64>,boolean>>,option<u64>>>"
    } else {
        "list<tuple<option<tuple<string,string>>,option<tuple<u64,option<u64>,boolean>>>>"
    }
}

/// The canonical projected operand with the retained index and payload fields.
fn projected_operand_fields(selected: NominalFrameVersion, place_steps: &str) -> String {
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
    format!(
        "tuple<u64,tuple<u64,option<u64>,boolean>,list<tuple<string,string>>,tuple<u64,option<tuple<u64,option<u64>,boolean>>,boolean>{indexed_field}{payload}>",
    )
}

/// The operand fields observable in the selected native call profile.
fn operand_fields(selected: NominalFrameVersion, projected: &str) -> &str {
    if selected.has_operand_projections() {
        projected
    } else {
        "tuple<u64,tuple<u64,option<u64>,boolean>,list<tuple<string,string>>>"
    }
}

/// The selected native callable signature plus its retained input and construction evidence.
fn native_operand_fields(selected: NominalFrameVersion, operand: &str) -> String {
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
    format!(
        "list<tuple<string,list<enum@b0e0f36c4c22>,option<u64>,u64,option<u64>,list<{operand}>{defaults}{trait_arguments}{future_site}{}>>",
        if selected.has_native_record_constructors() {
            ",boolean"
        } else {
            ""
        },
    )
}

/// The selected method access fields, including effects and branch-dependent operands.
fn method_access_fields(selected: NominalFrameVersion, projected_operand: &str, operand: &str) -> String {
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
    if selected >= NominalFrameVersion::RaceCallbacks {
        method_tail.push_str(",option<tuple<tuple<u64,u64>,tuple<u64,u64>,u64,list<tuple<u64,u64,option<u64>>>>>");
    }
    format!(
        concat!(
            "list<tuple<u64,u64,u64,option<u64>,list<tuple<string,string>>,option<u64>,",
            "list<tuple<tuple<u64,option<u64>,boolean>,option<tuple<u64,option<u64>,boolean>>>>,option<string>{}>>,list<u64>",
        ),
        method_tail,
    )
}

/// The checked Clone source and, in later profiles, its checked place steps.
fn clone_fields(selected: NominalFrameVersion, place_steps: &str) -> String {
    if selected.has_projected_clone() {
        format!("list<tuple<u64,option<string>,boolean,u64,{place_steps}>>")
    } else {
        "list<tuple<u64,option<string>,boolean,u64>>".to_owned()
    }
}

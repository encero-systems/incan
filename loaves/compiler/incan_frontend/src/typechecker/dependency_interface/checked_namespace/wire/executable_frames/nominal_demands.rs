//! Project and restore the checked demand fields of a nominal frame in dictionary order.

use internal_models_native::namespace_operation_sites::CheckedOperationSites;

use super::clone_calls::{project_clone_call, restore_clone_call};
use super::closure_sites::{project_callable_argument, project_closure, restore_callable_argument, restore_closure};
use super::collections::{
    project_collection_call, project_external_order, restore_collection_call, restore_external_order,
};
use super::native_calls::{project_native_call, restore_native_call};
use super::static_methods::{
    project_static_access, project_static_collection_read, project_static_method, project_static_write,
    restore_static_access, restore_static_collection_read, restore_static_method, restore_static_write,
};
use super::{
    Cell, FrameDemandFacts, FrameStorageFacts, NominalFrameProfile, NominalFrameVersion, NominalOperationDirectory,
    Project, closure_sites, collections, operation_sites, project_carrier_read, project_field_table,
    project_foreign_call, project_member_read, restore_carrier_read, restore_field_table, restore_foreign_call,
    restore_member_read, restore_text_loops, runtime_facts,
};

/// Keep frame demands in source traversal order while preserving typed carrier inputs.
pub(super) fn project_demands(
    demands: &FrameDemandFacts,
    profile: NominalFrameProfile,
    owner: &str,
) -> Result<Cell, String> {
    let version = profile.demands();
    let mut storage = vec![
        i64::project_list(&demands.storage.polls),
        i64::project_list(&demands.storage.taking),
        i64::project_list(&demands.storage.pairs),
    ];
    if version.has_text_checkpoints() {
        let loops = demands.storage.text_loops.as_deref().map_or(Cell::None, |loops| {
            let rows = loops
                .iter()
                .map(|facts| {
                    Cell::Tuple(vec![
                        facts.scope.project(),
                        facts.start.project(),
                        usize::project_list(&facts.roots),
                    ])
                })
                .collect();
            Cell::Some(Box::new(Cell::List(rows)))
        });
        storage.push(loops);
    }
    let mut fields = vec![
        demands.generator.project(),
        <(usize, usize)>::project_list(&demands.receiver_aliases),
        Cell::List(demands.carriers.iter().map(project_carrier_read).collect()),
        Cell::List(demands.members.iter().map(project_member_read).collect()),
        runtime_facts::project(&demands.runtime_calls, version),
        Cell::Tuple(storage),
    ];
    if version.has_foreign() {
        fields.push(Cell::List(
            demands.foreign_calls.iter().map(project_foreign_call).collect(),
        ));
    }
    if version.has_field_tables() {
        fields.push(Cell::List(
            demands
                .field_tables
                .iter()
                .map(project_field_table)
                .collect::<Result<_, _>>()?,
        ));
    }
    if version.has_closures() {
        fields.push(Cell::List(
            demands
                .closures
                .iter()
                .map(|closure| project_closure(closure, version))
                .collect(),
        ));
        fields.push(Cell::List(
            demands
                .callable_arguments
                .iter()
                .map(|argument| project_callable_argument(argument, version))
                .collect(),
        ));
    }
    if version.has_native_calls() {
        fields.push(Cell::List(
            demands
                .native_calls
                .iter()
                .map(|call| project_native_call(call, version))
                .collect(),
        ));
    }
    if version.has_collection_calls() {
        fields.push(Cell::List(
            demands
                .collection_calls
                .iter()
                .map(|call| project_collection_call(call, version))
                .collect(),
        ));
        fields.push(Cell::List(
            demands.external_order.iter().map(project_external_order).collect(),
        ));
    }
    if version.has_clone_calls() {
        fields.push(Cell::List(
            demands
                .clone_calls
                .iter()
                .map(|call| project_clone_call(call, version))
                .collect(),
        ));
    }
    if version.has_selected_effects() {
        fields.push(collections::project_formats(&demands.formats, version));
    }
    if version.has_sequence_reads() {
        fields.push(collections::project_owned_clones(&demands.owned_clones, version));
    }
    project_extended_demands(demands, version, &mut fields, owner)?;
    match profile.operation_directory() {
        directory @ (NominalOperationDirectory::Compact | NominalOperationDirectory::Inline) => {
            fields.push(operation_sites::project_compact(
                demands.operation_sites.as_ref(),
                directory == NominalOperationDirectory::Inline,
            ))
        }
        NominalOperationDirectory::Expanded => fields.push(demands.operation_sites.project()),
        NominalOperationDirectory::Empty
            if !demands
                .operation_sites
                .as_ref()
                .is_some_and(|sites| sites.sites.is_empty() && sites.operations.is_empty()) =>
        {
            return Err(format!(
                "namespace nominal frame {owner}: empty profile requires an issued empty operation directory"
            ));
        }
        NominalOperationDirectory::Empty | NominalOperationDirectory::Absent => {}
    }
    Ok(Cell::Tuple(fields))
}

/// Append the demand families introduced after checked sequence fields, in physical wire order.
fn project_extended_demands(
    demands: &FrameDemandFacts,
    version: NominalFrameVersion,
    fields: &mut Vec<Cell>,
    owner: &str,
) -> Result<(), String> {
    if version.has_static_methods() {
        fields.push(Cell::List(
            demands
                .static_methods
                .iter()
                .map(|call| project_static_method(call, version))
                .collect(),
        ));
    }
    if version.has_operand_reads() {
        fields.push(String::project_list(&demands.rust_items));
    }
    if version.has_static_accesses() {
        fields.push(Cell::List(
            demands.static_accesses.iter().map(project_static_access).collect(),
        ));
    }
    if version.has_static_field_writes() {
        fields.push(Cell::List(
            demands
                .static_writes
                .iter()
                .map(|write| project_static_write(write, version))
                .collect(),
        ));
    }
    if version.has_static_collection_reads() {
        fields.push(Cell::List(
            demands
                .static_collections
                .iter()
                .map(|read| project_static_collection_read(read, version))
                .collect(),
        ));
    }
    if version.has_callable_items() {
        fields.push(Cell::List(
            demands
                .callable_items
                .iter()
                .map(|item| closure_sites::project_item(item, version))
                .collect(),
        ));
    }
    if version.has_typed_callable_defaults() {
        fields.push(demands.callable_defaults.project());
    } else if version.has_callable_defaults() {
        fields.push(Cell::Binary(
            postcard::to_allocvec(&demands.callable_defaults)
                .map_err(|why| format!("namespace nominal frame {owner}: legacy callable_defaults: {why}"))?,
        ));
    }
    Ok(())
}

/// Restore the checked generator flag, alias pairs and ordered carrier actions.
pub(super) fn restore_demands(
    value: Cell,
    profile: NominalFrameProfile,
    owner: &str,
) -> Result<FrameDemandFacts, String> {
    let Cell::Tuple(mut fields) = value else {
        return Err("invalid namespace frame demands".into());
    };
    let version = profile.demands();
    let operation_sites = match profile.operation_directory() {
        directory @ (NominalOperationDirectory::Compact | NominalOperationDirectory::Inline) => {
            operation_sites::restore_compact(
                fields.pop().ok_or("missing compact checked operation site directory")?,
                directory == NominalOperationDirectory::Inline,
            )?
        }
        NominalOperationDirectory::Expanded => {
            Option::<CheckedOperationSites>::restore(fields.pop().ok_or("missing checked operation site directory")?)?
        }
        NominalOperationDirectory::Empty => Some(CheckedOperationSites::default()),
        NominalOperationDirectory::Absent => None,
    };
    let mut demands = FrameDemandFacts {
        operation_sites,
        ..FrameDemandFacts::default()
    };
    restore_extended_demands(&mut fields, profile, &mut demands, owner)?;
    restore_effect_demands(&mut fields, version, &mut demands)?;
    let [
        generator,
        aliases,
        Cell::List(carriers),
        Cell::List(members),
        runtime_calls,
        Cell::Tuple(mut storage),
    ]: [_; 6] = fields.try_into().map_err(|_| "invalid namespace frame demand fields")?
    else {
        return Err("invalid namespace frame demand fields".into());
    };
    let text_loops = if version.has_text_checkpoints() {
        restore_text_loops(storage.pop().ok_or("missing namespace text checkpoint storage")?)?
    } else {
        None
    };
    let [polls, taking, pairs] = storage
        .try_into()
        .map_err(|_| "invalid namespace frame storage fields")?;
    let demands = FrameDemandFacts {
        generator: bool::restore(generator)?,
        receiver_aliases: Vec::<(usize, usize)>::restore(aliases)?,
        carriers: carriers
            .into_iter()
            .map(|read| restore_carrier_read(read, version))
            .collect::<Result<_, _>>()?,
        members: members.into_iter().map(restore_member_read).collect::<Result<_, _>>()?,
        runtime_calls: runtime_facts::restore(runtime_calls, version)?,
        storage: FrameStorageFacts {
            polls: i64::restore_list(polls)?,
            taking: i64::restore_list(taking)?,
            pairs: i64::restore_list(pairs)?,
            text_loops,
        },
        ..demands
    };
    if let Some(sites) = &demands.operation_sites {
        sites
            .validate(&demands)
            .map_err(|why| format!("namespace nominal frame {owner}: {why}"))?;
    }
    Ok(demands)
}

/// Read the recent demand groups from the end of the record in reverse projection order.
fn restore_extended_demands(
    fields: &mut Vec<Cell>,
    profile: NominalFrameProfile,
    demands: &mut FrameDemandFacts,
    owner: &str,
) -> Result<(), String> {
    let version = profile.demands();
    demands.callable_defaults = if version.has_typed_callable_defaults() {
        fields
            .pop()
            .ok_or("missing callable_defaults field".to_owned())
            .and_then(internal_models_native::namespace_nominal_records::CallableDefaultInputs::restore)
            .map_err(|why| format!("namespace nominal frame {owner}: {why}"))?
    } else if version.has_callable_defaults() {
        let Some(Cell::Binary(encoded)) = fields.pop() else {
            return Err(format!(
                "namespace nominal frame {owner}: invalid legacy callable_defaults field"
            ));
        };
        postcard::from_bytes(&encoded)
            .map_err(|why| format!("namespace nominal frame {owner}: legacy callable_defaults: {why}"))?
    } else {
        Default::default()
    };
    demands.callable_items = if version.has_callable_items() {
        let Some(Cell::List(items)) = fields.pop() else {
            return Err("invalid namespace callable item list".into());
        };
        items
            .into_iter()
            .map(|item| closure_sites::restore_item(item, version))
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    demands.static_collections = if version.has_static_collection_reads() {
        let Some(Cell::List(reads)) = fields.pop() else {
            return Err("invalid namespace guarded collection reads".into());
        };
        reads
            .into_iter()
            .map(|read| restore_static_collection_read(read, profile))
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    demands.static_writes = if version.has_static_field_writes() {
        let Some(Cell::List(writes)) = fields.pop() else {
            return Err("invalid namespace guarded static writes".into());
        };
        writes
            .into_iter()
            .map(|write| restore_static_write(write, version))
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    demands.static_accesses = if version.has_static_accesses() {
        let Some(Cell::List(accesses)) = fields.pop() else {
            return Err("invalid namespace static access list".into());
        };
        accesses
            .into_iter()
            .map(|access| restore_static_access(access, version))
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    demands.rust_items = if version.has_operand_reads() {
        let paths = String::restore_list(fields.pop().ok_or("missing namespace Rust item list")?)?;
        if paths
            .iter()
            .any(|path| incan_semantics_core::body_ir::rust_item_identity(path).is_none())
        {
            return Err("invalid namespace Rust item identity".into());
        }
        paths
    } else {
        Vec::new()
    };
    demands.static_methods = if version.has_static_methods() {
        let Some(Cell::List(calls)) = fields.pop() else {
            return Err("invalid namespace guarded method list".into());
        };
        calls
            .into_iter()
            .map(|row| restore_static_method(row, version))
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    Ok(())
}

/// Read the independent effect declarations before interpreting the common owner and storage fields.
fn restore_effect_demands(
    fields: &mut Vec<Cell>,
    version: NominalFrameVersion,
    demands: &mut FrameDemandFacts,
) -> Result<(), String> {
    demands.owned_clones = if version.has_sequence_reads() {
        collections::restore_owned_clones(fields.pop().ok_or("missing namespace owned copy list")?, version)?
    } else {
        Vec::new()
    };
    demands.formats = if version.has_selected_effects() {
        collections::restore_formats(fields.pop().ok_or("missing namespace format use list")?, version)?
    } else {
        Vec::new()
    };
    demands.clone_calls = if version.has_clone_calls() {
        let Some(Cell::List(rows)) = fields.pop() else {
            return Err("invalid namespace clone operation list".into());
        };
        rows.into_iter()
            .map(|row| restore_clone_call(row, version))
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    (demands.collection_calls, demands.external_order) = if version.has_collection_calls() {
        let Some(Cell::List(order)) = fields.pop() else {
            return Err("invalid namespace external effect order".into());
        };
        let Some(Cell::List(rows)) = fields.pop() else {
            return Err("invalid namespace list operation list".into());
        };
        (
            rows.into_iter()
                .map(|row| restore_collection_call(row, version))
                .collect::<Result<_, _>>()?,
            order
                .into_iter()
                .map(|row| restore_external_order(row, version))
                .collect::<Result<_, _>>()?,
        )
    } else {
        (Vec::new(), Vec::new())
    };
    demands.native_calls = if version.has_native_calls() {
        let Some(Cell::List(rows)) = fields.pop() else {
            return Err("invalid namespace native call list".into());
        };
        rows.into_iter()
            .map(|row| restore_native_call(row, version))
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    (demands.closures, demands.callable_arguments) = if version.has_closures() {
        let Some(Cell::List(arguments)) = fields.pop() else {
            return Err("invalid namespace callable argument list".into());
        };
        let Some(Cell::List(rows)) = fields.pop() else {
            return Err("invalid namespace closure site list".into());
        };
        (
            rows.into_iter()
                .map(|row| restore_closure(row, version))
                .collect::<Result<_, _>>()?,
            arguments
                .into_iter()
                .map(|argument| restore_callable_argument(argument, version))
                .collect::<Result<_, _>>()?,
        )
    } else {
        (Vec::new(), Vec::new())
    };
    demands.field_tables = if version.has_field_tables() {
        let Some(Cell::List(rows)) = fields.pop() else {
            return Err("invalid namespace field-table list".into());
        };
        rows.into_iter().map(restore_field_table).collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    demands.foreign_calls = if version.has_foreign() {
        let Some(Cell::List(rows)) = fields.pop() else {
            return Err("invalid namespace foreign call list".into());
        };
        rows.into_iter().map(restore_foreign_call).collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    if version == NominalFrameVersion::MemberPaths {
        fields.push(Cell::List(Vec::new()));
        fields.push(Cell::Tuple(vec![Cell::List(Vec::new()); 3]));
    }
    Ok(())
}

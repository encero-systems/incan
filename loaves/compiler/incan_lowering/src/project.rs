//! Shared declaration context for a project whose individual owning modules have been validated.

use std::collections::HashMap;
use std::sync::Arc;

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::BodyIrModule;

use crate::parallel_ranges::{WORKER_LIMIT, balanced_module_ranges};
use crate::plan_indices::plan_index;
use crate::traits::ProjectTraits;

/// One joined planning context and the source-provenance order of its owning modules.
pub fn project_context(modules: &[BodyIrModule], entry: usize) -> Result<(BodyIrModule, Vec<String>), String> {
    let _stage = crate::trace_channel::planning_stage("join_checked_project");
    let mut context = selected_context(modules, entry);
    let traits = ProjectTraits::new(modules);
    let mut projections = Vec::with_capacity(modules.len());
    for module in modules {
        projections.push(project_module(module, &traits)?);
    }
    let owners = merge_project_modules(&mut context, projections)?;
    Ok((context, owners))
}

/// Project body-weighted contiguous module ranges concurrently, then merge their declarations in source order.
pub fn project_context_parallel(
    modules: Arc<Vec<BodyIrModule>>,
    entry: usize,
) -> Result<(BodyIrModule, Vec<String>), String> {
    let _stage = crate::trace_channel::planning_stage("join_runtime_delta");
    let mut context = selected_context(&modules, entry);
    let traits = ProjectTraits::new(&modules);
    let weights: Vec<i64> = modules
        .iter()
        .map(|module| plan_index(module.bodies.len().max(1)))
        .collect();
    let ranges = balanced_module_ranges(&weights, WORKER_LIMIT);
    let results: Vec<Result<Vec<BodyIrModule>, String>> = std::thread::scope(|scope| {
        let workers: Vec<_> = ranges
            .iter()
            .map(|&(start, end)| {
                let modules = &modules;
                let traits = &traits;
                scope.spawn(move || {
                    modules[start..end]
                        .iter()
                        .map(|module| project_module(module, traits))
                        .collect()
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
            })
            .collect()
    });
    // Workers are joined last range first, so the last failing range names the refusal.
    if let Some(Err(reason)) = results.iter().rev().find(|result| result.is_err()) {
        return Err(reason.clone());
    }
    let mut projections = Vec::with_capacity(modules.len());
    for result in results {
        projections.extend(result?);
    }
    let owners = merge_project_modules(&mut context, projections)?;
    Ok((context, owners))
}

/// The compact joined shell carrying only the selected entry module's unit-level facts.
fn selected_context(modules: &[BodyIrModule], entry: usize) -> BodyIrModule {
    let entry_module = &modules[entry];
    let mut context = BodyIrModule::declarations_only(entry_module.module_id.path().to_owned());
    context.runtime_callable_bindings = entry_module.runtime_callable_bindings.clone();
    context.runtime_binding_scopes = entry_module.runtime_binding_scopes.clone();
    context.entrypoint_effects = entry_module.entrypoint_effects.clone();
    context.program_entrypoints = entry_module.program_entrypoints.clone();
    context.string_conversion_contract = entry_module.string_conversion_contract.clone();
    context.constant_declarations = entry_module.constant_declarations.clone();
    context.type_alias_declarations = entry_module.type_alias_declarations.clone();
    context
}

/// Normalize one validated module's declarations into a mergeable source-order projection.
fn project_module(module: &BodyIrModule, traits: &ProjectTraits<'_>) -> Result<BodyIrModule, String> {
    let mut projection = BodyIrModule::declarations_only(module.module_id.path().to_owned());
    traits.append_bodies(module, &mut projection.bodies)?;
    projection.inherited_receiver_bodies = module.inherited_receiver_bodies.clone();
    for declaration in &module.nominal_declarations {
        let mut declaration = declaration.clone();
        declaration.name = if declaration.type_parameters.is_empty() {
            declaration.carrier_name()
        } else {
            declaration.template_carrier_name()
        };
        projection.nominal_declarations.push(declaration);
    }
    for declaration in &module.enum_declarations {
        let mut declaration = declaration.clone();
        declaration.name = declaration.carrier_name();
        projection.enum_declarations.push(declaration);
    }
    projection.fieldless_enum_declarations = module.fieldless_enum_declarations.clone();
    projection.value_enum_declarations = module.value_enum_declarations.clone();
    projection.trait_declarations = module.trait_declarations.clone();
    projection.trait_implementations = module.trait_implementations.clone();
    projection.static_declarations = module.static_declarations.clone();
    projection.decorated_bindings = module.decorated_bindings.clone();
    projection.loaf_callables = module.loaf_callables.clone();
    projection.native_union_declarations = module.native_union_declarations.clone();
    Ok(projection)
}

/// Merge independently projected modules in source order under the existing collision rules.
fn merge_project_modules(context: &mut BodyIrModule, projections: Vec<BodyIrModule>) -> Result<Vec<String>, String> {
    let mut owners = Vec::with_capacity(projections.len());
    let mut nominal_slots = DeclarationSlots::default();
    let mut enum_slots = DeclarationSlots::default();
    let mut callable_slots = HashMap::<String, Vec<usize>>::new();
    for projection in projections {
        owners.push(projection.module_id.path().to_owned());
        context.bodies.extend(projection.bodies);
        context
            .inherited_receiver_bodies
            .extend(projection.inherited_receiver_bodies);
        for declaration in projection.nominal_declarations {
            if !nominal_slots.previous(
                &declaration.canonical,
                &declaration.name,
                &declaration.name,
                "nominal",
                context.nominal_declarations.len(),
                |index| context.nominal_declarations[index].canonical == declaration.canonical,
                |index| context.nominal_declarations[index] == declaration,
            )? {
                context.nominal_declarations.push(declaration);
            }
        }
        for declaration in projection.enum_declarations {
            if !enum_slots.previous(
                &declaration.canonical,
                &declaration.carrier_name(),
                &declaration.name,
                "enum",
                context.enum_declarations.len(),
                |index| context.enum_declarations[index].canonical == declaration.canonical,
                |index| context.enum_declarations[index] == declaration,
            )? {
                context.enum_declarations.push(declaration);
            }
        }
        context
            .fieldless_enum_declarations
            .extend(projection.fieldless_enum_declarations);
        context
            .value_enum_declarations
            .extend(projection.value_enum_declarations);
        context.trait_declarations.extend(projection.trait_declarations);
        context.trait_implementations.extend(projection.trait_implementations);
        context.static_declarations.extend(projection.static_declarations);
        context.decorated_bindings.extend(projection.decorated_bindings);
        for declaration in projection.loaf_callables {
            let slots = callable_slots.entry(declaration.item.clone()).or_default();
            if !slots.iter().any(|&index| context.loaf_callables[index] == declaration) {
                slots.push(context.loaf_callables.len());
                context.loaf_callables.push(declaration);
            }
        }
        context
            .native_union_declarations
            .extend(projection.native_union_declarations);
    }
    Ok(owners)
}

/// The current joined source order, addressed by the independent checked owner and native carrier name.
#[derive(Default)]
struct DeclarationSlots {
    identities: HashMap<CanonicalSymbolId, usize>,
    carriers: HashMap<String, usize>,
}

impl DeclarationSlots {
    /// Select only the earliest conflicting slot, preserving the original source-order refusal and equality check.
    #[allow(clippy::too_many_arguments)]
    fn previous(
        &mut self,
        identity: &CanonicalSymbolId,
        carrier: &str,
        name: &str,
        kind: &str,
        position: usize,
        same_owner: impl FnOnce(usize) -> bool,
        same_record: impl FnOnce(usize) -> bool,
    ) -> Result<bool, String> {
        let prior = [self.identities.get(identity), self.carriers.get(carrier)]
            .into_iter()
            .flatten()
            .copied()
            .min();
        if let Some(prior) = prior {
            if !same_owner(prior) {
                return Err(format!("unsupported Body IR ambiguous project {kind} carrier {name}"));
            }
            if !same_record(prior) {
                return Err(format!("unsupported Body IR conflicting project {kind} records {name}"));
            }
            return Ok(true);
        }
        self.identities.insert(identity.clone(), position);
        self.carriers.insert(carrier.to_owned(), position);
        Ok(false)
    }
}

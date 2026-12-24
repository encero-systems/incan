//! Select Rust implementations from checked source trait adoptions.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use incan_mir_plan_native::{GenericLayoutType, OpenTraitImplementation};
use incan_semantics_core::body_ir::{BodyIrModule, NominalDeclaration, TraitAdoption, TraitImplementation};
use incan_semantics_core::{CanonicalSymbolId, IncanType};

use crate::generic_layouts::generic_field_type;
use crate::native_type_identity::ConstructorIndex;
use crate::open_callables::{OpenDeclaration, OpenSelf, OpenTraitBody, SourceBody, item_names};
use crate::open_source_traits::{OpenSourceTrait, SourceTraitItems, open_trait_name};

/// Extend the same trait certificate with exact implementation bodies and primitive adapter grants.
pub(crate) fn retain(
    items: &mut SourceTraitItems,
    declarations: &BTreeMap<CanonicalSymbolId, OpenSourceTrait>,
    constructors: &ConstructorIndex,
    templates: &BodyIrModule,
    modules: &[BodyIrModule],
    bodies: &BTreeMap<&CanonicalSymbolId, Option<SourceBody<'_>>>,
) -> Result<(), String> {
    let implementations = implementations(modules);
    let positions = items
        .traits
        .iter()
        .enumerate()
        .map(|(index, definition)| (definition.name.clone(), index))
        .collect::<BTreeMap<_, _>>();
    for (index, declaration) in templates.nominal_declarations.iter().enumerate() {
        if !declaration.type_parameters.is_empty() || !crate::decls::library_item(declaration).is_empty() {
            continue;
        }
        for adoption in &declaration.trait_adoptions {
            let Some(source) = declarations.get(&adoption.trait_identity) else {
                continue;
            };
            let Some(&trait_position) = positions.get(&open_trait_name(&adoption.trait_identity)) else {
                continue;
            };
            if adoption.methods.is_none() {
                continue;
            }
            let Some(fields) = checked_fields(source, declaration, adoption) else {
                continue;
            };
            let records = implementations
                .get(&declaration.canonical)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let Some(methods) = checked_methods(source, declaration, adoption, records)? else {
                continue;
            };
            let carrier = if let Some(adapter) = &adoption.primitive_adapter {
                crate::layout_types::context_free_type(&adapter.receiver_type)?
            } else {
                incan_mir_plan_native::PlanType::Model(crate::plan_indices::plan_index(index), declaration.name.clone())
            };
            let owner = GenericLayoutType::Concrete(carrier);
            let arguments = adoption
                .arguments
                .iter()
                .map(|ty| generic_field_type(constructors, templates, ty, &[]))
                .collect::<Result<Vec<_>, _>>()?;
            let mut selected = Vec::new();
            for (name, identity, receiver) in methods {
                let body = match items.required.entry(identity) {
                    Entry::Occupied(found) => found.into_mut(),
                    Entry::Vacant(slot) => {
                        let names = bodies
                            .get(slot.key())
                            .copied()
                            .flatten()
                            .and_then(|(body, _, _)| item_names(body, Some(&declaration.canonical)))
                            .ok_or("open trait implementation has no stable checked body")?;
                        slot.insert(OpenTraitBody {
                            declaration: OpenDeclaration {
                                parameters: Vec::new(),
                                method: None,
                                source_self: OpenSelf::Adopter {
                                    owner: IncanType::Named(declaration.carrier_name()),
                                    primitive: adoption.primitive_adapter.as_ref().filter(|_| receiver).cloned(),
                                },
                            },
                            names,
                        })
                    }
                };
                selected.push((name, body.names.1.clone()));
            }
            items.traits[trait_position]
                .implementations
                .push(OpenTraitImplementation {
                    owner,
                    arguments,
                    methods: selected,
                    fields,
                });
        }
    }
    Ok(())
}

/// Bind each required accessor to the adopter field whose identity the checker proved.
fn checked_fields(
    source: &OpenSourceTrait,
    owner: &NominalDeclaration,
    adoption: &TraitAdoption,
) -> Option<Vec<String>> {
    source
        .fields
        .iter()
        .map(|field| {
            let mut selected = adoption
                .fields
                .iter()
                .filter(|binding| binding.requirement == field.canonical);
            let binding = selected.next().filter(|_| selected.next().is_none())?;
            let position = owner
                .field_identities
                .iter()
                .position(|stored| *stored == binding.implementation)?;
            Some(owner.fields.get(position)?.clone())
        })
        .collect()
}

/// Index the checker's conformance records without duplicating executable bodies.
fn implementations(modules: &[BodyIrModule]) -> BTreeMap<&CanonicalSymbolId, Vec<&TraitImplementation>> {
    let mut result = BTreeMap::<_, Vec<_>>::new();
    for record in modules.iter().flat_map(|module| &module.trait_implementations) {
        result.entry(&record.owner).or_default().push(record);
    }
    result
}

/// Admit one complete implementation. A supplied trait default stays shared by all Rust users.
fn checked_methods(
    source: &OpenSourceTrait,
    owner: &NominalDeclaration,
    adoption: &TraitAdoption,
    records: &[&TraitImplementation],
) -> Result<Option<Vec<(String, CanonicalSymbolId, bool)>>, String> {
    let mut methods = Vec::new();
    let adapter = adoption.primitive_adapter.as_ref();
    if adapter.is_some_and(|adapter| !adapter.is_well_formed_for(owner, adoption)) {
        return Err("invalid checked open primitive trait adapter".into());
    }
    for slot in &source.slots {
        let identities = records
            .iter()
            .filter(|record| record.method == slot.canonical && record.slot_arguments == adoption.arguments)
            .map(|record| (&record.implementation, record.type_arguments.is_empty()))
            .collect::<BTreeSet<_>>();
        let Some((implementation, true)) = identities.first().copied().filter(|_| identities.len() == 1) else {
            if slot.default && identities.is_empty() {
                continue;
            }
            return Ok(None);
        };
        if slot.default && *implementation == slot.canonical {
            continue;
        }
        let body = adapter
            .filter(|adapter| adapter.decode_slot == slot.canonical)
            .map_or(implementation, |adapter| &adapter.decoded_value);
        methods.push((slot.name.clone(), body.clone(), slot.receiver.is_some()));
    }
    Ok(Some(methods))
}

//! Validation of trait implementation records whose trait another module, the standard library or an SDK declares.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};

use incan_semantics_core::body_ir::{Body, BodyIrModule, LoafCallable, TraitImplementation};
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin};

use crate::nominal_frames::closed_arguments;

/// A generic owner's open slot or inherited default arguments, before concrete records are validated.
pub fn has_open_trait_arguments(implementation: &TraitImplementation) -> bool {
    let inherited: Vec<_> = implementation
        .type_arguments
        .iter()
        .map(|binding| binding.argument.clone())
        .collect();
    !closed_arguments(&implementation.slot_arguments) || !closed_arguments(&inherited)
}

/// Checked evidence that one lowering activation offers to imported and inherited trait implementations.
pub(crate) struct ProjectTraitLinks<'a> {
    modules: &'a [BodyIrModule],
    retained: &'a BodyIrModule,
    index: OnceCell<TraitIndex<'a>>,
}

impl<'a> ProjectTraitLinks<'a> {
    /// Borrow the active and previously retained module facts without indexing the local validation fast path.
    pub(crate) fn new(modules: &'a [BodyIrModule], retained: &'a BodyIrModule) -> Self {
        Self {
            modules,
            retained,
            index: OnceCell::new(),
        }
    }

    /// Build the cross-module index on the first implementation that asks for project evidence.
    fn index(&self) -> &TraitIndex<'a> {
        self.index.get_or_init(|| TraitIndex::new(self.modules, self.retained))
    }

    /// Validate one trait implementation record against the current module slice and retained joined project authority.
    pub(crate) fn validate(&self, module: &BodyIrModule, implementation: &TraitImplementation) -> Result<(), String> {
        if module.is_well_formed_trait_implementation(implementation) {
            return Ok(());
        }
        if !module.trait_arguments_are_project_owner_bound(implementation, self.modules) {
            return Err("invalid Body IR trait implementation arguments".into());
        }
        let receiver = inherited_receiver_slot(module, implementation);
        if !fills_its_slot(implementation, receiver) {
            return Err("invalid Body IR trait implementation slot filling".into());
        }
        if !retains_owner(module, &implementation.owner, self.modules) {
            return Err("invalid Body IR trait implementation owner".into());
        }
        let filled = &implementation.implementation;
        let retained_body = |identity| self.index().retains_body(identity, self.modules, receiver);
        if is_imported_slot(&implementation.method) {
            if implementation.implementation == implementation.method || retained_body(filled) {
                return Ok(());
            }
            return Err("invalid Body IR trait implementation without a retained declaration".into());
        }
        // A Rust trait has no declaring project module; the adopter's own adoption record names its slots instead.
        if adopted_rust_slot(module, implementation) {
            if retained_body(filled) {
                return Ok(());
            }
            return Err("invalid Body IR Rust trait implementation without a retained declaration".into());
        }
        if !self.index().declares_slot(&implementation.method) {
            return Err("invalid Body IR trait implementation without its declaring trait".into());
        }
        if !retained_body(filled) {
            return Err("invalid Body IR trait implementation without a retained declaration".into());
        }
        Ok(())
    }
}

/// Whether a slot belongs to a standard module or an authenticated package, by its checked provider identity.
fn is_imported_slot(slot: &CanonicalSymbolId) -> bool {
    match &slot.origin {
        SymbolOrigin::Module(path) => path.first().is_some_and(|first| first == "std"),
        SymbolOrigin::Package { .. } => true,
        _ => false,
    }
}

/// A checked class edge authorizes a concrete trait adopter to select an ancestor's receiver body.
fn inherited_receiver_slot(module: &BodyIrModule, implementation: &TraitImplementation) -> bool {
    implementation.type_arguments.is_empty()
        && module
            .nominal_declarations
            .iter()
            .filter(|declaration| declaration.canonical == implementation.owner)
            .filter_map(|declaration| declaration.class_inheritance.as_ref())
            .any(|edge| {
                edge.methods
                    .iter()
                    .any(|entry| entry.implementation == implementation.implementation)
            })
}

/// Require a method slot filled by a default or a checked receiver body, or a property filled by a matching getter.
fn fills_its_slot(implementation: &TraitImplementation, receiver: bool) -> bool {
    let slot = &implementation.method;
    let filled = &implementation.implementation;
    if slot.namespace != SymbolNamespace::Member {
        return false;
    }
    if slot.kind != SemanticSourceTargetKind::Method && slot.kind != SemanticSourceTargetKind::Property {
        return false;
    }
    if filled.kind != slot.kind {
        return false;
    }
    if filled == slot {
        return slot.kind == SemanticSourceTargetKind::Method;
    }
    if slot.kind == SemanticSourceTargetKind::Property && slot.declaration_name != filled.declaration_name {
        return false;
    }
    receiver || filled.origin == implementation.owner.origin && contains(&implementation.owner, filled)
}

/// Whether the adopter's own Rust trait adoption lists this slot; rustc checks the implementation itself.
fn adopted_rust_slot(module: &BodyIrModule, implementation: &TraitImplementation) -> bool {
    if !matches!(implementation.method.origin, SymbolOrigin::RustCrate(_)) {
        return false;
    }
    for declaration in &module.nominal_declarations {
        if declaration.canonical != implementation.owner {
            continue;
        }
        for adoption in &declaration.trait_adoptions {
            if adoption.trait_identity.origin != implementation.method.origin {
                continue;
            }
            if let Some(slots) = &adoption.methods
                && slots.contains(&implementation.method)
            {
                return true;
            }
        }
    }
    false
}

/// Whether this module retains the adopter's well-formed model, class or enum layout.
fn retains_owner(module: &BodyIrModule, owner: &CanonicalSymbolId, modules: &[BodyIrModule]) -> bool {
    module.nominal_declarations.iter().any(|declaration| {
        declaration.canonical == *owner && module.is_well_formed_nominal_declaration_in_project(declaration, modules)
    }) || module.enum_declarations.iter().any(|declaration| {
        declaration.canonical == *owner && module.is_well_formed_native_enum_declaration(declaration)
    })
}

/// Current bodies retain their originating module, so the first demand can validate direct-call authority there.
#[derive(Default)]
struct CurrentBodies<'a> {
    candidates: Vec<(&'a BodyIrModule, &'a Body)>,
    valid: OnceCell<bool>,
}

/// The activation's authorized trait origins and exact body identities, borrowing their original checked allocations.
#[derive(Default)]
struct TraitIndex<'a> {
    traits: HashMap<&'a SymbolOrigin, Vec<(usize, usize)>>,
    current: HashMap<&'a CanonicalSymbolId, CurrentBodies<'a>>,
    compiled_or_retained: HashSet<&'a CanonicalSymbolId>,
    inherited: HashSet<&'a CanonicalSymbolId>,
}

impl<'a> TraitIndex<'a> {
    /// Visit each selected body and declaration once, keeping retained and inherited authority distinct.
    fn new(modules: &'a [BodyIrModule], retained: &'a BodyIrModule) -> Self {
        let mut index = Self::default();
        for module in modules {
            for body in &module.bodies {
                if let Some(identity) = &body.canonical {
                    index
                        .current
                        .entry(identity)
                        .or_default()
                        .candidates
                        .push((module, body));
                }
            }
            for trait_ in &module.trait_declarations {
                if module
                    .declaration_id_for_canonical(
                        trait_,
                        SymbolNamespace::OrdinaryLexical,
                        SemanticSourceTargetKind::Trait,
                    )
                    .is_some()
                {
                    index
                        .traits
                        .entry(&trait_.origin)
                        .or_default()
                        .push((trait_.declaration_span.start, trait_.declaration_span.end));
                }
            }
        }
        for module in modules.iter().chain(std::iter::once(retained)) {
            index
                .compiled_or_retained
                .extend(module.loaf_callables.iter().filter_map(compiled_body));
            index.inherited.extend(
                module
                    .inherited_receiver_bodies
                    .iter()
                    .filter_map(|body| body.canonical.as_ref()),
            );
        }
        index
            .compiled_or_retained
            .extend(retained.bodies.iter().filter_map(|body| body.canonical.as_ref()));
        for trait_ in &retained.trait_declarations {
            index
                .traits
                .entry(&trait_.origin)
                .or_default()
                .push((trait_.declaration_span.start, trait_.declaration_span.end));
        }
        // ---- Containment lookup by origin and maximum end among preceding starts ----
        for ranges in index.traits.values_mut() {
            ranges.sort_unstable_by_key(|&(start, _)| start);
            let mut furthest = 0;
            for (_, end) in ranges {
                furthest = furthest.max(*end);
                *end = furthest;
            }
        }
        index
    }

    /// Confirm the selected method or getter is enclosed by a checked trait from its origin.
    fn declares_slot(&self, slot: &CanonicalSymbolId) -> bool {
        self.traits.get(&slot.origin).is_some_and(|ranges| {
            let prefix = ranges.partition_point(|&(start, _)| start <= slot.declaration_span.start);
            prefix > 0 && ranges[prefix - 1].1 >= slot.declaration_span.end
        })
    }

    /// Validate a current body once, or recognize retained evidence that does not require a project call-ID check.
    fn retains_body(&self, identity: &CanonicalSymbolId, modules: &[BodyIrModule], receiver: bool) -> bool {
        self.compiled_or_retained.contains(identity)
            || receiver && self.inherited.contains(identity)
            || self.current.get(identity).is_some_and(|bodies| {
                *bodies.valid.get_or_init(|| {
                    bodies
                        .candidates
                        .iter()
                        .any(|(module, body)| module.body_has_canonical_direct_call_id_in_project(body, modules))
                })
            })
    }
}

/// A compiled Loaf declaration must name its exact checked, unscoped method or property.
fn compiled_body(declaration: &LoafCallable) -> Option<&CanonicalSymbolId> {
    let identity = &declaration.canonical;
    (identity.namespace == SymbolNamespace::Member
        && identity.scope_discriminant.is_none()
        && matches!(
            identity.kind,
            SemanticSourceTargetKind::Method | SemanticSourceTargetKind::Property
        )
        && declaration
            .declaration_frame()
            .and_then(LoafCallable::compiled_identity)
            == Some(identity))
    .then_some(identity)
}

/// Whether the owner's declaration span encloses the member's; callers compare origins, as spans of files nest.
pub fn contains(owner: &CanonicalSymbolId, member: &CanonicalSymbolId) -> bool {
    owner.declaration_span.start <= member.declaration_span.start
        && member.declaration_span.end <= owner.declaration_span.end
}

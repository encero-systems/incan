//! Editable namespace snapshots share each checked nominal environment across its owners.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use crate::body_ir::{BodyIrModule, IdentityScope, SharedIdentities, StaticInitializer};

/// Visit visible bodies, models, enums, aliases and then decorator originals in graph scope-directory order.
/// The planner and independently published owners use this prefix of the namespace scope directory.
pub fn executable_owner_scopes(module: &mut BodyIrModule) -> impl Iterator<Item = &mut SharedIdentities> {
    module
        .bodies
        .iter_mut()
        .map(|body| &mut body.named_type_identities)
        .chain(
            module
                .nominal_declarations
                .iter_mut()
                .map(|layout| &mut layout.named_type_identities),
        )
        .chain(
            module
                .enum_declarations
                .iter_mut()
                .map(|layout| &mut layout.named_type_identities),
        )
        .chain(
            module
                .type_alias_declarations
                .iter_mut()
                .map(|alias| &mut alias.named_type_identities),
        )
        .chain(
            module
                .decorated_bindings
                .iter_mut()
                .map(|binding| &mut binding.original_body.named_type_identities),
        )
}

/// Visit every persisted scope in graph directory order. Embedded bodies follow the independently addressed owners.
pub fn visit_executable_namespace_scopes(module: &mut BodyIrModule, mut visit: impl FnMut(&mut SharedIdentities)) {
    executable_owner_scopes(module).for_each(&mut visit);
    for declaration in &mut module.nominal_declarations {
        if let Some(body) = &mut declaration.field_default_body {
            visit(&mut body.named_type_identities);
        }
        for partial in &mut declaration.method_partial_defaults {
            visit(&mut partial.frame.named_type_identities);
        }
    }
    for declaration in &mut module.static_declarations {
        if let StaticInitializer::Computed(body) = &mut declaration.initial {
            visit(&mut body.named_type_identities);
        }
    }
    for binding in &mut module.decorated_bindings {
        if let Some(body) = &mut binding.initializer {
            visit(&mut body.named_type_identities);
        }
    }
}

/// Collect first-use scope slots and give checked owners the same immutable maps that their namespace publishes.
/// Equal maps reach the resident cache through one allocation, with unchanged bindings and wire order.
pub fn executable_scope_directory(module: &mut BodyIrModule) -> (Vec<SharedIdentities>, Vec<usize>) {
    let mut directory = ScopeDirectory::default();
    let mut slots = Vec::new();
    visit_executable_namespace_scopes(module, |scope| {
        let slot = directory.add(Arc::clone(scope));
        let shared = &directory.maps[slot];
        if !Arc::ptr_eq(scope, shared) {
            *scope = Arc::clone(shared);
        }
        slots.push(slot);
    });
    (directory.maps, slots)
}

/// First-use order defines the wire slots. An address match needs no content hash or map comparison.
#[derive(Default)]
struct ScopeDirectory {
    maps: Vec<SharedIdentities>,
    by_address: HashMap<*const IdentityScope, usize>,
    by_hash: HashMap<u64, Vec<usize>>,
}

impl ScopeDirectory {
    /// Move one scope into the directory or reuse the slot of its exact equal. During encoding all scope
    /// allocations already exist, so discarded duplicate addresses cannot be reissued to new scopes.
    fn add(&mut self, scope: SharedIdentities) -> usize {
        let address = Arc::as_ptr(&scope);
        if let Some(&slot) = self.by_address.get(&address) {
            return slot;
        }
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        scope.as_ref().hash(&mut hasher);
        let candidates = self.by_hash.entry(hasher.finish()).or_default();
        let slot = if let Some(slot) = candidates.iter().copied().find(|&slot| self.maps[slot] == scope) {
            // First-use wire order must not discard a later equal owner's already encoded record.
            if let Some(record) = scope.retained_encoded_scope() {
                self.maps[slot].retain_encoded_scope(Arc::clone(record));
            }
            slot
        } else {
            let slot = self.maps.len();
            self.maps.push(scope);
            candidates.push(slot);
            slot
        };
        self.by_address.insert(address, slot);
        slot
    }
}

//! Body IR-only native ABI facts for checked standard comparison implementations.

use incan_lang::lang::stdlib::STDLIB_PRIMITIVES_LOAF;
use std::collections::BTreeSet;

use incan_lang::lang::derives::{self, DeriveId};
use incan_lang::lang::magic_methods::{self, MagicMethodId};
use incan_semantics_core::body_ir::{BodyIrModule, TraitImplementation};
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin};

/// Recognize a standard comparison slot by its checked provider identity, never an ambient method spelling.
pub(super) fn is_standard_slot(identity: &CanonicalSymbolId, name: &str) -> bool {
    if identity.kind != SemanticSourceTargetKind::Method
        || identity.namespace != SymbolNamespace::Member
        || identity.declaration_name != name
    {
        return false;
    }
    match &identity.origin {
        SymbolOrigin::Module(path) => path.iter().map(String::as_str).eq(["std", "derives", "comparison"]),
        SymbolOrigin::Package { library, module_path } => {
            library == STDLIB_PRIMITIVES_LOAF && module_path.iter().map(String::as_str).eq(["derives", "comparison"])
        }
        _ => false,
    }
}

/// Return published comparison defaults selected by the source modules' checked implementation records.
/// Native comparison bridges need the complete retained slot set, including defaults no source call names directly.
/// This grants no implementation from a matching spelling and supplies no replacement for an absent published body.
pub fn required_published_defaults(modules: &[BodyIrModule]) -> BTreeSet<CanonicalSymbolId> {
    modules
        .iter()
        .flat_map(|module| &module.trait_implementations)
        .filter(|implementation| implementation.implementation == implementation.method)
        .filter(|implementation| {
            matches!(implementation.method.origin, SymbolOrigin::Package { .. })
                && is_standard_slot(&implementation.method, &implementation.method.declaration_name)
        })
        .map(|implementation| implementation.method.clone())
        .collect()
}

/// Whether the checker selected an authored body for the standard equality slot.
pub(super) fn authored_equality(implementation: &TraitImplementation) -> bool {
    is_standard_slot(&implementation.method, magic_methods::as_str(MagicMethodId::Eq))
        && implementation.implementation != implementation.method
}

/// Whether the checker selected an authored body for any standard comparison slot. Its operand follows the same
/// inferred access as an ordinary input, so an ordering body that only reads it borrows it, as equality does.
pub(super) fn authored_comparison(implementation: &TraitImplementation) -> bool {
    let name = &implementation.method.declaration_name;
    magic_methods::comparison_from_str(name).is_some()
        && is_standard_slot(&implementation.method, name)
        && implementation.implementation != implementation.method
}

/// Record each checked equality witness on its declaring layout without altering the source callable.
/// A checked adoption in the original prefix owns its slot. An implicit operator does not replace a declared derive.
pub(super) fn retain_equality_witnesses(module: &mut BodyIrModule, declared_slots: usize) {
    for (index, implementation) in module.trait_implementations.iter().enumerate() {
        if !authored_equality(implementation) {
            continue;
        }
        if let Some(owner) = module
            .nominal_declarations
            .iter_mut()
            .find(|owner| owner.canonical == implementation.owner)
        {
            if index < declared_slots
                || !owner
                    .derives
                    .iter()
                    .filter_map(|derive| derives::from_str(derive))
                    .any(|derive| {
                        derive == DeriveId::PartialEq || derives::implied_derives(derive).contains(&DeriveId::PartialEq)
                    })
            {
                owner.comparison_equality = Some(implementation.implementation.clone());
            }
        }
    }
}

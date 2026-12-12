//! Dependency reads of settled callable storage, using the existing lowering witness path.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use incan_semantics_core::stable_identity::{StableDeclarationContext, StableDeclarationId};
use incan_semantics_core::{CanonicalSymbolId, IncanType, MUTABLE_CALLABLE_STORAGE, OWNED_CALLABLE_STORAGE};

use super::{SettledCallRead, bir};
use crate::typechecker::{StoredCallableContracts, TypeCheckInfo};

/// Exact storage identities and their settled receiver digests for a single lowering activation.
#[derive(Default)]
pub(super) struct StoredCallableReads {
    by_slot: BTreeMap<CanonicalSymbolId, String>,
    contracts: BTreeMap<String, String>,
}

impl StoredCallableReads {
    /// Index declared fields using their actual nominal owner and the complete declaring unit's checked call evidence.
    pub(super) fn index(
        &mut self,
        modules: &[bir::BodyIrModule],
        contracts: &StoredCallableContracts,
        body_keys: &HashMap<CanonicalSymbolId, String>,
    ) -> Result<(), incan_semantics_core::semantic_digest::DigestError> {
        use incan_semantics_core::semantic_digest::semantic_digest;

        let shared = semantic_digest(&false)?;
        let exclusive = semantic_digest(&true)?;
        let owned_shared = semantic_digest(&2_u8)?;
        for module in modules {
            for owner in &module.nominal_declarations {
                let Some(stable) = StableDeclarationId::from_canonical(&owner.canonical, None, None) else {
                    continue;
                };
                for (field, ty) in owner.field_identities.iter().zip(&owner.field_types) {
                    if !contains_stored_view(ty) {
                        continue;
                    }
                    let context = StableDeclarationContext {
                        owner: stable.clone(),
                        binding_ordinal: 0,
                    };
                    let Some(key) = StableDeclarationId::from_canonical(field, None, Some(context)) else {
                        continue;
                    };
                    let digest = if contracts.permits_mutation(field) {
                        &exclusive
                    } else {
                        &shared
                    };
                    self.insert(field, &key.render_compact(), digest);
                }
            }
            for body in &module.bodies {
                let Some(owner) = &body.canonical else { continue };
                if !matches!(body.return_type, IncanType::Function { .. }) && !contains_stored_view(&body.return_type) {
                    continue;
                }
                let Some(key) = body_keys.get(owner) else {
                    continue;
                };
                let digest = if contracts.returns_mutable_view(owner) {
                    &exclusive
                } else if contracts.returns_owned_view(owner) {
                    &owned_shared
                } else {
                    &shared
                };
                self.insert(owner, key, digest);
            }
        }
        Ok(())
    }

    /// Keep a storage witness distinct from the parameter contract of the same declaration.
    fn insert(&mut self, slot: &CanonicalSymbolId, stable: &str, digest: &str) {
        let key = format!("stored-callable:{stable}");
        self.by_slot.insert(slot.clone(), key.clone());
        self.contracts.insert(key, digest.to_owned());
    }

    /// Resolve a retained storage read to the current checked mode.
    pub(super) fn contract(&self, key: &str) -> Option<&str> {
        self.contracts.get(key).map(String::as_str)
    }

    /// Record field-layout readers and each actual checked body reading a stored callable's ABI.
    pub(super) fn reads(&self, module: &bir::BodyIrModule, info: &TypeCheckInfo) -> BTreeSet<SettledCallRead> {
        let mut reads = BTreeSet::new();
        if self.by_slot.is_empty() {
            return reads;
        }
        for owner in &module.nominal_declarations {
            let reader = format!("layout:{}", owner.canonical.render_compact());
            for field in &owner.field_identities {
                if let Some(read) = self.read(&reader, field) {
                    reads.insert(read);
                }
            }
        }
        let mut bodies = module.bodies.iter().collect::<Vec<_>>();
        bodies.sort_unstable_by_key(|body| (body.span.start, std::cmp::Reverse(body.span.end)));
        for (span, slot) in info.stored_callable_layout_reads() {
            if !self.by_slot.contains_key(slot) {
                continue;
            }
            let upper = bodies.partition_point(|body| body.span.start <= span.start);
            if let Some(body) = bodies[..upper].iter().rev().find(|body| span.end <= body.span.end)
                && let Some(read) = self.read(body.direct_call_id.path(), slot)
            {
                reads.insert(read);
            }
        }
        reads
    }

    /// Witness a single checked ABI read. Unrelated references contribute no additional graph reads.
    fn read(&self, reader: &str, slot: &CanonicalSymbolId) -> Option<SettledCallRead> {
        let target = self.by_slot.get(slot)?;
        let digest = self.contract(target)?;
        Some(SettledCallRead {
            reader: reader.to_owned(),
            target: target.clone(),
            digest: digest.to_owned(),
        })
    }
}

/// Read the storage marker through structural collection arguments.
fn contains_stored_view(ty: &IncanType) -> bool {
    match ty {
        IncanType::Generic { base, args } => {
            matches!(base.as_str(), OWNED_CALLABLE_STORAGE | MUTABLE_CALLABLE_STORAGE)
                || args.iter().any(contains_stored_view)
        }
        _ => false,
    }
}

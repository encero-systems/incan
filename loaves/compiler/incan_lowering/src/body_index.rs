//! Program-local positions of bodies selected by complete checker identity.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::{Body, BodyIrModule};
use incan_semantics_core::stable_identity::StableDeclarationId;

use crate::classes::body_module_identity;

/// Shared immutable candidate positions across ordinary, instantiated, and lifted frames; duplicates keep source
/// order.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct BodyIndex {
    #[serde(with = "crate::receipt_fields")]
    pub entries: Arc<BTreeMap<CanonicalSymbolId, Vec<usize>>>,
    pub count: usize,
    #[serde(with = "crate::receipt_fields")]
    modules: Arc<BTreeMap<String, Vec<usize>>>,
    #[serde(with = "crate::receipt_fields::maybe_shared")]
    unavailable_owner: Option<Arc<str>>,
    #[serde(skip)]
    templates: Arc<OnceLock<BTreeMap<String, Vec<usize>>>>,
}

impl BodyIndex {
    /// Borrow checked candidates in body table order, leaving ambiguity and receiver admission to the caller.
    pub fn positions(&self, identity: &CanonicalSymbolId) -> &[usize] {
        self.entries.get(identity).map_or(&[], Vec::as_slice)
    }

    /// Only the selected identity's positions, leaving ambiguity and receiver admission to each caller.
    pub fn candidates(&self, identity: &CanonicalSymbolId) -> Vec<usize> {
        self.positions(identity).to_vec()
    }

    /// A position only when exactly one body carries the complete checker identity.
    pub fn unique(&self, identity: &CanonicalSymbolId) -> Option<usize> {
        match self.entries.get(identity) {
            Some(indices) if indices.len() == 1 => Some(indices[0]),
            _ => None,
        }
    }

    /// Borrow the authored frame positions by declaring module, keeping the first invalid owner's refusal.
    pub(crate) fn modules(&self) -> Result<&BTreeMap<String, Vec<usize>>, String> {
        if let Some(reason) = &self.unavailable_owner {
            return Err(reason.to_string());
        }
        Ok(&self.modules)
    }

    /// Bind one appended frame to both its callable and declaring module in body table order.
    fn add(&mut self, position: usize, body: &Body) {
        if let Some(identity) = &body.canonical {
            Arc::make_mut(&mut self.entries)
                .entry(identity.clone())
                .or_default()
                .push(position);
        }
        match body_module_identity(body) {
            Ok(owner) => Arc::make_mut(&mut self.modules)
                .entry(owner)
                .or_default()
                .push(position),
            Err(reason) => {
                self.unavailable_owner.get_or_insert_with(|| Arc::from(reason));
            }
        }
    }

    /// Limit a retained generic request to the current declaration's overload group.
    ///
    /// The stable names omit source positions. Signature comparison still uses the checked candidate bodies.
    pub(crate) fn templates(&self, name: &str) -> &[usize] {
        let names = self.templates.get_or_init(|| {
            let mut names = BTreeMap::<String, Vec<usize>>::new();
            for (identity, positions) in self.entries.iter() {
                if let Some(stable) = StableDeclarationId::from_canonical(identity, None, None) {
                    names.entry(stable.render_compact()).or_default().extend(positions);
                }
            }
            names
        });
        names.get(name).map_or(&[], Vec::as_slice)
    }
}

/// Read bodies by reference once after specialization, keeping canonical keys without copying statements.
pub fn body_index(module: &BodyIrModule) -> BodyIndex {
    let mut index = BodyIndex::default();
    for (position, body) in module.bodies.iter().enumerate() {
        index.add(position, body);
    }
    index.count = module.bodies.len();
    index
}

/// Index bodies appended since the retained context generation without revisiting earlier executable frames.
pub fn extend_body_index(index: &mut BodyIndex, module: &BodyIrModule) -> Result<(), String> {
    if index.count > module.bodies.len() {
        return Err("invalid Body IR body index generation".into());
    }
    if index.count < module.bodies.len() {
        index.templates = Arc::default();
    }
    for position in index.count..module.bodies.len() {
        index.add(position, &module.bodies[position]);
    }
    index.count = module.bodies.len();
    Ok(())
}

/// An empty lookup for synthetic external-only frames that cannot select source bodies.
pub fn empty_body_index() -> BodyIndex {
    BodyIndex::default()
}

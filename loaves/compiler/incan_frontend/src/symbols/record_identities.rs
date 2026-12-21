//! Stable checker record lookups over the symbol table's current canonical assignments.

use std::collections::{BTreeSet, HashMap};

use incan_semantics_core::stable_identity::StableDeclarationId;

use super::{
    CanonicalSymbolId, FunctionInfo, SemanticSourceTargetKind, Span, Symbol, SymbolId, SymbolKind, SymbolOrigin,
    SymbolTable,
};

/// Stable lexical keys and parameter declaration sites carry handles into the table's canonical identity arena.
#[derive(Debug, Default)]
pub(super) struct RecordIdentities {
    declarations: HashMap<String, BTreeSet<SymbolId>>,
    parameters: HashMap<Span, BTreeSet<SymbolId>>,
    /// Exact canonical owners for members selected through the current nominal payload.
    member_owners: HashMap<CanonicalSymbolId, BTreeSet<SymbolId>>,
}

/// Add or remove one arena handle, retaining only inhabited keys and keeping canonical arena order.
fn update<K: std::hash::Hash + Eq>(index: &mut HashMap<K, BTreeSet<SymbolId>>, key: K, id: SymbolId, insert: bool) {
    if insert {
        index.entry(key).or_default().insert(id);
    } else if let std::collections::hash_map::Entry::Occupied(mut entry) = index.entry(key) {
        entry.get_mut().remove(&id);
        if entry.get().is_empty() {
            entry.remove();
        }
    }
}

impl RecordIdentities {
    /// Update the relevant directory from the exact identity attached to an arena slot.
    fn update(&mut self, identity: &CanonicalSymbolId, id: SymbolId, insert: bool) {
        if identity.kind == SemanticSourceTargetKind::Parameter {
            update(&mut self.parameters, identity.declaration_span, id, insert);
        }
        if matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
            && matches!(
                identity.kind,
                SemanticSourceTargetKind::Class
                    | SemanticSourceTargetKind::Model
                    | SemanticSourceTargetKind::Newtype
                    | SemanticSourceTargetKind::Rusttype
                    | SemanticSourceTargetKind::Enum
                    | SemanticSourceTargetKind::Trait
            )
        {
            update(&mut self.member_owners, identity.clone(), id, insert);
        }
        if let Some(stable) = StableDeclarationId::from_canonical(identity, None, None) {
            update(&mut self.declarations, stable.render_compact(), id, insert);
        }
    }
}

impl SymbolTable {
    /// Assign or clear an identity at its existing arena slot and keep stable checker record lookups in sync.
    pub(super) fn set_identity(&mut self, id: SymbolId, identity: Option<CanonicalSymbolId>) {
        self.remove_identity(id);
        if let Some(identity) = identity {
            self.record_identities.update(&identity, id, true);
            self.identities.insert(id, identity);
        }
    }

    /// Move the identity out of its arena slot and remove every directory handle for that assignment.
    pub(super) fn remove_identity(&mut self, id: SymbolId) -> Option<CanonicalSymbolId> {
        let identity = self.identities.remove(&id)?;
        self.record_identities.update(&identity, id, false);
        Some(identity)
    }

    /// Find a parameter's earliest checked activation at this exact declaration site and origin.
    pub(crate) fn record_parameter(&self, span: Span, origin: &SymbolOrigin) -> Option<&CanonicalSymbolId> {
        self.record_identities
            .parameters
            .get(&span)?
            .iter()
            .filter_map(|id| self.identity_of(*id))
            .find(|identity| &identity.origin == origin)
    }

    /// Read only the arena handles that can carry the requested stable declaration or nominal member owner.
    pub(crate) fn record_symbols<'a>(
        &'a self,
        key: &str,
    ) -> impl DoubleEndedIterator<Item = (&'a CanonicalSymbolId, &'a Symbol)> {
        self.record_identities
            .declarations
            .get(key)
            .into_iter()
            .flatten()
            .filter_map(|id| Some((self.identity_of(*id)?, self.get(*id)?)))
    }

    /// Read the checked signature of one function from the symbol that carries its exact identity.
    pub(crate) fn record_function(&self, function: &CanonicalSymbolId) -> Option<&FunctionInfo> {
        let key = StableDeclarationId::from_canonical(function, None, None)?.render_compact();
        self.record_symbols(&key)
            .filter(|(identity, _)| *identity == function)
            .find_map(|(_, symbol)| match &symbol.kind {
                SymbolKind::Function(info) => Some(info),
                _ => None,
            })
    }

    /// Look up the indexed providers of one member owner, borrowing their current payloads from the arena.
    pub(crate) fn record_member_owners(&self, owner: &CanonicalSymbolId) -> impl Iterator<Item = &Symbol> {
        self.record_identities
            .member_owners
            .get(owner)
            .into_iter()
            .flatten()
            .filter_map(|id| self.get(*id))
    }

    /// Bind an admitted normal lexical declaration, preserving the last-registration rule for duplicate keys.
    pub(crate) fn record_declaration(&self, key: &str) -> Option<&CanonicalSymbolId> {
        self.record_symbols(key)
            .rev()
            .map(|(identity, _)| identity)
            .find(|identity| !matches!(identity.origin, SymbolOrigin::RustCrate(_)))
    }

    /// Bind a Rust import only when every registered handle with its key agrees on the exact canonical identity.
    pub(crate) fn record_rust_read(&self, key: &str) -> Option<&CanonicalSymbolId> {
        let mut candidates = self
            .record_symbols(key)
            .map(|(identity, _)| identity)
            .filter(|identity| {
                identity.kind == SemanticSourceTargetKind::RustItem
                    && matches!(identity.origin, SymbolOrigin::RustCrate(_))
            });
        let first = candidates.next()?;
        candidates.all(|candidate| candidate == first).then_some(first)
    }
    /// Bind a module-owned nominal or an exact Rust item as a record type handle.
    pub(crate) fn record_type(&self, key: &str, origin: &SymbolOrigin) -> Option<&CanonicalSymbolId> {
        self.record_symbols(key)
            .rev()
            .map(|(identity, _)| identity)
            .find(|identity| {
                (&identity.origin == origin
                    && matches!(
                        identity.kind,
                        SemanticSourceTargetKind::Model
                            | SemanticSourceTargetKind::Class
                            | SemanticSourceTargetKind::Newtype
                            | SemanticSourceTargetKind::Rusttype
                            | SemanticSourceTargetKind::Enum
                            | SemanticSourceTargetKind::TypeAlias
                            | SemanticSourceTargetKind::Trait
                    ))
                    || (identity.kind == SemanticSourceTargetKind::RustItem
                        && matches!(identity.origin, SymbolOrigin::RustCrate(_)))
            })
    }
}

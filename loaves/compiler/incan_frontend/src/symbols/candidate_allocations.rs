//! Reversible lexical arena allocations made by a contextual call candidate.

use std::collections::HashMap;

use super::{
    BindingKey, CanonicalSymbolId, InventoryRevision, Scope, Symbol, SymbolBindingCollision, SymbolId, SymbolTable,
};

/// Candidate-created scopes and their arena slots. Their indices are relative to the unchanged enclosing arena.
pub(crate) struct CandidateAllocations {
    scopes: Vec<Scope>,
    symbols: Vec<Symbol>,
    metadata: Vec<CandidateSymbol>,
    writes: HashMap<SymbolId, Symbol>,
    collisions: Vec<SymbolBindingCollision>,
    nominal_revision: InventoryRevision,
}

struct CandidateSymbol {
    identity: Option<CanonicalSymbolId>,
    refinement: Option<SymbolId>,
    import: bool,
    import_path: Option<Vec<String>>,
    dependency_interface: bool,
    binding_key: Option<BindingKey>,
}

/// The lexical positions a direct check must restore before another candidate can use the same arena.
pub(crate) struct CandidateAllocationMark {
    scope_start: usize,
    symbol_start: usize,
    collision_start: usize,
    enclosing_scope: usize,
    enclosing_writes: Option<CandidateSymbolWrites>,
    nominal_revision: InventoryRevision,
}

/// The old values of preexisting symbols refined by one candidate, keyed by their exact arena positions.
#[derive(Debug)]
pub(super) struct CandidateSymbolWrites {
    symbol_start: usize,
    previous: HashMap<SymbolId, Symbol>,
}

impl SymbolTable {
    /// Mark the arena suffix a trial's transient lexical scopes own.
    pub(crate) fn mark_candidate_allocations(&mut self) -> CandidateAllocationMark {
        let symbol_start = self.symbols.len();
        let enclosing_writes = self.candidate_symbol_writes.replace(CandidateSymbolWrites {
            symbol_start,
            previous: HashMap::new(),
        });
        CandidateAllocationMark {
            scope_start: self.scopes.len(),
            symbol_start,
            enclosing_writes,
            collision_start: self.binding_collisions.len(),
            enclosing_scope: self.current_scope,
            nominal_revision: self.nominal_revision.clone(),
        }
    }

    /// Revert a symbol refinement if the candidate is discarded. Newly allocated symbols move out with the arena.
    pub(super) fn note_candidate_symbol_write(&mut self, id: SymbolId) {
        if let Some(writes) = &mut self.candidate_symbol_writes
            && id < writes.symbol_start
            && let Some(symbol) = self.symbols.get(id)
        {
            writes.previous.entry(id).or_insert_with(|| symbol.clone());
        }
    }

    /// Detach the trial scopes and reestablish the enclosing identity indexes. No preexisting scope is copied.
    pub(crate) fn detach_candidate_allocations(&mut self, mark: CandidateAllocationMark) -> CandidateAllocations {
        debug_assert_eq!(self.current_scope, mark.enclosing_scope);
        let scopes = self.scopes.split_off(mark.scope_start);
        let symbols = self.take_symbols_from(mark.symbol_start);
        debug_assert!(symbols.iter().all(|symbol| symbol.scope >= mark.scope_start));
        let metadata = (mark.symbol_start..mark.symbol_start + symbols.len())
            .map(|id| CandidateSymbol {
                identity: self.remove_identity(id),
                refinement: self.refinement_origins.remove(&id),
                import: self.import_bindings.remove(&id),
                import_path: self.import_binding_paths.remove(&id),
                dependency_interface: self.dependency_interface_symbol_ids.remove(&id),
                binding_key: self.binding_keys.remove(&id),
            })
            .collect();
        let writes = std::mem::replace(&mut self.candidate_symbol_writes, mark.enclosing_writes)
            .into_iter()
            .flat_map(|writes| writes.previous)
            .map(|(id, previous)| (id, std::mem::replace(&mut self.symbols[id], previous)))
            .collect();
        CandidateAllocations {
            scopes,
            writes,
            symbols,
            metadata,
            collisions: self.binding_collisions.split_off(mark.collision_start),
            nominal_revision: std::mem::replace(&mut self.nominal_revision, mark.nominal_revision),
        }
    }

    /// Reinstate the winning scopes at the exact positions their checked references name.
    pub(crate) fn publish_candidate_allocations(&mut self, candidate: CandidateAllocations) {
        let start = self.symbols.len();
        self.scopes.extend(candidate.scopes);
        for symbol in candidate.symbols {
            self.push_symbol(symbol);
        }
        self.binding_collisions.extend(candidate.collisions);
        for (id, symbol) in candidate.writes {
            self.note_candidate_symbol_write(id);
            self.invalidate_nominal_symbol(id);
            self.symbols[id] = symbol;
        }
        self.nominal_revision = candidate.nominal_revision;
        for (offset, metadata) in candidate.metadata.into_iter().enumerate() {
            let id = start + offset;
            self.set_identity(id, metadata.identity);
            self.refinement_origins
                .extend(metadata.refinement.map(|value| (id, value)));
            self.import_binding_paths
                .extend(metadata.import_path.map(|value| (id, value)));
            self.binding_keys.extend(metadata.binding_key.map(|value| (id, value)));
            self.import_bindings.extend(metadata.import.then_some(id));
            self.dependency_interface_symbol_ids
                .extend(metadata.dependency_interface.then_some(id));
        }
    }
}

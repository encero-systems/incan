//! Scoped checker writes for contextual overload argument trials.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::Hash;

use crate::diagnostics::CompileError;
use crate::loaf_index::{DemandTrial, TrialDemands};
use crate::symbols::{CandidateAllocationMark, CandidateAllocations};

use super::{TypeChecker, body_check::BodyLocal, comprehension_sources::ComprehensionSources};

/// A call candidate has one lexical arena suffix and one artifact writer. Earlier body output is held by the frame
/// while declaration facts and the current callable's lexical inputs remain readable.
pub(super) struct CandidateFrame {
    enclosing_edits: Option<CandidateEdits>,
    comprehension_sources: ComprehensionSources,
    symbols: CandidateAllocationMark,
    demands: DemandTrial,
    collection_length: Option<usize>,
    dictionary_order: usize,
    mutation_order: usize,
}

/// Tentative writes held while the selector compares candidate ranks.
pub(super) struct CandidateOutput {
    local: BodyLocal,
    edits: CandidateEdits,
    comprehension_sources: ComprehensionSources,
    symbols: CandidateAllocations,
    demands: Option<TrialDemands>,
    collection_supplies: Vec<super::stored_callables::CollectionSupply>,
    dictionary_order: usize,
    mutation_order: usize,
    pub(super) warnings: Vec<CompileError>,
}

/// A write into a live input map retains the displaced value. Applying the undo yields the corresponding redo.
struct CandidateEdit(Box<dyn FnOnce(&mut TypeChecker) -> CandidateEdit + Send>);

/// Only a contextual candidate installs an edit writer.
#[derive(Default)]
pub(super) struct CandidateEdits(Vec<CandidateEdit>);

impl CandidateEdits {
    /// Record one write when the binding's key is already borrowed from another live table.
    pub(super) fn restore_map_entry<Key, Value, Map>(
        &mut self,
        map: fn(&mut TypeChecker) -> &mut Map,
        key: &Key,
        previous: Option<&Value>,
    ) where
        Key: Clone + Send + 'static,
        Value: Clone + Send + 'static,
        Map: CandidateMap<Key, Value> + 'static,
    {
        self.0.push(map_edit(map, key.clone(), previous.cloned()));
    }

    /// Preserve membership when the value supplying the key is borrowed from another live input.
    pub(super) fn restore_set_entry<Key>(
        &mut self,
        set: fn(&mut TypeChecker) -> &mut HashSet<Key>,
        key: &Key,
        present: bool,
    ) where
        Key: Clone + Eq + Hash + Send + 'static,
    {
        self.0.push(set_edit(set, key.clone(), present));
    }

    /// Apply changes in reverse order. Inverting the resulting list restores the same sequence of writes.
    fn invert(self, checker: &mut TypeChecker) -> Self {
        Self(self.0.into_iter().rev().map(|edit| (edit.0)(checker)).collect())
    }
}

impl CandidateFrame {
    /// Give argument checking a fresh artifact sink and keep the enclosing writer for restoration.
    pub(super) fn enter(checker: &mut TypeChecker) -> Self {
        let mut enclosing = BodyLocal::take(checker);
        enclosing.install_shared_inputs(checker);
        enclosing.lend_candidate_mutation(checker);
        enclosing.swap_candidate_expression_inputs(checker);
        checker.candidate_inputs.push(enclosing);
        Self {
            enclosing_edits: checker.candidate_edits.replace(CandidateEdits::default()),
            comprehension_sources: checker.enter_comprehension_source_scope(),
            symbols: checker.symbols.mark_candidate_allocations(),
            demands: checker.loaves.begin_candidate_demands(),
            collection_length: checker
                .stored_collection
                .as_ref()
                .map(|collection| collection.supplies.len()),
            dictionary_order: checker.check_work.dictionary_lookups,
            mutation_order: checker.check_work.mutation_arguments,
        }
    }

    /// Restore the preceding candidate's input view and return only the writes that happened here.
    pub(super) fn finish(self, checker: &mut TypeChecker, warnings: Vec<CompileError>) -> CandidateOutput {
        let edits = checker.candidate_edits.take().unwrap_or_default().invert(checker);
        checker.candidate_edits = self.enclosing_edits;
        let mut local = BodyLocal::take(checker);
        let mut enclosing = checker.candidate_inputs.pop().unwrap_or_default();
        local.swap_expression_inputs(&mut enclosing);
        local.restore_shared_inputs(&mut enclosing);
        local.restore_candidate_mutation(&mut enclosing);
        enclosing.install(checker);
        CandidateOutput {
            local,
            edits,
            comprehension_sources: std::mem::replace(&mut checker.comprehension_sources, self.comprehension_sources),
            symbols: checker.symbols.detach_candidate_allocations(self.symbols),
            demands: self.demands.finish(),
            collection_supplies: checker
                .stored_collection
                .as_mut()
                .zip(self.collection_length)
                .map_or_else(Vec::new, |(collection, length)| collection.supplies.split_off(length)),
            dictionary_order: std::mem::replace(&mut checker.check_work.dictionary_lookups, self.dictionary_order),
            mutation_order: std::mem::replace(&mut checker.check_work.mutation_arguments, self.mutation_order),
            warnings,
        }
    }
}

impl CandidateOutput {
    /// Publish at the same arena base the successful candidate observed. An outer trial owns any replayed edits.
    pub(super) fn publish(self, checker: &mut TypeChecker) {
        let mut enclosing = checker.candidate_edits.take();
        let edits = self.edits.invert(checker);
        if let Some(enclosing) = &mut enclosing {
            enclosing.0.extend(edits.0);
        }
        checker.candidate_edits = enclosing;
        checker.symbols.publish_candidate_allocations(self.symbols);
        self.local.append_candidate(checker);
        checker
            .comprehension_sources
            .append_candidate(self.comprehension_sources);
        if let Some(collection) = &mut checker.stored_collection {
            collection.supplies.extend(self.collection_supplies);
        }
        checker.check_work.dictionary_lookups = self.dictionary_order;
        checker.check_work.mutation_arguments = self.mutation_order;
        checker.warnings.extend(self.warnings);
        if let Some(demands) = self.demands {
            checker.loaves.publish_candidate_demands(demands);
        }
    }
}

/// A mutable checked lookup table whose unchanged entries remain accessible while the candidate writes.
pub(super) trait CandidateMap<Key, Value> {
    /// Borrow the current value at the exact touched key.
    fn lookup(&self, key: &Key) -> Option<&Value>;

    /// Put back the previous value or remove the newly introduced slot, returning what the trial left there.
    fn replace(&mut self, key: Key, value: Option<Value>) -> Option<Value>;
}

impl<Key: Eq + Hash, Value> CandidateMap<Key, Value> for HashMap<Key, Value> {
    /// Borrow the prior input without copying other entries.
    fn lookup(&self, key: &Key) -> Option<&Value> {
        self.get(key)
    }

    /// Transfer the exact displaced entry for the inverse operation.
    fn replace(&mut self, key: Key, value: Option<Value>) -> Option<Value> {
        match value {
            Some(value) => self.insert(key, value),
            None => self.remove(&key),
        }
    }
}

impl<Key: Ord, Value> CandidateMap<Key, Value> for BTreeMap<Key, Value> {
    /// Borrow the prior input without copying other entries.
    fn lookup(&self, key: &Key) -> Option<&Value> {
        self.get(key)
    }

    /// Transfer the exact displaced entry for the inverse operation.
    fn replace(&mut self, key: Key, value: Option<Value>) -> Option<Value> {
        match value {
            Some(value) => self.insert(key, value),
            None => self.remove(&key),
        }
    }
}

/// Reverse a single table update, using the value still owned by the active writer as the next inverse.
fn map_edit<Key, Value, Map>(map: fn(&mut TypeChecker) -> &mut Map, key: Key, value: Option<Value>) -> CandidateEdit
where
    Key: Clone + Send + 'static,
    Value: Send + 'static,
    Map: CandidateMap<Key, Value> + 'static,
{
    CandidateEdit(Box::new(move |checker| {
        let current = map(checker).replace(key.clone(), value);
        map_edit(map, key, current)
    }))
}

/// Restore membership in one mutable flag set, remembering the previous membership for replay.
fn set_edit<Key>(set: fn(&mut TypeChecker) -> &mut HashSet<Key>, key: Key, present: bool) -> CandidateEdit
where
    Key: Clone + Hash + Eq + Send + 'static,
{
    CandidateEdit(Box::new(move |checker| {
        let current = if present {
            !set(checker).insert(key.clone())
        } else {
            set(checker).remove(&key)
        };
        set_edit(set, key, current)
    }))
}

/// Undo one append or removal at its exact index in a caller-owned table.
fn vector_edit<Value>(
    vector: fn(&mut TypeChecker) -> &mut Vec<Value>,
    index: usize,
    restore: Option<Value>,
) -> CandidateEdit
where
    Value: Send + 'static,
{
    CandidateEdit(Box::new(move |checker| {
        let inverse = match restore {
            Some(value) => {
                vector(checker).insert(index, value);
                None
            }
            None => Some(vector(checker).remove(index)),
        };
        vector_edit(vector, index, inverse)
    }))
}

/// Invert an update to an already retained indexed value.
fn indexed_edit<Value>(vector: fn(&mut TypeChecker) -> &mut Vec<Value>, index: usize, restore: Value) -> CandidateEdit
where
    Value: Send + 'static,
{
    CandidateEdit(Box::new(move |checker| {
        let current = std::mem::replace(&mut vector(checker)[index], restore);
        indexed_edit(vector, index, current)
    }))
}

impl TypeChecker {
    /// Preserve the old value of a checker input a candidate may modify or consume.
    pub(super) fn candidate_map_write<Key, Value, Map, Q>(&mut self, map: fn(&mut Self) -> &mut Map, key: &Q)
    where
        Q: ToOwned<Owned = Key> + ?Sized,
        Key: Clone + Send + 'static,
        Value: Clone + Send + 'static,
        Map: CandidateMap<Key, Value> + 'static,
    {
        if let Some(mut edits) = self.candidate_edits.take() {
            let key = key.to_owned();
            let previous = map(self).lookup(&key).cloned();
            edits.0.push(map_edit(map, key, previous));
            self.candidate_edits = Some(edits);
        }
    }

    /// Preserve a selected change to an earlier open-call parameter group.
    pub(super) fn candidate_index_write<Value>(&mut self, vector: fn(&mut Self) -> &mut Vec<Value>, index: usize)
    where
        Value: Clone + Send + 'static,
    {
        if let Some(mut edits) = self.candidate_edits.take() {
            edits.0.push(indexed_edit(vector, index, vector(self)[index].clone()));
            self.candidate_edits = Some(edits);
        }
    }

    /// Keep a move into a caller-owned ordered table reversible when this expression is selected as a trial.
    pub(super) fn push_candidate_value<Value>(&mut self, vector: fn(&mut Self) -> &mut Vec<Value>, value: Value)
    where
        Value: Send + 'static,
    {
        let values = vector(self);
        let index = values.len();
        values.push(value);
        if let Some(edits) = &mut self.candidate_edits {
            edits.0.push(vector_edit(vector, index, None));
        }
    }

    /// Allow a candidate to refine an enclosing pending binding, and put the binding back if the trial loses.
    pub(super) fn remove_candidate_value<Value>(
        &mut self,
        vector: fn(&mut Self) -> &mut Vec<Value>,
        index: usize,
    ) -> Value
    where
        Value: Clone + Send + 'static,
    {
        let removed = vector(self).remove(index);
        if let Some(edits) = &mut self.candidate_edits {
            edits.0.push(vector_edit(vector, index, Some(removed.clone())));
        }
        removed
    }

    /// Preserve a candidate-local membership change in a checker input set.
    pub(super) fn candidate_set_write<Key>(&mut self, set: fn(&mut Self) -> &mut HashSet<Key>, key: &Key)
    where
        Key: Clone + Hash + Eq + Send + 'static,
    {
        if let Some(mut edits) = self.candidate_edits.take() {
            let previous = set(self).contains(key);
            edits.0.push(set_edit(set, key.clone(), previous));
            self.candidate_edits = Some(edits);
        }
    }
}

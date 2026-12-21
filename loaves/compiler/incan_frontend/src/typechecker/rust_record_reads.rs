//! Rust lookup witnesses owned by a declaration or statement activation.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::{TypeChecker, canonical_nodes::NodeBindingError};
use crate::loaf_index::{RustLookupCapture, RustLookupWitness};
use crate::rust_abi_cache::NativeDeclaration;

/// One selected path. Named declarations retain definition and alias keys, while synthetic and older facts
/// identify the lookup slot alone.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Selection {
    Absent,
    Projection,
    Declaration {
        kind: String,
        identity: String,
        alias: String,
    },
}

/// The distinct Rust lookups of one activation, indexed by the exact selector even when the lookup missed.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct RustRecordReads(BTreeMap<String, Selection>);

/// One memoized semantic answer and the Rust reads its producer used.
pub(super) struct RustReadMemo<T> {
    answer: T,
    reads: RustRecordReads,
    candidate_witnesses: Option<RustLookupCapture>,
    admitted: bool,
}

impl<T: Clone> RustReadMemo<T> {
    /// Reattach the producer's observations to the consuming owner, without resolving them again.
    pub(super) fn read(&self, checker: &TypeChecker) -> T {
        checker
            .native_queries
            .rust_record_reads
            .borrow_mut()
            .borrow_reads(&self.reads);
        if let Some(witnesses) = &self.candidate_witnesses {
            checker.loaves.replay_candidate_witnesses(witnesses);
        }
        self.answer.clone()
    }

    /// Keep a projection only when no candidate demand refused while producing it.
    pub(super) fn admitted(&self) -> bool {
        self.admitted
    }

    /// Whether this proof reached a native owner's storage selector that the selected facts do not supply.
    pub(super) fn lacks_thread_safety_record(&self) -> bool {
        self.reads.0.iter().any(|(path, selection)| {
            *selection == Selection::Absent && incan_lang::interop::metadata::rust_thread_safety_owner(path).is_some()
        })
    }

    /// Retain the answer beside its evidence. The active owner receives the same evidence on the miss.
    pub(super) fn capture(checker: &TypeChecker, evaluate: impl FnOnce() -> T) -> (T, Self) {
        let mut enclosing = checker.native_queries.rust_record_reads.take();
        let answer = evaluate();
        let reads = checker.native_queries.rust_record_reads.take();
        enclosing.borrow_reads(&reads);
        checker.native_queries.rust_record_reads.replace(enclosing);
        let in_trial = checker.candidate_edits.is_some();
        let admitted = !in_trial || !checker.loaves.candidate_rust_read_refused();
        let candidate_witnesses = if in_trial && admitted {
            checker
                .loaves
                .retain_candidate_witnesses(reads.0.keys().map(String::as_str))
        } else {
            None
        };
        let memo = Self {
            answer: answer.clone(),
            reads,
            candidate_witnesses,
            admitted,
        };
        (answer, memo)
    }

    /// Keep a projection of the answer while transferring all of its evidence to the same memo entry.
    pub(super) fn map<U>(self, project: impl FnOnce(T) -> U) -> RustReadMemo<U> {
        RustReadMemo {
            answer: project(self.answer),
            reads: self.reads,
            candidate_witnesses: self.candidate_witnesses,
            admitted: self.admitted,
        }
    }
}

impl RustRecordReads {
    /// Restrict an independent cold baseline to the selectors that owner records publish for replay.
    pub(super) fn retain_replayable(&mut self) {
        self.0
            .retain(|path, _| !incan_lang::interop::metadata::rust_lookup_is_frozen(path));
    }

    /// Retain the winning declaration keys from the same lookup that supplied the checker projection.
    pub(super) fn observe(
        &mut self,
        path: &str,
        found: bool,
        declaration: Option<&NativeDeclaration>,
        witness: Option<&RustLookupWitness>,
    ) {
        if self.0.contains_key(path) {
            return;
        }
        let declaration =
            declaration.filter(|_| incan_lang::interop::metadata::rust_thread_safety_owner(path).is_none());
        let selection = match declaration {
            Some(declaration) => {
                let identity = witness
                    .and_then(|witness| witness.identity.as_ref())
                    .unwrap_or(&declaration.definition.identity);
                let alias = match witness {
                    Some(witness) => witness.alias.as_ref(),
                    None => declaration.alias.as_ref().map(|alias| &alias.identity),
                };
                Selection::Declaration {
                    kind: declaration.definition.kind.name().to_owned(),
                    identity: identity.clone(),
                    alias: alias.cloned().unwrap_or_default(),
                }
            }
            None if found => Selection::Projection,
            None => Selection::Absent,
        };
        self.0.insert(path.to_owned(), selection);
    }

    /// Join an owner's earlier and later work when its continuation completes.
    pub(super) fn extend(&mut self, other: Self) {
        self.0.extend(other.0);
    }

    /// Merge only the slots the consuming owner has not already read.
    fn borrow_reads(&mut self, other: &Self) {
        for (path, selection) in &other.0 {
            if !self.0.contains_key(path) {
                self.0.insert(path.clone(), selection.clone());
            }
        }
    }

    /// Keep only lookups whose authority can change independently of the compiler generation.
    /// Frozen reads can inform active proofs and their memos until the owner finishes.
    pub(super) fn retain_mutable(&mut self) {
        self.0
            .retain(|path, _| !incan_lang::interop::metadata::rust_lookup_is_frozen(path));
    }

    /// Publish path selection and declaration identities with the owner, separately from its checked call facts.
    pub(super) fn project(&self, fields: &mut Vec<Vec<String>>) {
        for (path, read) in &self.0 {
            if incan_lang::interop::metadata::rust_lookup_is_frozen(path) {
                continue;
            }
            let mut row = vec!["native-read".into(), String::new(), path.clone()];
            match read {
                Selection::Absent => row.push("absent".into()),
                Selection::Projection => row.push("projection".into()),
                Selection::Declaration { kind, identity, alias } => {
                    row.extend(["declaration".into(), kind.clone(), identity.clone(), alias.clone()]);
                }
            }
            fields.push(row);
        }
    }

    /// Carry prior lookup evidence through restoration without consulting any unselected native record.
    pub(super) fn restore(&mut self, row: &[String]) -> Result<(), NodeBindingError> {
        let [_, node, path, values @ ..] = row else {
            return Err(NodeBindingError::InvalidField("native-read width".into()));
        };
        if !node.is_empty() || path.is_empty() {
            return Err(NodeBindingError::InvalidField("native-read selector".into()));
        }
        let selection = match values {
            [outcome] if outcome == "absent" => Selection::Absent,
            [outcome] if outcome == "projection" => Selection::Projection,
            [outcome, kind, identity, alias]
                if outcome == "declaration" && !kind.is_empty() && !identity.is_empty() =>
            {
                Selection::Declaration {
                    kind: kind.clone(),
                    identity: identity.clone(),
                    alias: alias.clone(),
                }
            }
            _ => return Err(NodeBindingError::InvalidField("native-read outcome".into())),
        };
        if self.0.insert(path.clone(), selection).is_some() {
            return Err(NodeBindingError::InvalidField("duplicate native-read selector".into()));
        }
        Ok(())
    }
}

impl TypeChecker {
    /// Attach the current activation's compact proofs to the owner output that names their selectors.
    /// A restored observation can name a selector whose witness is already held by the previous graph.
    pub(crate) fn rust_lookup_witnesses<'a>(
        &self,
        fields: impl Iterator<Item = &'a Vec<String>>,
    ) -> Result<BTreeMap<String, Arc<crate::loaf_index::RustLookupWitness>>, String> {
        let mut selected = BTreeMap::new();
        for row in fields {
            if let [family, _, selector, ..] = row.as_slice()
                && family == "native-read"
                && !selected.contains_key(selector)
                && let Some(witness) = self.loaves.observed_rust_lookup(selector)?
            {
                selected.insert(selector.clone(), witness);
            }
        }
        Ok(selected)
    }

    /// Observe the selected Rust slot without affecting the checker-wide publication demand.
    pub(super) fn observe_rust_record(
        &self,
        path: &str,
        found: bool,
        declaration: Option<&NativeDeclaration>,
        witness: Option<&RustLookupWitness>,
    ) {
        self.native_queries
            .rust_record_reads
            .borrow_mut()
            .observe(path, found, declaration, witness);
    }
}

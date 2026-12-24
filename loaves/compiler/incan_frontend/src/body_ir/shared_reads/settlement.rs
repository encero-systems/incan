//! The decreasing fixed point over the inputs that may be lent. Each proof names the decisions it rests on, so an input
//! that loses its loan reopens exactly the proofs that relied on it, through whatever statement they reached it.

use std::collections::{HashMap, HashSet, VecDeque};

use super::Candidate;
use super::call_proofs::Proof;

/// Reverse dependencies from a changing signature slot to the exact proof it can invalidate.
#[derive(Default)]
pub(super) struct Settlement {
    dependents: HashMap<Candidate, Vec<(Candidate, usize)>>,
    proofs: Vec<Proof>,
    refused: VecDeque<Candidate>,
    pending: HashSet<Candidate>,
}

impl Settlement {
    /// Retain a proof's logical alternatives, or enqueue its candidate if they already fail. Returns whether they hold.
    pub(super) fn record(&mut self, candidate: Candidate, proof: Proof, candidates: &HashSet<Candidate>) -> bool {
        if !proof.holds(candidates) {
            self.refuse(candidate);
            return false;
        }
        if matches!(proof, Proof::Fixed(_)) {
            return true;
        }
        let mut dependencies = HashSet::new();
        proof.visit_candidates(&mut |dependency| {
            dependencies.insert(dependency);
        });
        let index = self.proofs.len();
        self.proofs.push(proof);
        for dependency in dependencies {
            self.dependents.entry(dependency).or_default().push((candidate, index));
        }
        true
    }

    /// Record a refusal once, even when several proofs of the same candidate fail together.
    pub(super) fn refuse(&mut self, candidate: Candidate) {
        if self.pending.insert(candidate) {
            self.refused.push_back(candidate);
        }
    }

    /// Remove every refused candidate, evaluating again only the proofs with a changed condition. Their static read
    /// evidence needs no further traversal.
    pub(super) fn settle(mut self, candidates: &mut HashSet<Candidate>) {
        while let Some(refused) = self.refused.pop_front() {
            candidates.remove(&refused);
            for (candidate, index) in self.dependents.remove(&refused).into_iter().flatten() {
                if !self.pending.contains(&candidate) && !self.proofs[index].holds(candidates) {
                    self.refuse(candidate);
                }
            }
        }
    }
}

//! The base's read-only rule for published callables. A published callable's parameter passing is part of the
//! signature that Rust callers and other packages are compiled against, so it must not follow the private
//! "never consumed" rule. An input of a published callable borrows only when its whole body reads it, settled under
//! the same hypothesis the base settled every callable with, so the published signature is the base's. A Result that a
//! method takes a value out of is no such input.

use std::collections::HashSet;

use super::call_proofs::Checks;
use super::closure_reads::FrameClosures;
use super::consumed_reads::keeps_carrier_proof;
use super::read_rules::readonly_proof;
use super::settlement::Settlement;
use super::{Candidate, FieldTypes, ReadContext, Signatures, bir};

/// Settle the base's decreasing fixed point over `candidates`: an input stays shared only when its body reads it, and
/// a callee input that loses shared access refuses every candidate that forwards to it, directly or through a
/// temporary.
pub(super) fn read_only_parameters(
    modules: &[bir::BodyIrModule],
    signatures: &Signatures,
    field_types: &FieldTypes,
    closures: &FrameClosures,
    mut candidates: HashSet<Candidate>,
) -> HashSet<Candidate> {
    let retained = HashSet::new();
    let checks = Checks::recording(&candidates, &retained);
    let mut settlement = Settlement::default();
    for &candidate in &candidates {
        let Some((body, local)) = candidate_body(modules, candidate) else {
            settlement.refuse(candidate);
            continue;
        };
        let read = ReadContext {
            locals: &body.locals,
            signatures,
            field_types,
            candidates: &candidates,
            closures: closures.of(candidate.0, candidate.1),
            local,
            cursor: false,
            derived: false,
        };
        let statements = &body.block.stmts;
        let proof = readonly_proof(statements, &read, checks).and(|| keeps_carrier_proof(statements, &read, checks));
        settlement.record(candidate, proof, &candidates);
    }
    settlement.settle(&mut candidates);
    candidates
}

/// Resolve one candidate's checked body and its parameter local.
fn candidate_body(modules: &[bir::BodyIrModule], candidate: Candidate) -> Option<(&bir::Body, bir::LocalId)> {
    let (module_index, body_index, parameter_index) = candidate;
    let body = modules.get(module_index)?.bodies.get(body_index)?;
    Some((body, body.params.get(parameter_index)?.local))
}

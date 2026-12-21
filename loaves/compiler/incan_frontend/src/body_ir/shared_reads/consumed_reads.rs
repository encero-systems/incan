//! Keep the by-value input of a parameter its body consumes on any path. A caller that passes such a value at its
//! last use moves it into the frame, so lending it would only turn that caller's free transfer into a copy inside the
//! callee, on the paths that consume it. A method that hands a payload on consumes its receiver, and the arm of a
//! generic frame that consumes a payload consumes the input it came from. A published callable also keeps each input
//! the base's read-only rule lends.

use std::collections::{HashMap, HashSet};

use incan_lang::lang::types::collections::CollectionTypeId;

use crate::typechecker::LendingSlot;

use super::call_proofs::{Checks, Proof, names_type_parameter};
use super::carrier_reads::{self, Callbacks};
use super::closure_reads::{self, FrameClosures};
use super::match_reads;
use super::settlement::Settlement;
use super::{Candidate, FieldTypes, ReadContext, Signatures, bir, pattern_is_read_only, walk_neighbors};

/// A statement can transfer a whole value or consume the payload of a place.
#[derive(Clone, Copy)]
enum Use<'a> {
    Move(&'a bir::Statement, Option<&'a bir::Statement>),
    Payload,
}

/// Direct consumption facts gathered once for an executable frame. Ordinary storage is indexed by root, and
/// checked aliases keep their projected place for the checker's overlap test.
struct FrameMoves<'a> {
    statements: &'a [bir::Statement],
    by_root: HashMap<LendingSlot<'a>, Vec<Use<'a>>>,
    aliases: HashMap<bir::LocalId, Vec<Use<'a>>>,
    /// The locals that take a local over: a temporary it moves into, and a payload whose type an instance closes, when
    /// a match binds it and nothing reads the carrier afterward. What consumes one of them consumes that local. Such a
    /// payload may be a Rust value that cannot be cloned. One of a closed type is a part that its arm can copy.
    successors: HashMap<bir::LocalId, HashSet<bir::LocalId>>,
    callbacks: Callbacks<'a>,
}

impl<'a> FrameMoves<'a> {
    /// Walk lexical statements once, collecting only transfers and the temporary roots that can carry them.
    fn collect(statements: &'a [bir::Statement], locals: &'a [bir::LocalDecl], field_types: &FieldTypes) -> Self {
        let mut moves = Self {
            statements,
            by_root: HashMap::new(),
            aliases: HashMap::new(),
            successors: HashMap::new(),
            callbacks: Callbacks::default(),
        };
        let mut alias_roots = HashMap::new();
        walk_neighbors(statements, &mut |statement, next| {
            moves.callbacks.record(statement);
            if let Some((source, temporary)) = moved_temporary(statement, locals) {
                moves.successors.entry(source).or_default().insert(temporary);
            }
            if let Some((source, payloads)) = match_reads::leaving_payloads(statement) {
                let open = payloads.into_iter().filter(|payload| {
                    locals
                        .get(payload.index())
                        .is_some_and(|payload| names_type_parameter(&payload.ty))
                });
                moves.successors.entry(source).or_default().extend(open);
            }
            if let Some(place) = bound_payload(statement) {
                moves.add(place, Use::Payload, locals, field_types, &mut alias_roots);
            }
            statement.kind.visit_storage_accesses(|access| {
                if let bir::StorageAccess::Operand(bir::Operand::Place(read), bir::OperandAccess::Move) = access {
                    moves.add(
                        &read.place,
                        Use::Move(statement, next),
                        locals,
                        field_types,
                        &mut alias_roots,
                    );
                }
            });
        });
        moves
    }

    /// Keep a move that reaches a checked alias separate from direct local or global storage.
    fn add(
        &mut self,
        place: &'a bir::Place,
        usage: Use<'a>,
        locals: &'a [bir::LocalDecl],
        field_types: &FieldTypes,
        alias_roots: &mut HashMap<bir::LocalId, bool>,
    ) {
        let key = match &place.root {
            bir::PlaceRoot::Global(global) => LendingSlot::Source(&global.identity),
            bir::PlaceRoot::Local(local) => {
                let is_alias = alias_roots.entry(*local).or_insert_with(|| {
                    locals
                        .get(local.index())
                        .is_some_and(|local| field_types.places.alias_has_live_write(local).is_some())
                });
                if *is_alias {
                    self.aliases.entry(*local).or_default().push(usage);
                    return;
                }
                physical_slot(*local, locals)
            }
        };
        self.by_root.entry(key).or_default().push(usage);
    }

    /// A local and every local that takes it over, directly or through another.
    fn owners(&self, local: bir::LocalId) -> Vec<bir::LocalId> {
        let mut owners = vec![local];
        let mut position = 0;
        while let Some(owner) = owners.get(position) {
            let successors = self.successors.get(owner).into_iter().flatten().copied();
            let added = successors.filter(|local| !owners.contains(local)).collect::<Vec<_>>();
            owners.extend(added);
            position += 1;
        }
        owners
    }

    /// Prove only the recorded statements for this parameter and the locals that take it over. The checker resolves
    /// aliases before testing projected overlap. Aliases name lexical bindings, while the owners here are parameters,
    /// compiler-created temporary storage and match payloads.
    fn proofs(&self, context: &ReadContext<'_>, checks: Checks<'_>, mut record: impl FnMut(Proof) -> bool) {
        for owner in self.owners(context.local) {
            let read = ReadContext {
                local: owner,
                derived: owner != context.local,
                ..*context
            };
            let direct = self
                .by_root
                .get(&physical_slot(owner, context.locals))
                .into_iter()
                .flatten()
                .copied();
            let aliases = self
                .aliases
                .iter()
                .filter(|(alias, _)| read.reaches(&bir::Place::from_local(**alias)))
                .flat_map(|(_, sites)| sites.iter().copied());
            let mut seen = HashSet::new();
            for usage in direct.chain(aliases) {
                let proof = match usage {
                    Use::Payload => false.into(),
                    Use::Move(statement, next) => {
                        if !seen.insert(std::ptr::from_ref(statement)) {
                            continue;
                        }
                        carrier_reads::handover_proof(statement, &read, &self.callbacks, checks)
                            .or_else(|| carrier_reads::method_call_proof(self.statements, statement, &read, checks))
                            .unwrap_or_else(|| closure_reads::statement_proof(statement, next, &read, checks))
                    }
                };
                if !record(proof) {
                    return;
                }
            }
        }
    }

    /// Prove that no method which builds a new carrier takes a value out of this input
    /// ([`carrier_reads::handover_proof`]).
    fn carrier_proof(&self, context: &ReadContext<'_>, checks: Checks<'_>) -> Proof {
        let owners = self.owners(context.local);
        Proof::all(owners.into_iter().flat_map(|owner| {
            let read = ReadContext {
                local: owner,
                derived: owner != context.local,
                ..*context
            };
            let uses = self.by_root.get(&physical_slot(owner, context.locals));
            uses.into_iter().flatten().filter_map(move |usage| match usage {
                Use::Move(statement, _) => carrier_reads::handover_proof(statement, &read, &self.callbacks, checks),
                Use::Payload => None,
            })
        }))
    }
}

/// Whether a frame that only reads the Result `context` names also keeps every method from taking a value out of it.
/// The read rules admit such a method because an input that something else still holds can only be copied from. An
/// input that its caller may give up is better taken by value.
pub(super) fn keeps_carrier_proof(
    statements: &[bir::Statement],
    context: &ReadContext<'_>,
    checks: Checks<'_>,
) -> Proof {
    let carrier = context
        .locals
        .get(context.local.index())
        .is_some_and(|local| matches!(local.ty.collection(), Some((CollectionTypeId::Result, _))));
    if !carrier {
        return true.into();
    }
    FrameMoves::collect(statements, context.locals, context.field_types).carrier_proof(context, checks)
}

/// A direct root uses the same canonical declaration as the checker's overlap rule.
fn physical_slot(local: bir::LocalId, locals: &[bir::LocalDecl]) -> LendingSlot<'_> {
    locals
        .get(local.index())
        .and_then(|local| local.identity.as_deref())
        .map_or(LendingSlot::Compiler(local), LendingSlot::Source)
}

/// Settle the fresh never-consumed hypothesis. Published inputs retained by the base proof remain shared.
pub(super) fn refuse_consumed_parameters(
    modules: &[bir::BodyIrModule],
    signatures: &Signatures,
    field_types: &FieldTypes,
    closures: &FrameClosures,
    kept: &HashSet<Candidate>,
    candidates: &mut HashSet<Candidate>,
) {
    let mut frames: HashMap<_, Vec<_>> = HashMap::new();
    for &candidate in candidates.difference(kept) {
        frames.entry((candidate.0, candidate.1)).or_default().push(candidate);
    }
    let mut settlement = Settlement::default();
    let checks = Checks::recording(candidates, kept);
    for ((module, frame), inputs) in frames {
        let Some(body) = modules.get(module).and_then(|module| module.bodies.get(frame)) else {
            continue;
        };
        let moves = FrameMoves::collect(&body.block.stmts, &body.locals, field_types);
        for candidate in inputs {
            let Some(parameter) = body.params.get(candidate.2) else {
                continue;
            };
            let context = ReadContext {
                locals: &body.locals,
                signatures,
                field_types,
                candidates,
                closures: closures.of(module, frame),
                local: parameter.local,
                cursor: false,
                derived: false,
            };
            moves.proofs(&context, checks, |proof| {
                settlement.record(candidate, proof, candidates)
            });
        }
    }
    settlement.settle(candidates);
}

/// The inputs among `inputs` that the frame consumes on some path under the settled sharing decisions: a move that is
/// not proven a loan into a lent slot, or a payload an owned pattern takes. `statements` is the body's own frame or
/// that of one of its closures.
pub(super) fn consumed_inputs(
    statements: &[bir::Statement],
    locals: &[bir::LocalDecl],
    signatures: &Signatures,
    field_types: &FieldTypes,
    candidates: &HashSet<Candidate>,
    closures: &HashSet<bir::LocalId>,
    inputs: &[bir::LocalId],
) -> HashSet<bir::LocalId> {
    let moves = FrameMoves::collect(statements, locals, field_types);
    let checks = Checks::current(candidates);
    let mut consumed = HashSet::new();
    for &local in inputs {
        let context = ReadContext {
            locals,
            signatures,
            field_types,
            candidates,
            closures,
            local,
            cursor: false,
            derived: false,
        };
        moves.proofs(&context, checks, |proof| {
            let holds = proof.holds(candidates);
            if !holds {
                consumed.insert(local);
            }
            holds
        });
    }
    consumed
}

/// A pattern with a moved, cloned or exclusively borrowed payload needs the owned subject. Native lowering cannot
/// take that payload from shared storage.
fn bound_payload(statement: &bir::Statement) -> Option<&bir::Place> {
    let (subject, owns_payload) = match &statement.kind {
        bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Match { scrutinee, arms },
            ..
        } => (scrutinee, arms.iter().any(|arm| !pattern_is_read_only(&arm.pattern))),
        bir::StatementKind::Assert {
            kind: bir::AssertionKind::Pattern { scrutinee, pattern },
            ..
        } => (scrutinee, !pattern_is_read_only(pattern)),
        _ => return None,
    };
    let bir::Operand::Place(read) = subject else {
        return None;
    };
    (owns_payload
        && read
            .place
            .projection
            .iter()
            .all(|step| matches!(step, bir::PlaceElem::Field { .. })))
    .then_some(&read.place)
}

/// A compiler temporary can directly receive a whole parameter's last-use move. The proof follows that physical
/// storage too: a transfer out of the temporary can consume the parameter it carries.
fn moved_temporary(statement: &bir::Statement, locals: &[bir::LocalDecl]) -> Option<(bir::LocalId, bir::LocalId)> {
    let bir::StatementKind::Assign {
        place,
        rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
    } = &statement.kind
    else {
        return None;
    };
    if read.fact != bir::OwnershipFact::Move || !read.place.projection.is_empty() || !place.projection.is_empty() {
        return None;
    }
    let source = read.place.local_id()?;
    let destination = place.local_id()?;
    matches!(
        locals.get(destination.index()).map(|local| &local.origin),
        Some(bir::LocalOrigin::Temporary)
    )
    .then_some((source, destination))
}

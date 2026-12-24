//! Dictionary lookups that lend what they find. `table.get(key)` answers with an Option that owns a copy of the stored
//! value. When the statements after the lookup only read that value, the Option holds a reference to it instead, and
//! nothing is copied (RFC 164).
//!
//! The Option can be named, matched, asked whether it holds a value, and opened with `unwrap` or `unwrap_or`. The
//! dictionary must stay in place and unchanged until the last read of the value. An arm that reads nothing of the
//! value can change the dictionary, as in "add the key when it is missing".

use std::sync::Arc;

use incan_lang::lang::builtins::BuiltinMethodId;
use incan_lang::lang::surface::dict_methods::DictMethodId;
use incan_lang::lang::surface::option_methods::OptionMethodId;
use incan_lang::lang::types::collections::CollectionTypeId;

use super::ended_loans::holds_loan;
use super::match_reads::{arm_only_reads, lend_locals, lendable_value};
use super::{
    Candidate, FieldTypes, HashSet, IncanType, ReadContext, Signatures, bir, readonly, walk, walk_calls_mut,
    walk_frames,
};
use crate::body_ir::match_::visit_pattern_bindings;

/// The settled facts that the lookups and the key and value lists of one body are proved against.
pub(super) struct Frame<'a> {
    pub(super) body: &'a bir::Body,
    pub(super) signatures: &'a Signatures,
    pub(super) field_types: &'a FieldTypes<'a>,
    pub(super) candidates: &'a HashSet<Candidate>,
    pub(super) closures: &'a HashSet<bir::LocalId>,
}

/// One lookup that can lend: the locals that hold its Option, and the payloads that its matches bind.
#[derive(Default)]
struct Lookup {
    carriers: Vec<bir::LocalId>,
    payloads: Vec<bir::LocalId>,
}

/// What one statement does with a lookup's Option.
enum CarrierUse<'a> {
    /// Give it to another local.
    Rename(bir::LocalId),
    /// Match on it. Each arm comes with the payload it binds.
    Match(Vec<(&'a bir::MatchArm, Option<bir::LocalId>)>),
    /// Ask whether it holds a value.
    Test,
    /// Open it. The result is a local that already holds a loan.
    Open(bir::LocalId),
}

/// Lend the value that each dictionary lookup finds when the statements after it only read that value. This runs after
/// `carrier_reads::lend_results`, which has settled the results of `unwrap` and `unwrap_or`.
pub(super) fn lend_lookups(
    body: &mut bir::Body,
    signatures: &Signatures,
    field_types: &FieldTypes<'_>,
    candidates: &HashSet<Candidate>,
    closures: &HashSet<bir::LocalId>,
) {
    // A loan must not be held across a suspension, and a lowering-derived instance has already settled its loans.
    if !body.nominal_instantiation.is_empty()
        || body.trait_default_instantiation.is_some()
        || body.is_async
        || body.is_generator()
    {
        return;
    }
    let frame = Frame {
        body,
        signatures,
        field_types,
        candidates,
        closures,
    };
    let mut carriers = HashSet::new();
    let mut payloads = Vec::new();
    walk_frames(&body.block.stmts, &mut |statements| {
        visit_lists(statements, &mut |list| {
            for index in 0..list.len() {
                if let Some(lookup) = frame.lent_lookup(list, index) {
                    carriers.extend(lookup.carriers);
                    payloads.extend(lookup.payloads);
                }
            }
        });
    });
    if carriers.is_empty() {
        return;
    }
    let owned = |local: &bir::LocalId| {
        let ty = body.locals.get(local.index()).map(|local| &local.ty);
        !matches!(ty, Some(IncanType::Ref(_)))
    };
    let taken = payloads.iter().copied().filter(owned).collect::<Vec<_>>();
    lend_locals(body, &taken, signatures, field_types, candidates);
    for local in body.locals.iter_mut().filter(|local| carriers.contains(&local.id)) {
        if let Some([value]) = local.ty.collection_arguments(CollectionTypeId::Option) {
            local.ty =
                IncanType::builtin_collection(CollectionTypeId::Option, vec![IncanType::Ref(Box::new(value.clone()))]);
        }
    }
    walk_calls_mut(&mut Arc::make_mut(&mut body.block).stmts, &mut |statement| {
        if let bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Match { arms, .. },
            ..
        } = &mut statement.kind
        {
            for arm in arms {
                if let Some(binding) = payload_binding_mut(&mut arm.pattern).filter(|it| payloads.contains(&it.local)) {
                    // The Option gives out its reference; the value stays in the dictionary.
                    binding.fact = bir::OwnershipFact::Copy;
                    binding.last_use = false;
                }
            }
        }
    });
}

impl Frame<'_> {
    /// Prove facts about one local of this body.
    pub(super) fn context(&self, local: bir::LocalId) -> ReadContext<'_> {
        ReadContext {
            locals: &self.body.locals,
            signatures: self.signatures,
            field_types: self.field_types,
            candidates: self.candidates,
            closures: self.closures,
            local,
            cursor: false,
            derived: false,
        }
    }

    /// The declared type of a local.
    pub(super) fn ty(&self, local: bir::LocalId) -> Option<&IncanType> {
        self.body.locals.get(local.index()).map(|local| &local.ty)
    }

    /// The temporary that a statement stores a lookup's answer in, and the local that owns the dictionary, when the
    /// stored value has a shared form.
    fn lookup(&self, statement: &bir::Statement) -> Option<(bir::LocalId, bir::LocalId)> {
        let bir::StatementKind::Call {
            destination: Some(place),
            callee: bir::Callee::Method(target),
            args,
            ..
        } = &statement.kind
        else {
            return None;
        };
        let [table, _key] = args.as_slice() else {
            return None;
        };
        if target.builtin_operation() != Some(BuiltinMethodId::Dict(DictMethodId::Get)) {
            return None;
        }
        let Some(bir::Operand::Place(read)) = table.as_one() else {
            return None;
        };
        let stored = read.fact == bir::OwnershipFact::Borrow
            && read
                .place
                .projection
                .iter()
                .all(|step| matches!(step, bir::PlaceElem::Field { .. }));
        let found = place.local_id().filter(|_| place.projection.is_empty())?;
        let [value] = self.ty(found)?.collection_arguments(CollectionTypeId::Option)? else {
            return None;
        };
        let lends = !matches!(value, IncanType::TypeVar(_)) && lendable_value(value, &self.body.named_type_identities);
        (stored && lends).then_some((found, read.place.local_id()?))
    }

    /// The lookup at `index` of a statement list, when every use of its answer only reads the value it found and the
    /// dictionary stays unchanged until the last of them.
    ///
    /// 1. Follow the answer through the later statements of the list. Any other use of it refuses.
    /// 2. Follow the loans that an opened answer hands on, to find the last statement that reads the value.
    /// 3. Require that no other statement of the body reaches the answer.
    /// 4. Require that the dictionary is only read until then.
    fn lent_lookup(&self, list: &[bir::Statement], index: usize) -> Option<Lookup> {
        let (found, table) = self.lookup(list.get(index)?)?;
        let rest = list.get(index + 1..)?;
        let mut lookup = Lookup {
            carriers: vec![found],
            payloads: Vec::new(),
        };
        // 1. Follow the answer.
        let mut last = None;
        let mut loans = HashSet::new();
        for (position, statement) in rest.iter().enumerate() {
            if mentions(statement, &|local| lookup.carriers.contains(&local)) == 0 {
                continue;
            }
            match self.carrier_use(statement, &lookup.carriers)? {
                CarrierUse::Rename(local) => lookup.carriers.push(local),
                CarrierUse::Match(arms) => lookup.payloads.extend(arms.iter().filter_map(|(_, payload)| *payload)),
                CarrierUse::Test => {}
                CarrierUse::Open(result) => {
                    loans.insert(result);
                }
            }
            last = Some(position);
        }
        let used = last?;
        // 2. Follow the loans.
        let mut read = used;
        for (position, statement) in rest.iter().enumerate() {
            if mentions(statement, &|local| loans.contains(&local)) > 0 {
                read = read.max(position);
                walk(std::slice::from_ref(statement), &mut |statement| {
                    loans.extend(stored_loan(statement, &self.body.locals));
                });
            }
        }
        // 3. Nothing else reaches the answer.
        let known = |local| lookup.carriers.contains(&local);
        let mut everywhere = 0;
        walk_frames(&self.body.block.stmts, &mut |statements| {
            everywhere += statements
                .iter()
                .map(|statement| mentions(statement, &known))
                .sum::<usize>();
        });
        let here = list[index..]
            .iter()
            .map(|statement| mentions(statement, &known))
            .sum::<usize>();
        // 4. The dictionary stays.
        (everywhere == here && self.keeps(table, rest.get(..=read)?, (used == read).then_some(&lookup)))
            .then_some(lookup)
    }

    /// Classify a statement's one use of a lookup's answer. Any other use has no loan to work with.
    fn carrier_use<'s>(&self, statement: &'s bir::Statement, carriers: &[bir::LocalId]) -> Option<CarrierUse<'s>> {
        let carrier = |operand: &bir::Operand| {
            matches!(operand, bir::Operand::Place(read)
                if read.place.projection.is_empty()
                    && read.place.local_id().is_some_and(|local| carriers.contains(&local)))
        };
        match &statement.kind {
            bir::StatementKind::Assign {
                place,
                rvalue: bir::Rvalue::Use(source),
            } if carrier(source) => {
                let local = place.local_id().filter(|_| place.projection.is_empty())?;
                let same = self.ty(local) == self.ty(*carriers.first()?);
                (same && !carriers.contains(&local) && self.writes(local) == 1).then_some(CarrierUse::Rename(local))
            }
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Match { scrutinee, arms },
                ..
            } if carrier(scrutinee) => {
                let nested = |arm: &bir::MatchArm| {
                    arm.guard_stmts
                        .iter()
                        .chain(&arm.body_stmts)
                        .any(|statement| mentions(statement, &|local| carriers.contains(&local)) > 0)
                        || carrier(&arm.result)
                };
                let arms = arms
                    .iter()
                    .map(|arm| {
                        let payload = payload(&arm.pattern)?;
                        let read = payload.is_none_or(|local| {
                            // A match on another name of the answer already binds a reference to the value.
                            let lent = matches!(self.ty(local), Some(IncanType::Ref(_)))
                                && operand_mentions(&arm.result, &|used| used == local) == 0;
                            lent || arm_only_reads(arm, &self.context(local))
                        });
                        (read && !nested(arm)).then_some((arm, payload))
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(CarrierUse::Match(arms))
            }
            bir::StatementKind::Call {
                destination: Some(place),
                callee: bir::Callee::Method(target),
                args,
                ..
            } => {
                let (receiver, others) = args.split_first()?;
                let alone = receiver.as_one().is_some_and(carrier)
                    && !others.iter().any(|argument| argument.as_one().is_none_or(carrier));
                match target.builtin_operation()? {
                    BuiltinMethodId::Option(OptionMethodId::IsSome | OptionMethodId::IsNone) if alone => {
                        Some(CarrierUse::Test)
                    }
                    BuiltinMethodId::Option(OptionMethodId::Unwrap | OptionMethodId::UnwrapOr) if alone => {
                        let result = place.local_id().filter(|_| place.projection.is_empty())?;
                        matches!(self.ty(result), Some(IncanType::Ref(_))).then_some(CarrierUse::Open(result))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// How many statements of this body store a value in a whole local.
    pub(super) fn writes(&self, local: bir::LocalId) -> usize {
        let whole = bir::Place::from_local(local);
        let mut count = 0;
        walk_frames(&self.body.block.stmts, &mut |statements| {
            walk(statements, &mut |statement| {
                statement.kind.visit_storage_accesses(|access| {
                    count += usize::from(matches!(access, bir::StorageAccess::Destination(place) if *place == whole));
                });
            });
        });
        count
    }

    /// Whether these statements only read the dictionary that `table` owns. When `ends` names the lookup, its last use
    /// is the last statement: a match there needs the dictionary only in the arms that bind the value.
    fn keeps(&self, table: bir::LocalId, statements: &[bir::Statement], ends: Option<&Lookup>) -> bool {
        let table_context = self.context(table);
        let mut dropped = false;
        walk(statements, &mut |statement| {
            dropped |= matches!(statement.kind, bir::StatementKind::Drop { local } if local == table);
        });
        if dropped {
            return false;
        }
        let matched = ends.zip(statements.split_last()).and_then(|(lookup, (end, before))| {
            match self.carrier_use(end, &lookup.carriers)? {
                CarrierUse::Match(arms) => Some((before, arms)),
                _ => None,
            }
        });
        match matched {
            Some((before, arms)) => {
                readonly(before, &table_context)
                    && arms.iter().all(|(arm, payload)| match payload {
                        Some(_) => arm_only_reads(arm, &table_context),
                        None => readonly(&arm.guard_stmts, &table_context),
                    })
            }
            None => readonly(statements, &table_context),
        }
    }
}

/// The payload that an arm of a match on an Option binds, if any. A pattern that looks inside the payload has no shared
/// form here.
fn payload(pattern: &bir::Pattern) -> Option<Option<bir::LocalId>> {
    match pattern {
        bir::Pattern::Wildcard | bir::Pattern::Literal(bir::Constant::None) => Some(None),
        bir::Pattern::Enum { fields, .. } => match fields.as_slice() {
            [] | [bir::Pattern::Wildcard] => Some(None),
            [bir::Pattern::Var(binding)] => Some(Some(binding.local)),
            _ => None,
        },
        _ => None,
    }
}

/// The binding of the payload that [`payload`] names.
fn payload_binding_mut(pattern: &mut bir::Pattern) -> Option<&mut bir::PatternBinding> {
    match pattern {
        bir::Pattern::Enum { fields, .. } => match fields.as_mut_slice() {
            [bir::Pattern::Var(binding)] => Some(binding),
            _ => None,
        },
        _ => None,
    }
}

/// The local that a statement stores a value in, when that value can hold a loan.
fn stored_loan(statement: &bir::Statement, locals: &[bir::LocalDecl]) -> Option<bir::LocalId> {
    let mut stored = None;
    statement.kind.visit_storage_accesses(|access| {
        if let bir::StorageAccess::Destination(place) = access {
            stored = place.local_id();
        }
    });
    stored.filter(|local| locals.get(local.index()).is_none_or(|local| holds_loan(&local.ty)))
}

/// Count the reads and writes of the locals that `known` selects in a statement and the statements nested in it, those
/// of a closure's own frame excepted. A drop is not counted: the Option of a lookup that lends has nothing to release.
pub(super) fn mentions(statement: &bir::Statement, known: &dyn Fn(bir::LocalId) -> bool) -> usize {
    let mut count = 0;
    walk(std::slice::from_ref(statement), &mut |statement| {
        statement.kind.visit_storage_accesses(|access| {
            count += match access {
                bir::StorageAccess::Operand(operand, _) => operand_mentions(operand, known),
                bir::StorageAccess::Destination(place) => place_mentions(place, known),
                bir::StorageAccess::Unsupported => 1,
            };
        });
        match &statement.kind {
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Match { arms, .. },
                ..
            } => {
                for arm in arms {
                    count += operand_mentions(&arm.result, known);
                    count += arm.guard.as_ref().map_or(0, |guard| operand_mentions(guard, known));
                    visit_pattern_bindings(&arm.pattern, &mut |binding| count += usize::from(known(binding.local)));
                }
            }
            bir::StatementKind::Race { arms, .. } => {
                count += arms
                    .iter()
                    .map(|arm| operand_mentions(&arm.result, known))
                    .sum::<usize>();
            }
            _ => {}
        }
    });
    count
}

/// Count the selected locals that an operand reads, with those in its subscripts.
pub(super) fn operand_mentions(operand: &bir::Operand, known: &dyn Fn(bir::LocalId) -> bool) -> usize {
    match operand {
        bir::Operand::Place(read) => place_mentions(&read.place, known),
        _ => 0,
    }
}

/// Count the selected locals that a place names, with those in its subscripts.
fn place_mentions(place: &bir::Place, known: &dyn Fn(bir::LocalId) -> bool) -> usize {
    let subscripts = place.projection.iter().map(|step| match step {
        bir::PlaceElem::Index(index) => operand_mentions(index, known),
        bir::PlaceElem::Slice { start, end, step } => [start, end, step]
            .into_iter()
            .flatten()
            .map(|bound| operand_mentions(bound, known))
            .sum(),
        _ => 0,
    });
    usize::from(place.local_id().is_some_and(known)) + subscripts.sum::<usize>()
}

/// Visit a statement list and each list nested in it, those of a closure's own frame excepted.
pub(super) fn visit_lists<'a>(statements: &'a [bir::Statement], visit: &mut dyn FnMut(&'a [bir::Statement])) {
    visit(statements);
    for statement in statements {
        match &statement.kind {
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Match { arms, .. },
                ..
            } => {
                for arm in arms {
                    visit_lists(&arm.guard_stmts, visit);
                    visit_lists(&arm.body_stmts, visit);
                }
            }
            bir::StatementKind::If {
                then_block, else_block, ..
            } => {
                visit_lists(&then_block.stmts, visit);
                if let Some(block) = else_block {
                    visit_lists(&block.stmts, visit);
                }
            }
            bir::StatementKind::Loop { body } | bir::StatementKind::UnsafeRegion { body, .. } => {
                visit_lists(&body.stmts, visit);
            }
            _ => {}
        }
    }
}

//! Loops that change the values of the dictionary they visit: a loop over `values()` that changes its items in place,
//! and a loop that writes the value of its own key (`for k in d: d[k] = f(d[k])`). Such a loop holds its dictionary
//! exclusively and walks it with one native iterator, which lends each key and an exclusive reference to its value, so
//! the loop visits each entry once and neither looks a key up again nor copies it.

use super::lookup_reads::mentions;
use super::loop_reads::ItemPoll;
use super::{
    CollectionTypeId, FieldTypes, HashMap, HashSet, IncanType, ReadContext, bir, place_type, place_uses, walk,
    walk_calls, walk_calls_mut,
};
use crate::body_ir::liveness::own_operands;
use std::sync::Arc;

/// Whether a write to `place` selects by the subject only the entry the walk of a changed dictionary visits: the walk
/// lends that entry's value, so the write never reads its key.
pub(super) fn walked_entry(place: &bir::Place, context: &ReadContext<'_>) -> bool {
    let Some((bir::PlaceElem::Index(index), rest)) = place.projection.split_first() else {
        return false;
    };
    let lent = matches!(index.as_ref(), bir::Operand::Place(read)
        if read.fact == bir::OwnershipFact::Borrow && read.place == bir::Place::from_local(context.local));
    let walk = place.local_id().and_then(|local| context.locals.get(local.index())).is_some_and(|local| {
        local.origin == bir::LocalOrigin::Temporary
            && matches!(&local.ty, IncanType::RefMut(inner) if inner.collection_arguments(CollectionTypeId::Dict).is_some())
    });
    let tail = bir::Place {
        root: place.root.clone(),
        projection: rest.to_vec(),
    };
    lent && walk && !place_uses(&tail, context)
}

/// The dictionary a loop's iterator was lent: the place it names and whether the loop holds it exclusively.
struct LentDictionary {
    place: bir::Place,
    exclusive: bool,
    key: IncanType,
}

/// Walk each loop that changes the values of its dictionary in place, typing its iterator as an exclusive reference to
/// the dictionary. A loop that writes the value of its own key reads and writes that value through the walk instead,
/// with the key's copies the body made for those lookups gone. Returns each such loop's iterator with the key type its
/// poll binds.
pub(super) fn walk_changed_entries(body: &mut bir::Body, field_types: &FieldTypes) -> HashMap<bir::LocalId, IncanType> {
    let mut dictionaries = lent_dictionaries(body, field_types);
    let mut walked = HashMap::new();
    if dictionaries.is_empty() {
        return walked;
    }
    let statements = &mut Arc::make_mut(&mut body.block).stmts;
    walk_calls_mut(statements, &mut |statement| {
        let bir::StatementKind::Loop { body: block } = &mut statement.kind else {
            return;
        };
        let Some((iterator, key)) = ItemPoll::of(block).map(|poll| (poll.iterator, poll.polled)) else {
            return;
        };
        let Some(dictionary) = dictionaries.get_mut(&iterator) else {
            return;
        };
        if !dictionary.exclusive && !own_key_writes(&mut block.stmts, &dictionary.place, iterator, key) {
            return;
        }
        dictionary.exclusive = true;
        walked.insert(iterator, dictionary.key.clone());
    });
    walk_calls_mut(statements, &mut |statement| {
        if let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
        } = &mut statement.kind
            && let Some(iterator) = place.local_id()
            && walked.contains_key(&iterator)
            && place.projection.is_empty()
        {
            read.fact = bir::OwnershipFact::MutBorrow;
        }
    });
    for local in body.locals.iter_mut().filter(|local| walked.contains_key(&local.id)) {
        let dictionary = match &local.ty {
            IncanType::Ref(inner) | IncanType::RefMut(inner) => inner.as_ref().clone(),
            other => other.clone(),
        };
        local.ty = IncanType::RefMut(Box::new(dictionary));
    }
    walked
}

/// Read the value of each entry a shared walk of a dictionary visits through the walk, which lends it, instead of
/// looking its key up again: `for key in table: total += table[key]` reads each value once.
pub(super) fn read_walked_entries(body: &mut bir::Body, field_types: &FieldTypes) {
    let dictionaries = lent_dictionaries(body, field_types);
    let walked = |iterator: &bir::LocalId| {
        dictionaries
            .get(iterator)
            .filter(|dictionary| !dictionary.exclusive)
            .is_some()
            && body
                .locals
                .get(iterator.index())
                .is_some_and(|local| matches!(local.ty, IncanType::Ref(_)))
    };
    if !dictionaries.keys().any(walked) {
        return;
    }
    let walked: HashSet<bir::LocalId> = dictionaries.keys().copied().filter(walked).collect();
    walk_calls_mut(&mut Arc::make_mut(&mut body.block).stmts, &mut |statement| {
        if let bir::StatementKind::Loop { body: block } = &mut statement.kind
            && let Some((iterator, key)) = ItemPoll::of(block).map(|poll| (poll.iterator, poll.polled))
            && walked.contains(&iterator)
            && let Some(dictionary) = dictionaries.get(&iterator)
        {
            walked_reads(&mut block.stmts, &dictionary.place, iterator, key);
        }
    });
}

/// The temporaries initialized by lending a local's dictionary, or a field of one, to a builtin loop.
fn lent_dictionaries(body: &bir::Body, field_types: &FieldTypes) -> HashMap<bir::LocalId, LentDictionary> {
    let locals = &body.locals;
    let mut dictionaries = HashMap::new();
    walk_calls(&body.block.stmts, &mut |statement| {
        if let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
        } = &statement.kind
            && place.projection.is_empty()
            && matches!(read.fact, bir::OwnershipFact::Borrow | bir::OwnershipFact::MutBorrow)
            && read.place.local_id().is_some()
            && read
                .place
                .projection
                .iter()
                .all(|step| matches!(step, bir::PlaceElem::Field { .. } | bir::PlaceElem::Deref))
            && let Some(iterator) = place.local_id()
            && locals
                .get(iterator.index())
                .is_some_and(|local| local.origin == bir::LocalOrigin::Temporary)
            && let Some(ty) = place_type(&read.place, locals, field_types)
            && let owner = match &ty {
                IncanType::Ref(inner) | IncanType::RefMut(inner) => inner.as_ref(),
                other => other,
            }
            && let Some([key, _]) = owner.collection_arguments(CollectionTypeId::Dict)
        {
            dictionaries.insert(
                iterator,
                LentDictionary {
                    place: read.place.clone(),
                    exclusive: read.fact == bir::OwnershipFact::MutBorrow,
                    key: key.clone(),
                },
            );
        }
    });
    dictionaries
}

/// Rewrite a loop that writes the value of its own key to read and write that value through the walk of `iterator`,
/// when its body reaches the dictionary only through `dictionary[key]` and otherwise through fields beside it. The
/// loop's first statement is its poll. Returns false, leaving the loop unchanged, for any other loop.
fn own_key_writes(
    stmts: &mut Vec<bir::Statement>,
    dictionary: &bir::Place,
    iterator: bir::LocalId,
    key: bir::LocalId,
) -> bool {
    let Some(root) = dictionary.local_id() else {
        return false;
    };
    let statements = &mut stmts[1..];
    let copies = key_copies(statements, key);
    let mut entries = 0;
    let mut beside = 0;
    let mut written = false;
    let mut key_written = false;
    visit_places(statements, &mut |place, write| {
        key_written |= write && place.local_id() == Some(key);
        if place.local_id() != Some(root) {
            return;
        }
        if entry_key(place, dictionary, key, &copies).is_some() {
            entries += 1;
            written |= write;
        } else if beside_dictionary(place, dictionary) {
            beside += 1;
        }
    });
    let total: usize = statements
        .iter()
        .map(|statement| mentions(statement, &|local| local == root))
        .sum();
    if !written || key_written || entries + beside != total {
        return false;
    }
    visit_places(statements, &mut |place, _| {
        redirect(place, dictionary, iterator, key, &copies);
    });
    remove_unused_copies(stmts, &copies);
    true
}

/// Read the value of the entry a shared walk of `dictionary` visits through the walk of `iterator`, wherever a loop
/// body reads `dictionary[key]` or a field of it. The loop's first statement is its poll.
fn walked_reads(stmts: &mut Vec<bir::Statement>, dictionary: &bir::Place, iterator: bir::LocalId, key: bir::LocalId) {
    let statements = &mut stmts[1..];
    let copies = key_copies(statements, key);
    let mut redirected = false;
    visit_places(statements, &mut |place, write| {
        redirected |= !write && redirect(place, dictionary, iterator, key, &copies);
    });
    if redirected {
        remove_unused_copies(stmts, &copies);
    }
}

/// Name `dictionary[key]`, or a field of it, through the walk of `iterator` instead, lending the key. Returns whether
/// the place was one.
fn redirect(
    place: &mut bir::Place,
    dictionary: &bir::Place,
    iterator: bir::LocalId,
    key: bir::LocalId,
    copies: &HashSet<bir::LocalId>,
) -> bool {
    if entry_key(place, dictionary, key, copies).is_none() {
        return false;
    }
    let rest = place.projection.split_off(dictionary.projection.len() + 1);
    let lent = bir::Operand::place(bir::Place::from_local(key), bir::OwnershipFact::Borrow, false);
    *place = bir::Place::from_local(iterator);
    place.projection.push(bir::PlaceElem::Index(Box::new(lent)));
    place.projection.extend(rest);
    true
}

/// Remove each key copy that no longer selects an entry and has no other use, with its release.
fn remove_unused_copies(statements: &mut Vec<bir::Statement>, copies: &HashSet<bir::LocalId>) {
    let unused: HashSet<bir::LocalId> = copies
        .iter()
        .copied()
        .filter(|copy| {
            statements
                .iter()
                .map(|statement| mentions(statement, &|local| local == *copy))
                .sum::<usize>()
                == 1
        })
        .collect();
    remove_copies(statements, &unused);
}

/// The temporaries a loop body initializes as copies of its polled key, each by one statement.
fn key_copies(statements: &[bir::Statement], key: bir::LocalId) -> HashSet<bir::LocalId> {
    let mut copies = HashSet::new();
    walk(statements, &mut |statement| {
        if let Some(copy) = key_copy(statement, key) {
            copies.insert(copy);
        }
    });
    copies
}

/// The temporary a statement initializes as a copy of the polled key.
fn key_copy(statement: &bir::Statement, key: bir::LocalId) -> Option<bir::LocalId> {
    let bir::StatementKind::Assign {
        place,
        rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
    } = &statement.kind
    else {
        return None;
    };
    (place.projection.is_empty() && read.place == bir::Place::from_local(key))
        .then(|| place.local_id())
        .flatten()
}

/// The local that selects the entry when `place` is `dictionary[key]`, or a field of it, by the polled key or a copy
/// of it.
fn entry_key(
    place: &bir::Place,
    dictionary: &bir::Place,
    key: bir::LocalId,
    copies: &HashSet<bir::LocalId>,
) -> Option<bir::LocalId> {
    let (prefix, [bir::PlaceElem::Index(index), ..]) = place
        .projection
        .split_at(dictionary.projection.len().min(place.projection.len()))
    else {
        return None;
    };
    let bir::Operand::Place(read) = index.as_ref() else {
        return None;
    };
    let selector = read.place.local_id().filter(|_| read.place.projection.is_empty())?;
    (place.root == dictionary.root
        && prefix == dictionary.projection.as_slice()
        && (selector == key || copies.contains(&selector)))
    .then_some(selector)
}

/// Whether `place` names a field beside the dictionary's, which the loop can use while it holds the dictionary.
fn beside_dictionary(place: &bir::Place, dictionary: &bir::Place) -> bool {
    place.root == dictionary.root
        && place
            .projection
            .iter()
            .zip(&dictionary.projection)
            .find(|(step, other)| step != other)
            .is_some_and(|pair| {
                matches!(
                    pair,
                    (bir::PlaceElem::Field { name, .. }, bir::PlaceElem::Field { name: other, .. }) if name != other
                )
            })
}

/// Visit every place a statement reads or writes, with the places in its subscripts, in the statements and those
/// nested in their control flow; a closure keeps its own frame. The flag marks a place written or lent exclusively.
fn visit_places(statements: &mut [bir::Statement], visit: &mut impl FnMut(&mut bir::Place, bool)) {
    super::walk_mut(statements, &mut |statement| {
        let mut operands = Vec::new();
        match &mut statement.kind {
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Match { scrutinee, arms },
                place,
            } => {
                operands.push(scrutinee);
                for arm in arms {
                    operands.push(&mut arm.result);
                    operands.extend(arm.guard.as_mut());
                }
                visit_place(place, true, visit);
            }
            bir::StatementKind::Race { arms, destination } => {
                for arm in arms {
                    operands.push(&mut arm.awaitable);
                    operands.push(&mut arm.result);
                }
                if let Some(place) = destination {
                    visit_place(place, true, visit);
                }
            }
            kind => {
                match kind {
                    bir::StatementKind::Assign { place, .. }
                    | bir::StatementKind::TryPropagate { destination: place, .. }
                    | bir::StatementKind::IterNext { destination: place, .. } => visit_place(place, true, visit),
                    bir::StatementKind::Call {
                        destination: Some(place),
                        ..
                    }
                    | bir::StatementKind::Await {
                        destination: Some(place),
                        ..
                    } => visit_place(place, true, visit),
                    _ => {}
                }
                own_operands(kind, &mut operands);
            }
        }
        // An exclusive loan of a place can change it, as a write does.
        for operand in operands {
            if let bir::Operand::Place(read) = operand {
                visit_place(&mut read.place, read.fact == bir::OwnershipFact::MutBorrow, visit);
            }
        }
    });
}

/// Visit a place after the places its subscripts read.
fn visit_place(place: &mut bir::Place, write: bool, visit: &mut impl FnMut(&mut bir::Place, bool)) {
    for step in &mut place.projection {
        let subscripts: Vec<&mut Box<bir::Operand>> = match step {
            bir::PlaceElem::Index(index) => vec![index],
            bir::PlaceElem::Slice { start, end, step } => [start, end, step].into_iter().flatten().collect(),
            _ => Vec::new(),
        };
        for subscript in subscripts {
            if let bir::Operand::Place(read) = subscript.as_mut() {
                visit_place(&mut read.place, false, visit);
            }
        }
    }
    visit(place, write);
}

/// Remove the statements that initialize and release the given key copies, in these statements and those nested in
/// their control flow.
fn remove_copies(statements: &mut Vec<bir::Statement>, copies: &HashSet<bir::LocalId>) {
    if copies.is_empty() {
        return;
    }
    statements.retain(|statement| match &statement.kind {
        bir::StatementKind::Drop { local } => !copies.contains(local),
        bir::StatementKind::Assign { place, .. } => !place
            .local_id()
            .is_some_and(|local| place.projection.is_empty() && copies.contains(&local)),
        _ => true,
    });
    for statement in statements {
        match &mut statement.kind {
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Match { arms, .. },
                ..
            } => {
                for arm in arms {
                    remove_copies(&mut arm.guard_stmts, copies);
                    remove_copies(&mut arm.body_stmts, copies);
                }
            }
            bir::StatementKind::If {
                then_block, else_block, ..
            } => {
                remove_copies(&mut then_block.stmts, copies);
                if let Some(block) = else_block {
                    remove_copies(&mut block.stmts, copies);
                }
            }
            bir::StatementKind::Loop { body } | bir::StatementKind::UnsafeRegion { body, .. } => {
                remove_copies(&mut body.stmts, copies)
            }
            bir::StatementKind::Race { arms, .. } => {
                for arm in arms {
                    remove_copies(&mut arm.body.stmts, copies);
                }
            }
            _ => {}
        }
    }
}

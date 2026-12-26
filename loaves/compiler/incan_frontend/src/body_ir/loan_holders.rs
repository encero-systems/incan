//! The owners each loan holder of a body may still read in place.
//!
//! A value that borrows a local owner reads it later: a generator over a local list, or an iterator a call makes
//! over one, reads the list as it is polled unless building it is the list's last read (generators.md); a partial or
//! closure that borrows its receiver or a capture reads it at each call; a reference a local or a call result holds
//! reads its referent at each use. While any value that carries such a holder is live, the owner is still needed
//! afterward, so last-use liveness must not move the owner into another value at a read before the holder's own last
//! use: that read keeps the copy the program wrote, and the holder goes on reading the original
//! (derives_and_traits.md). With the holder dead, the read moves.

use super::{HashMap, HashSet, IncanType, bir, shared_reads};
use incan_lang::lang::traits::{self, TraitId};

/// Each local that may carry a loan holder, and the owners that holder may read in place.
pub(super) type HeldOwners = HashMap<bir::LocalId, HashSet<bir::LocalId>>;

/// Collect the loan holders of one frame's statements. A generator reads the whole owners named by its first source
/// and its captures; a closure or partial reads the owners it captures by borrow; a call whose result is a
/// generator or iterator reads the whole owners passed to it, and one whose result is a reference reads the owners
/// it borrows; a local bound to a borrow of an owner reads that owner. Any value built from a holder, and a
/// collection a call changes with one, carries the holder's owners too. The walk repeats until nothing is added, so
/// a holder that a loop passes on is found on its next turn.
pub(super) fn held_owners(
    statements: &[bir::Statement],
    owners: &HashSet<bir::LocalId>,
    locals: &[bir::LocalDecl],
) -> HeldOwners {
    let mut held = HeldOwners::new();
    loop {
        let before = held.values().map(HashSet::len).sum::<usize>() + held.len();
        shared_reads::walk(statements, &mut |statement| {
            record(statement, owners, locals, &mut held);
        });
        if held.values().map(HashSet::len).sum::<usize>() + held.len() == before {
            return held;
        }
    }
}

/// Which owners named by a set of operands the value built from them reads in place.
#[derive(Clone, Copy)]
enum Reads {
    /// Every whole owner named: a lazy reader's sources and captures.
    Owners,
    /// The owners named through a borrow: a closure's captures, a reference's referent.
    Borrowed,
    /// None of them; only the holders among the operands pass their owners on.
    Carried,
}

/// Add what one statement makes a holder of, or passes a holder on to.
fn record(
    statement: &bir::Statement,
    owners: &HashSet<bir::LocalId>,
    locals: &[bir::LocalDecl],
    held: &mut HeldOwners,
) {
    match &statement.kind {
        bir::StatementKind::Assign { place, rvalue } => {
            let Some(destination) = whole_local(place) else {
                return;
            };
            let read = match rvalue {
                bir::Rvalue::Generator {
                    source,
                    captured_operands,
                    ..
                } => read_in_place(
                    std::iter::once(source).chain(captured_operands),
                    owners,
                    held,
                    Reads::Owners,
                ),
                bir::Rvalue::Closure { captured_operands, .. } => {
                    read_in_place(captured_operands, owners, held, Reads::Borrowed)
                }
                bir::Rvalue::Use(value) => read_in_place([value], owners, held, Reads::Borrowed),
                bir::Rvalue::Aggregate(_, elements) => read_in_place(arguments(elements), owners, held, Reads::Carried),
                _ => HashSet::new(),
            };
            extend(held, destination, read);
        }
        bir::StatementKind::Call { destination, args, .. } => {
            let result = destination.as_ref().and_then(whole_local).and_then(|local| {
                match locals.get(local.index()).map(|declaration| &declaration.ty) {
                    Some(ty) if is_lazy(ty) => Some((local, Reads::Owners)),
                    Some(IncanType::Ref(_) | IncanType::RefMut(_)) => Some((local, Reads::Borrowed)),
                    _ => None,
                }
            });
            if let Some((result, reads)) = result {
                let read = read_in_place(arguments(args), owners, held, reads);
                extend(held, result, read);
                return;
            }
            // A collection changed with a holder, as `held.append(reader)` changes it, carries that holder.
            let read = read_in_place(arguments(args), owners, held, Reads::Carried);
            for changed in arguments(args).filter_map(|operand| match operand {
                bir::Operand::Place(read) if read.fact == bir::OwnershipFact::MutBorrow => whole_local(&read.place),
                _ => None,
            }) {
                extend(held, changed, read.clone());
            }
        }
        _ => {}
    }
}

/// The owners a set of operands lets a holder read: the owners of the holders among them, and the whole owners they
/// name themselves as `reads` selects.
fn read_in_place<'operand>(
    operands: impl IntoIterator<Item = &'operand bir::Operand>,
    owners: &HashSet<bir::LocalId>,
    held: &HeldOwners,
    reads: Reads,
) -> HashSet<bir::LocalId> {
    let mut read = HashSet::new();
    for operand in operands {
        let bir::Operand::Place(place) = operand else {
            continue;
        };
        let Some(local) = whole_local(&place.place) else {
            continue;
        };
        if let Some(carried) = held.get(&local) {
            read.extend(carried.iter().copied());
        }
        let named = match reads {
            Reads::Owners => true,
            Reads::Borrowed => matches!(place.fact, bir::OwnershipFact::Borrow | bir::OwnershipFact::MutBorrow),
            Reads::Carried => false,
        };
        if named && owners.contains(&local) {
            read.insert(local);
        }
    }
    read
}

/// Add `read` to the owners `local` may carry a holder of.
fn extend(held: &mut HeldOwners, local: bir::LocalId, read: HashSet<bir::LocalId>) {
    if !read.is_empty() {
        held.entry(local).or_default().extend(read);
    }
}

/// The operand of each argument or aggregate element, and each spread's source.
fn arguments(elements: &[bir::ArgumentElement]) -> impl Iterator<Item = &bir::Operand> {
    elements.iter().map(|element| match element {
        bir::ArgumentElement::One(operand) | bir::ArgumentElement::Named { operand, .. } => operand,
        bir::ArgumentElement::Spread(spread) => &spread.source,
    })
}

/// The local a place names as a whole.
fn whole_local(place: &bir::Place) -> Option<bir::LocalId> {
    place.local_id().filter(|_| place.projection.is_empty())
}

/// Whether a value of this type is a generator or an iterator, which reads its source as it is polled.
fn is_lazy(ty: &IncanType) -> bool {
    matches!(ty, IncanType::Generic { base, .. } if base == traits::as_str(TraitId::Iterator) || base == "Generator")
}

//! Loop items lent to their loop: a builtin loop over a list, a set or a dictionary whose body only reads its item
//! binds a reference to each element. A set or dictionary that the loop leaves unchanged is walked in place, and so is
//! the dictionary behind a loop over its keys.

use std::sync::Arc;

use incan_lang::lang::surface::dict_methods::DictMethodId;

use super::match_reads::{lend_locals, lendable_value};
use super::{
    Candidate, CollectionTypeId, FieldTypes, HashMap, HashSet, IncanType, ReadContext, Signatures, argument_uses, bir,
    closure_reads, derived_temporaries_are_read_only, operand_type, place_type, read_only_callee, readonly,
    scalar_projection, uses, walk, walk_frames, walk_neighbors,
};

/// The collection a builtin loop's iterator lends: its root local, the type of the item each poll binds, and whether
/// the collection is hashed.
struct LentIterable {
    root: bir::LocalId,
    item: IncanType,
    hashed: bool,
}

/// The first statements of a builtin loop over a lent collection, and the item its source body reads.
struct ItemPoll<'a> {
    iterator: bir::LocalId,
    /// The local the iterator's poll binds.
    polled: bir::LocalId,
    /// The local the source body reads: the polled one, or the value a loop over `values()` reads by the polled key.
    item: bir::LocalId,
    body: &'a [bir::Statement],
}

impl<'a> ItemPoll<'a> {
    /// Read the builtin poll that starts a loop, and the entry read that follows it in a loop over `values()`.
    fn of(block: &'a bir::Block) -> Option<Self> {
        let (poll, body) = block.stmts.split_first()?;
        let bir::StatementKind::IterNext {
            destination,
            iterator: bir::Operand::Place(cursor),
            protocol: bir::IterProtocol::Builtin,
        } = &poll.kind
        else {
            return None;
        };
        if !destination.projection.is_empty() || !cursor.place.projection.is_empty() {
            return None;
        }
        let (polled, iterator) = (destination.local_id()?, cursor.place.local_id()?);
        let entry = body.split_first().and_then(|(first, rest)| {
            let bir::StatementKind::Assign {
                place,
                rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
            } = &first.kind
            else {
                return None;
            };
            let [bir::PlaceElem::Index(key)] = read.place.projection.as_slice() else {
                return None;
            };
            let entry = read.fact == bir::OwnershipFact::Borrow
                && read.place.local_id() == Some(iterator)
                && place.projection.is_empty()
                && matches!(key.as_ref(), bir::Operand::Place(key) if key.place == bir::Place::from_local(polled));
            entry.then_some((place.local_id()?, rest))
        });
        let (item, body) = entry.unwrap_or((polled, body));
        Some(Self {
            iterator,
            polled,
            item,
            body,
        })
    }

    /// Whether the loop binds the value of each entry rather than the element its iterator yields.
    fn reads_values(&self) -> bool {
        self.item != self.polled
    }
}

/// The items that a loop over a lent list, set or dictionary binds for its source body.
pub(super) fn polled_items(body: &bir::Body, field_types: &FieldTypes) -> HashSet<bir::LocalId> {
    let iterables = lent_iterables(body, field_types);
    let mut items = HashSet::new();
    if iterables.is_empty() {
        return items;
    }
    walk(&body.block.stmts, &mut |statement| {
        if let bir::StatementKind::Loop { body: block } = &statement.kind
            && let Some(poll) = ItemPoll::of(block)
            && iterables.contains_key(&poll.iterator)
        {
            items.insert(poll.item);
        }
    });
    items
}

/// Bind a plain `for` item by reference to its element when the loop only reads it (#1605), instead of copying each
/// element out of its collection. The loop polls a builtin iterator that lends a list, a set or a dictionary, lowering
/// can lend its item in place ([`lendable_value`]), and its body only reads both the item and the collection's root
/// local, so every element stays in place while its reference lives. The item's local becomes an inferred loan, which
/// lowering binds through the collection's checked element loan; for a type parameter item, each instance decides that
/// by its argument (RFC 164).
///
/// A set or dictionary whose root the body only reads can be walked by one native iterator. The iterator temporary's
/// type then becomes a reference to the collection, which tells lowering so; any other loop polls by position, because
/// its body can change what is left to visit. A comprehension in a closure loops in the closure's own frame, by the
/// same rules.
///
/// This runs on final signatures, so no callable's input changes.
pub(super) fn retain_borrowed_loop_items(
    body: &mut bir::Body,
    signatures: &Signatures,
    field_types: &FieldTypes,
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
    walk_keys_in_place(body, signatures, field_types, candidates, closures);
    let iterables = lent_iterables(body, field_types);
    if iterables.is_empty() {
        return;
    }
    let mut lent = Vec::new();
    let mut walked = HashSet::new();
    let mut settle = |statement: &bir::Statement| {
        let bir::StatementKind::Loop { body: block } = &statement.kind else {
            return;
        };
        let Some(poll) = ItemPoll::of(block) else { return };
        let Some(iterable) = iterables.get(&poll.iterator) else {
            return;
        };
        let native = registered_item(&iterable.item, body, field_types);
        let binds = |local: bir::LocalId, origin: bir::LocalOrigin| {
            body.locals.get(local.index()).is_some_and(|local| {
                local.origin == origin
                    && (poll.reads_values() || local.ty == iterable.item)
                    && (native || lendable_value(&local.ty, &body.named_type_identities))
            })
        };
        let context = |local| ReadContext {
            locals: &body.locals,
            signatures,
            field_types,
            candidates,
            closures,
            local,
            cursor: false,
            derived: false,
        };
        let reads = |local, owned_return| {
            if native {
                native_loop_reads(poll.body, &context(local), owned_return)
            } else {
                readonly(poll.body, &context(local))
            }
        };
        if !reads(iterable.root, None) {
            return;
        }
        if iterable.hashed {
            walked.insert(poll.iterator);
            if poll.reads_values() && binds(poll.polled, bir::LocalOrigin::Temporary) {
                lent.push(poll.polled);
            }
        }
        if binds(poll.item, bir::LocalOrigin::UserBinding)
            && reads(poll.item, body.returned_view.is_none().then_some(&body.return_type))
        {
            lent.push(poll.item);
        }
    };
    walk_frames(&body.block.stmts, &mut |frame| walk(frame, &mut settle));
    for local in body.locals.iter_mut().filter(|local| walked.contains(&local.id)) {
        if !matches!(local.ty, IncanType::Ref(_)) {
            local.ty = IncanType::Ref(Box::new(local.ty.clone()));
        }
    }
    lend_locals(body, &lent, signatures, field_types, candidates);
}

/// Require both the frame's exact Rust binding and an available closed Model or Enum layout for its reference.
fn registered_item(ty: &IncanType, body: &bir::Body, fields: &FieldTypes) -> bool {
    let IncanType::Named(name) = ty else { return false };
    let Some(owner) = body.named_type_identities.get(name) else {
        return false;
    };
    let incan_semantics_core::SymbolOrigin::RustCrate(path) = &owner.origin else {
        return false;
    };
    name.split("::").eq(path.iter().map(String::as_str))
        && fields.native_loop_items.get(owner).is_some_and(Option::is_some)
}

/// A shared Rust receiver can have interior effects. Copying an independent scalar or comparing fields observes the
/// item. Only the item may also reach an exactly typed owned destination. Its list root must stay read-only.
fn native_loop_reads(
    statements: &[bir::Statement],
    context: &ReadContext<'_>,
    owned_return: Option<&IncanType>,
) -> bool {
    if !derived_temporaries_are_read_only(statements, context) {
        return false;
    }
    let independent = |value: &bir::Operand| {
        scalar_projection(value, context)
            && matches!(
                operand_type(value, context.locals, context.field_types),
                Some(IncanType::Primitive(_))
            )
    };
    let mut accepted = true;
    walk_neighbors(statements, &mut |statement, next| {
        use bir::StatementKind as S;
        if owned_return.is_some_and(|ty| materializes_item(statement, context, ty)) {
            return;
        }
        accepted &= closure_reads::shared_statement(statement, next, context);
        accepted &= match &statement.kind {
            S::Assign {
                rvalue: bir::Rvalue::Use(value),
                ..
            } => !uses(value, context) || independent(value),
            S::Assign {
                rvalue: bir::Rvalue::Closure { captured_operands, .. },
                ..
            } => !captured_operands.iter().any(|value| uses(value, context)),
            S::Assign {
                rvalue: bir::Rvalue::Match { scrutinee, .. },
                ..
            }
            | S::Assert {
                kind: bir::AssertionKind::Pattern { scrutinee, .. },
                ..
            } => !uses(scrutinee, context) || independent(scrutinee),
            S::Return { value } | S::Break { value } => value
                .as_ref()
                .is_none_or(|value| !uses(value, context) || independent(value)),
            S::Assign {
                rvalue: bir::Rvalue::ResultVariant(variant),
                ..
            } => !uses(&variant.payload, context) || independent(&variant.payload),
            S::Assign {
                rvalue: bir::Rvalue::Aggregate(bir::AggregateKind::OptionSome, elements),
                ..
            } => elements
                .iter()
                .all(|element| !argument_uses(element, context) || element.as_one().is_some_and(&independent)),
            S::Call { callee, args, .. } => args.iter().all(|argument| {
                !argument_uses(argument, context)
                    || argument
                        .as_one()
                        .is_some_and(|value| independent(value) || read_only_callee(callee))
            }),
            _ => true,
        };
    });
    accepted
}

/// A typed destination that owns the whole checked nominal clones it from the shared item at the use site.
/// Borrowed results, field projections and writes keep the normal observation proof.
fn materializes_item(statement: &bir::Statement, context: &ReadContext<'_>, return_type: &IncanType) -> bool {
    let (operand, expected) = match &statement.kind {
        bir::StatementKind::Return { value: Some(value) } => (value, return_type),
        bir::StatementKind::Assign { place, rvalue } => {
            let Some(destination) = place.local_id().and_then(|id| context.locals.get(id.index())) else {
                return false;
            };
            if !place.projection.is_empty() || destination.origin != bir::LocalOrigin::Temporary {
                return false;
            }
            match rvalue {
                bir::Rvalue::Aggregate(bir::AggregateKind::OptionSome, elements) => {
                    let (Some([ty]), [payload]) = (
                        destination.ty.collection_arguments(CollectionTypeId::Option),
                        elements.as_slice(),
                    ) else {
                        return false;
                    };
                    let Some(value) = payload.as_one() else { return false };
                    (value, ty)
                }
                bir::Rvalue::ResultVariant(variant) => {
                    let Some([ok, err]) = destination.ty.collection_arguments(CollectionTypeId::Result) else {
                        return false;
                    };
                    let expected = match variant.kind {
                        bir::ResultVariantKind::Ok => ok,
                        bir::ResultVariantKind::Err => err,
                    };
                    (&variant.payload, expected)
                }
                _ => return false,
            }
        }
        _ => return false,
    };
    matches!(operand, bir::Operand::Place(read)
        if read.place.local_id() == Some(context.local)
            && read.place.projection.is_empty()
            && matches!(read.fact, bir::OwnershipFact::Move | bir::OwnershipFact::Clone)
            && context.locals[context.local.index()].ty == *expected)
}

/// The temporaries initialized by lending a list, a set or a dictionary. A builtin loop's iterator is one of them when
/// the loop neither takes nor changes its items.
fn lent_iterables(body: &bir::Body, field_types: &FieldTypes) -> HashMap<bir::LocalId, LentIterable> {
    let locals = &body.locals;
    let mut iterators = HashMap::new();
    let mut lend = |statement: &bir::Statement| {
        if let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
        } = &statement.kind
            && place.projection.is_empty()
            && read.fact == bir::OwnershipFact::Borrow
            && let (Some(iterator), Some(root)) = (place.local_id(), read.place.local_id())
            && locals
                .get(iterator.index())
                .is_some_and(|local| local.origin == bir::LocalOrigin::Temporary)
            && let Some(ty) = place_type(&read.place, locals, field_types)
            // A collection reached through a reference keeps its elements in place as an owned one does.
            && let owner = if let IncanType::Ref(inner) = &ty { inner.as_ref() } else { &ty }
            && let Some((kind, [item, ..])) = owner.collection()
            && let Some(hashed) = match kind {
                CollectionTypeId::List => Some(false),
                CollectionTypeId::Set | CollectionTypeId::Dict => Some(true),
                _ => None,
            }
        {
            iterators.insert(
                iterator,
                LentIterable {
                    root,
                    item: item.clone(),
                    hashed,
                },
            );
        }
    };
    walk_frames(&body.block.stmts, &mut |frame| walk(frame, &mut lend));
    iterators
}

/// Turn a loop over `table.keys()` into a loop over `table` itself when its body only reads the table's root local. The
/// loop then sees the same keys, and nothing collects them into a list first.
fn walk_keys_in_place(
    body: &mut bir::Body,
    signatures: &Signatures,
    field_types: &FieldTypes,
    candidates: &HashSet<Candidate>,
    closures: &HashSet<bir::LocalId>,
) {
    let mut loops = HashMap::new();
    walk_frames(&body.block.stmts, &mut |frame| {
        walk_neighbors(frame, &mut |statement, _next| {
            if let bir::StatementKind::Loop { body: block } = &statement.kind
                && let Some(poll) = ItemPoll::of(block)
            {
                loops.insert(poll.iterator, poll.body);
            }
        });
    });
    let mut views = HashMap::new();
    let mut view = |statement: &bir::Statement, next: Option<&bir::Statement>| {
        if let Some((table, keys)) = key_list(statement)
            && let Some(iterator) = next.and_then(|next| taken_iterator(next, keys))
            && let Some(statements) = loops.get(&iterator)
            && let Some(root) = table.local_id()
            && let Some(ty) = place_type(table, &body.locals, field_types)
            && readonly(
                statements,
                &ReadContext {
                    locals: &body.locals,
                    signatures,
                    field_types,
                    candidates,
                    closures,
                    local: root,
                    cursor: false,
                    derived: false,
                },
            )
        {
            views.insert(keys, (iterator, ty));
        }
    };
    walk_frames(&body.block.stmts, &mut |frame| walk_neighbors(frame, &mut view));
    if views.is_empty() {
        return;
    }
    for (iterator, ty) in views.values() {
        if let Some(local) = body.locals.get_mut(iterator.index()) {
            local.ty = if let IncanType::Ref(owner) = ty {
                owner.as_ref().clone()
            } else {
                ty.clone()
            };
        }
    }
    iterate_tables(&mut Arc::make_mut(&mut body.block).stmts, &views);
}

/// The dictionary and the list temporary of a statement that collects a dictionary's keys.
fn key_list(statement: &bir::Statement) -> Option<(&bir::Place, bir::LocalId)> {
    let bir::StatementKind::Call {
        destination: Some(destination),
        callee: bir::Callee::Method(target),
        args,
        ..
    } = &statement.kind
    else {
        return None;
    };
    let [receiver] = args.as_slice() else { return None };
    let bir::Operand::Place(table) = receiver.as_one()? else {
        return None;
    };
    (target.builtin_dict() == Some(DictMethodId::Keys)
        && destination.projection.is_empty()
        && table.fact == bir::OwnershipFact::Borrow)
        .then_some((&table.place, destination.local_id()?))
}

/// The iterator a statement starts by taking the whole list `keys`.
fn taken_iterator(statement: &bir::Statement, keys: bir::LocalId) -> Option<bir::LocalId> {
    let bir::StatementKind::Assign {
        place,
        rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
    } = &statement.kind
    else {
        return None;
    };
    (place.projection.is_empty() && read.fact == bir::OwnershipFact::Move && read.place == bir::Place::from_local(keys))
        .then_some(place.local_id()?)
}

/// Start each selected loop's iterator from its table and remove the key list the loop took, with its drop.
fn iterate_tables(statements: &mut Vec<bir::Statement>, views: &HashMap<bir::LocalId, (bir::LocalId, IncanType)>) {
    let mut table = None;
    statements.retain_mut(|statement| {
        if let Some((place, keys)) = key_list(statement)
            && views.contains_key(&keys)
        {
            table = Some((place.clone(), keys));
            return false;
        }
        if let Some((_, keys)) = &table
            && taken_iterator(statement, *keys).is_some()
            && let Some((place, _)) = table.take()
            && let bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Use(source),
                ..
            } = &mut statement.kind
        {
            *source = bir::Operand::place(place, bir::OwnershipFact::Borrow, false);
        }
        !matches!(&statement.kind, bir::StatementKind::Drop { local } if views.contains_key(local))
    });
    for statement in statements {
        for (nested, _deferred) in super::ended_loans::nested_lists(&mut statement.kind) {
            iterate_tables(nested, views);
        }
    }
}

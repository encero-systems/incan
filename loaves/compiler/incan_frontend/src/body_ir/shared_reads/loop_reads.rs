//! Loop items lent to their loop: a builtin loop over a list, a set or a dictionary whose body only reads its item
//! binds a reference to each element. A loop over a lent set or dictionary is walked in place.

use super::lookup_reads::Frame;
use super::match_reads::{lend_locals, lendable_value};
use super::{
    Candidate, CollectionTypeId, FieldTypes, HashMap, HashSet, IncanType, ReadContext, Signatures, argument_uses, bir,
    closure_reads, derived_temporaries_are_read_only, entry_walks, operand_type, place_type, read_only_callee,
    readonly, scalar_projection, table_views, uses, walk, walk_frames, walk_neighbors,
};

/// The collection a builtin loop's iterator lends: its root local (none for a static), the type of the item each poll
/// binds, and whether the collection is hashed.
struct LentIterable {
    root: Option<bir::LocalId>,
    item: IncanType,
    hashed: bool,
}

/// The first statements of a builtin loop over a lent collection, and the item its source body reads.
pub(super) struct ItemPoll<'a> {
    pub(super) iterator: bir::LocalId,
    /// The local the iterator's poll binds.
    pub(super) polled: bir::LocalId,
    /// The local the source body reads: the polled one, or the value a loop over `values()` reads by the polled key.
    item: bir::LocalId,
    body: &'a [bir::Statement],
}

impl<'a> ItemPoll<'a> {
    /// Read the builtin poll that starts a loop, and the entry read that follows it in a loop over `values()`.
    pub(super) fn of(block: &'a bir::Block) -> Option<Self> {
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
    pub(super) fn reads_values(&self) -> bool {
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
            && iterables
                .get(&poll.iterator)
                .is_some_and(|iterable| iterable.root.is_some())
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
/// Every loop over a lent set or dictionary is walked by one native iterator, which visits each entry once. The
/// iterator temporary's type becomes a reference to the collection, which tells lowering so. The loop holds that
/// reference until it ends, so a body that changes the collection is refused when its native body is checked, as it
/// was while such a loop polled by position. A comprehension in a closure loops in the closure's own frame, by the same
/// rules; so does a loop in an async or generator body and in a lowering-derived instance, whose items stay copies.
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
        entry_walks::walk_changed_entries(body, field_types);
        let iterables = lent_iterables(body, field_types);
        walk_hashed_loops(body, &iterables);
        entry_walks::read_walked_entries(body, field_types);
        return;
    }
    let read = table_views::read_tables(&Frame {
        body,
        signatures,
        field_types,
        candidates,
        closures,
    });
    if let Some(read) = read {
        *body = read;
    }
    let changed = entry_walks::walk_changed_entries(body, field_types);
    let iterables = lent_iterables(body, field_types);
    if iterables.is_empty() && changed.is_empty() {
        return;
    }
    walk_hashed_loops(body, &iterables);
    let mut lent = Vec::new();
    let mut settle = |statement: &bir::Statement| {
        let bir::StatementKind::Loop { body: block } = &statement.kind else {
            return;
        };
        let Some(poll) = ItemPoll::of(block) else { return };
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
        // A loop that changes the values of its dictionary is lent each key, which its body only reads.
        if let Some(key) = changed.get(&poll.iterator) {
            let lendable = body
                .locals
                .get(poll.polled.index())
                .is_some_and(|local| local.ty == *key && lendable_value(&local.ty, &body.named_type_identities));
            if lendable && readonly(poll.body, &context(poll.polled)) {
                lent.push(poll.polled);
            }
            return;
        }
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
        let reads = |local, owned_return| {
            if native {
                native_loop_reads(poll.body, &context(local), owned_return)
            } else {
                readonly(poll.body, &context(local))
            }
        };
        let Some(root) = iterable.root else { return };
        if !reads(root, None) {
            return;
        }
        // A loop over `items()` polls its key straight into the key binding, which is lent as a polled key is.
        if iterable.hashed
            && poll.reads_values()
            && (binds(poll.polled, bir::LocalOrigin::Temporary) || binds(poll.polled, bir::LocalOrigin::UserBinding))
        {
            lent.push(poll.polled);
        }
        // A search in a dictionary's values reads each one through a temporary.
        if (binds(poll.item, bir::LocalOrigin::UserBinding)
            || (poll.reads_values() && binds(poll.item, bir::LocalOrigin::Temporary)))
            && reads(poll.item, body.returned_view.is_none().then_some(&body.return_type))
        {
            lent.push(poll.item);
        }
    };
    walk_frames(&body.block.stmts, &mut |frame| walk(frame, &mut settle));
    lend_locals(body, &lent, signatures, field_types, candidates);
    entry_walks::read_walked_entries(body, field_types);
}

/// Type the iterator of each loop over a lent set or dictionary as a reference to it, so that lowering walks it.
fn walk_hashed_loops(body: &mut bir::Body, iterables: &HashMap<bir::LocalId, LentIterable>) {
    let mut walked = HashSet::new();
    walk_frames(&body.block.stmts, &mut |frame| {
        walk(frame, &mut |statement| {
            if let bir::StatementKind::Loop { body: block } = &statement.kind
                && let Some(poll) = ItemPoll::of(block)
                && iterables.get(&poll.iterator).is_some_and(|iterable| iterable.hashed)
            {
                walked.insert(poll.iterator);
            }
        })
    });
    for local in body.locals.iter_mut().filter(|local| walked.contains(&local.id)) {
        if !matches!(local.ty, IncanType::Ref(_)) {
            local.ty = IncanType::Ref(Box::new(local.ty.clone()));
        }
    }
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
            && let Some(iterator) = place.local_id()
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
                    root: read.place.local_id(),
                    item: item.clone(),
                    hashed,
                },
            );
        }
    };
    walk_frames(&body.block.stmts, &mut |frame| walk(frame, &mut lend));
    iterators
}

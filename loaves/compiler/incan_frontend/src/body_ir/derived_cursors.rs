//! Borrow read-only cursors and recognize owned paths that can extract their selected children.

use super::{BodyBuilder, CollectionTypeId, HashMap, HashSet, IncanType, bir, match_, shared_reads};
use incan_lang::lang::builtins::BuiltinFnId;

impl BodyBuilder<'_, '_> {
    /// Keep a cursor initialized by an effect-free Clone borrowed when its selection never leaves by value.
    /// An owning selection keeps its frame and supplies list payloads that last-use analysis can consume.
    pub(super) fn settle_derived_cursors(&mut self, statements: &mut [bir::Statement]) -> HashSet<bir::LocalId> {
        let mut owned_payloads = HashSet::new();
        if self.unobservable_clone_calls.is_empty() || !self.type_parameters.is_empty() {
            return owned_payloads;
        }
        let mut initializers = HashMap::new();
        shared_reads::walk(statements, &mut |statement| {
            if let bir::StatementKind::Call {
                destination: Some(destination),
                args,
                ..
            } = &statement.kind
                && self.unobservable_clone_calls.contains(&statement.span)
                && let [bir::ArgumentElement::One(bir::Operand::Place(source))] = args.as_slice()
                && let Some(local) = whole_local(destination)
            {
                initializers.insert(local, source.place.clone());
            }
        });
        let mut cursors = Vec::new();
        shared_reads::walk(statements, &mut |statement| {
            let Some((cursor, value)) = local_assignment(statement) else {
                return;
            };
            let Some(clone) = expression_place(value).and_then(whole_local) else {
                return;
            };
            if let Some(source) = initializers.get(&clone)
                && self.locals[cursor.index()].origin == bir::LocalOrigin::UserBinding
                && matches!(self.locals[cursor.index()].ty, IncanType::Named(_))
            {
                cursors.push((cursor, clone, source.clone()));
            }
        });
        if cursors.is_empty() {
            return owned_payloads;
        }
        let places = crate::typechecker::LendingPlaces::new(&[self.type_info]);
        for (cursor, clone, source) in cursors {
            let payloads = cursor_payloads(statements, cursor, &self.locals);
            let mut proof = CursorLoan {
                cursor,
                clone,
                source: &source,
                payloads,
                places: &places,
                locals: &self.locals,
                initialized: 0,
                replacements: 0,
                clone_reads: 0,
                owns_result: false,
                accepted: true,
            };
            shared_reads::walk(statements, &mut |statement| {
                proof.observe(statement, self.unobservable_clone_calls.contains(&statement.span));
            });
            if proof.accepted && proof.initialized == 1 && proof.clone_reads == 1 && proof.replacements != 0 {
                let payloads = proof.payloads;
                if proof.owns_result {
                    owned_payloads.extend(payloads);
                } else {
                    self.retain_cursor_loan(statements, cursor, clone, source, &payloads);
                }
            }
        }
        owned_payloads
    }

    /// Retain the checked source just as an indexed alias retains its owner. Changing one reference slot leaves
    /// the root and every selected referent intact, so later last-use settlement can keep their storage alive.
    fn retain_cursor_loan(
        &mut self,
        statements: &mut [bir::Statement],
        cursor: bir::LocalId,
        clone: bir::LocalId,
        source: bir::Place,
        payloads: &HashSet<bir::LocalId>,
    ) {
        for local in [cursor, clone].into_iter().chain(payloads.iter().copied()) {
            let declaration = &mut self.locals[local.index()];
            declaration.ty = IncanType::Ref(Box::new(declaration.ty.clone()));
            self.indexed_alias_sources.insert(local, source.clone());
        }
        shared_reads::walk_mut(statements, &mut |statement| match &mut statement.kind {
            bir::StatementKind::Call {
                destination: Some(destination),
                ..
            } if whole_local(destination) == Some(clone) => {
                statement.kind = bir::StatementKind::Assign {
                    place: destination.clone(),
                    rvalue: bir::Rvalue::Use(bir::Operand::place(source.clone(), bir::OwnershipFact::Borrow, false)),
                };
            }
            bir::StatementKind::Assign {
                place,
                rvalue: bir::Rvalue::Use(bir::Operand::Place(value)),
            } if whole_local(place) == Some(cursor) => {
                value.fact = bir::OwnershipFact::Borrow;
                value.last_use = false;
            }
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Match { arms, .. },
                ..
            } => {
                for arm in arms {
                    shared_reads::match_reads::lend_payload_bindings(&mut arm.pattern, payloads);
                }
            }
            _ => {}
        });
    }
}

/// A prospective cursor loan and the checked operations that must preserve its storage.
struct CursorLoan<'a, 'facts> {
    cursor: bir::LocalId,
    clone: bir::LocalId,
    source: &'a bir::Place,
    payloads: HashSet<bir::LocalId>,
    places: &'a crate::typechecker::LendingPlaces<'facts>,
    locals: &'a [bir::LocalDecl],
    initialized: usize,
    replacements: usize,
    clone_reads: usize,
    owns_result: bool,
    accepted: bool,
}

impl CursorLoan<'_, '_> {
    /// Prove that a statement observes the selection, initializes it once, or selects another payload in the same tree.
    fn observe(&mut self, statement: &bir::Statement, copies_selection: bool) {
        use bir::{OperandAccess, StorageAccess};
        if let Some((local, value)) = local_assignment(statement)
            && local == self.cursor
        {
            if expression_place(value).and_then(whole_local) == Some(self.clone) {
                self.initialized += 1;
            } else if expression_place(value).is_some_and(|place| {
                place.local_id().is_some_and(|root| self.payloads.contains(&root))
                    && matches!(place.projection.as_slice(), [bir::PlaceElem::Index(_)])
            }) {
                self.replacements += 1;
            } else {
                self.accepted = false;
            }
        }
        if matches!(
            statement.kind,
            bir::StatementKind::Await { .. } | bir::StatementKind::Race { .. } | bir::StatementKind::Yield { .. }
        ) {
            self.accepted = false;
        }
        statement.kind.visit_storage_accesses(|access| match access {
            StorageAccess::Destination(assigned) => {
                self.accepted &= !self.places.overlaps(self.source, assigned, self.locals)
                    && assigned.local_id().is_none_or(|root| {
                        !self.payloads.contains(&root) && (root != self.cursor || local_assignment(statement).is_some())
                    });
            }
            StorageAccess::Operand(bir::Operand::Place(value), usage) => {
                if matches!(usage, OperandAccess::Move | OperandAccess::Write)
                    && self.places.overlaps(self.source, &value.place, self.locals)
                {
                    self.accepted = false;
                }
                if let Some(root) = value.place.local_id() {
                    if root == self.clone {
                        self.clone_reads += 1;
                        self.accepted &= local_assignment(statement).is_some_and(|(local, _)| local == self.cursor);
                    } else if root == self.cursor {
                        let returns_selection = returns_cursor_selection(&statement.kind, value);
                        self.accepted &= returns_selection || observes_cursor(&statement.kind, value);
                        self.owns_result |= copies_selection || returns_selection;
                    } else if self.payloads.contains(&root) {
                        self.accepted &= reads_payload(&statement.kind, value, self.cursor);
                    }
                }
            }
            StorageAccess::Unsupported => self.accepted = false,
            _ => {}
        });
    }
}

/// Collect the list payloads of a matched selection. Each arm's local is distinct from every other binding.
fn cursor_payloads(
    statements: &[bir::Statement],
    cursor: bir::LocalId,
    locals: &[bir::LocalDecl],
) -> HashSet<bir::LocalId> {
    let owner = &locals[cursor.index()].ty;
    let mut payloads = HashSet::new();
    shared_reads::walk(statements, &mut |statement| {
        if let bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Match { scrutinee, arms },
            ..
        } = &statement.kind
            && expression_place(scrutinee).and_then(whole_local) == Some(cursor)
        {
            for arm in arms {
                match_::visit_pattern_bindings(&arm.pattern, &mut |binding| {
                    if binding.fact != bir::OwnershipFact::MutBorrow
                        && locals[binding.local.index()]
                            .ty
                            .collection_arguments(CollectionTypeId::List)
                            == Some(std::slice::from_ref(owner))
                    {
                        payloads.insert(binding.local);
                    }
                });
            }
        }
    });
    payloads
}

/// An ordinary read observes the matched subject or calls a checked shared method on that exact subject.
fn observes_cursor(kind: &bir::StatementKind, read: &bir::PlaceOperand) -> bool {
    if read.fact != bir::OwnershipFact::Borrow || !read.place.projection.is_empty() {
        return false;
    }
    match kind {
        bir::StatementKind::Assign {
            rvalue:
                bir::Rvalue::Match {
                    scrutinee: bir::Operand::Place(subject),
                    ..
                },
            ..
        } => std::ptr::eq(read, subject),
        bir::StatementKind::Call {
            callee: bir::Callee::Method(_),
            args,
            ..
        } => {
            matches!(args.first(), Some(bir::ArgumentElement::One(bir::Operand::Place(receiver))) if std::ptr::eq(read, receiver))
        }
        _ => false,
    }
}

/// A whole cursor returned as its value must keep the selection owned until the return takes it.
fn returns_cursor_selection(kind: &bir::StatementKind, read: &bir::PlaceOperand) -> bool {
    read.place.projection.is_empty()
        && matches!(read.fact, bir::OwnershipFact::Move | bir::OwnershipFact::Clone)
        && matches!(kind, bir::StatementKind::Return { value: Some(bir::Operand::Place(returned)) }
            if std::ptr::eq(read, returned))
}

/// A list payload may be measured in place or supply the indexed child for the next cursor selection.
fn reads_payload(kind: &bir::StatementKind, read: &bir::PlaceOperand, cursor: bir::LocalId) -> bool {
    match kind {
        bir::StatementKind::Assign { place, .. } => {
            whole_local(place) == Some(cursor) && matches!(read.place.projection.as_slice(), [bir::PlaceElem::Index(_)])
        }
        bir::StatementKind::Call {
            callee: bir::Callee::Function(bir::CallableTarget::Named(target)),
            ..
        } => target.builtin == Some(BuiltinFnId::Len) && read.place.projection.is_empty(),
        _ => false,
    }
}

/// A whole-local initialization or replacement of its slot.
fn local_assignment(statement: &bir::Statement) -> Option<(bir::LocalId, &bir::Operand)> {
    if let bir::StatementKind::Assign {
        place,
        rvalue: bir::Rvalue::Use(value),
    } = &statement.kind
    {
        Some((whole_local(place)?, value))
    } else {
        None
    }
}

/// The place selected by a value operand.
fn expression_place(value: &bir::Operand) -> Option<&bir::Place> {
    match value {
        bir::Operand::Place(value) => Some(&value.place),
        _ => None,
    }
}

/// The exact local slot, with no projected storage.
fn whole_local(place: &bir::Place) -> Option<bir::LocalId> {
    place.projection.is_empty().then(|| place.local_id()).flatten()
}

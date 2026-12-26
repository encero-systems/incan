//! Backward liveness over one finished body (#1604).
//!
//! A whole-owner read that copies its owner transfers it instead when no statement on any path after the read reads
//! that owner again. The analysis walks the structured statements backward, joins the paths of an `If`, a `Match` and
//! a race, and iterates a `Loop` to a fixed point, so a value read once on each branch transfers where the textual
//! countdown copied it. A loop's back edge and exits keep the values those paths need. The pass only turns
//! candidates into transfers and leaves explicit transfers intact. A writable pattern loan can become a transfer
//! when its arm has exclusive use of the carrier and no later path needs it. A payload of an input is only marked here
//! as read for the last time: it leaves the input when the shared-read settlement finds that the frame owns it.
//!
//! The pass is the one source of last-use facts for fields read out of a local model, by a read or by a nominal
//! pattern's field binding. The builder records which owner and field may part ([`BodyBuilder::source_place_operand`])
//! and always copies; the copy becomes a transfer here when nothing reads the owner afterward. Inside a loop the owner
//! must be declared in that loop, so each round reads a value of its own.

use super::{BodyBuilder, CanonicalSymbolId, HashMap, HashSet, IncanType, TypeCheckInfo, bir, shared_reads};

/// Locals some statement on some later path still reads.
type Live = HashSet<bir::LocalId>;

/// Live sets a `Break` and a `Continue` of one enclosing loop continue with.
struct LoopExits {
    after: Live,
    head: Live,
}

/// The most recent non-mutating transfer for a loop block inside another loop.
struct LoopTransfer {
    after: Live,
    head: Live,
}

/// Follow accesses that can distinguish a writable pattern loan from an owned payload.
struct PatternLoan {
    carrier: bir::LocalId,
    binding: bir::LocalId,
    carrier_accessed: bool,
}

/// One frame's analysis state: the function body itself, or one closure or generator body inside it.
struct Liveness<'a> {
    /// Owners the frame holds by value, whose copied whole read may transfer.
    owners: &'a HashSet<bir::LocalId>,
    /// A consuming closure owns exactly its value captures; caller loans remain outside this set.
    owned_captures: Live,
    /// Owner and field of the copied field reads that may transfer.
    fields: &'a HashSet<(bir::LocalId, CanonicalSymbolId)>,
    /// Unguarded carrier payloads that may transfer at the carrier's last use on the successful arm.
    patterns: &'a HashSet<bir::LocalId>,
    /// The payloads among `patterns` whose carrier is an input, which the frame may turn out to borrow.
    input_payloads: &'a HashSet<bir::LocalId>,
    /// Explicit derived Clone calls that may become moves when their owners are dead.
    unobservable_clones: &'a HashSet<super::HirSourceSpan>,
    /// List payloads an owned cursor can take its final selection from without observing their contents again.
    cursor_payloads: &'a HashSet<bir::LocalId>,
    /// Evaluated indexed aliases retain their physical roots while their reference locals are in use.
    indexed_alias_sources: &'a HashMap<bir::LocalId, bir::Place>,
    /// The owners each loan holder may read in place, which stay in use while a value carrying the holder is live.
    held_owners: &'a super::loan_holders::HeldOwners,
    /// Checked call inputs that may supply an independent value if a later phase settles an owning slot.
    facts: &'a TypeCheckInfo,
    /// Enclosing loops of the statement being visited, innermost last.
    loops: Vec<LoopExits>,
    /// Frame-local block addresses, valid while the structured statements remain in this frame.
    loop_transfers: HashMap<*const bir::Block, LoopTransfer>,
    /// Loans of enclosing arms that might transfer their writable pattern's single payload.
    pattern_loans: Vec<PatternLoan>,
    /// Locals still read after the frame returns: a closure's captures, since it may run again.
    exit: Live,
    /// Whether facts are rewritten. A loop's fixed-point rounds only compute live sets.
    apply: bool,
}

impl<'type_info, 'source> BodyBuilder<'type_info, 'source> {
    /// Transfer each owner at the read no later statement follows on any path, instead of copying it there.
    ///
    /// An owner is a non-Copy value this frame holds by value in a source binding, an owned parameter or a temporary:
    /// including a capture transferred into a consuming Callable. A receiver, caller-owned parameter storage,
    /// borrowed iteration item, reusable capture or unresolved reference never grants a transfer. Its scope-exit drop
    /// stays, and rustc elaborates it to the paths that still own the value (DD-0018).
    pub(in crate::body_ir) fn transfer_at_last_reads(&mut self, statements: &mut [bir::Statement]) {
        let cursor_payloads = self.settle_derived_cursors(statements);
        let owners = self
            .locals
            .iter()
            .filter(|local| {
                matches!(
                    local.origin,
                    bir::LocalOrigin::UserBinding | bir::LocalOrigin::Parameter | bir::LocalOrigin::Temporary
                ) || local.origin == bir::LocalOrigin::Captured && self.owned_parameters.contains(&local.id)
            })
            .filter(|local| !matches!(local.ty, IncanType::Ref(_)) && !self.reads_as_copy(&local.ty))
            .filter(|local| !self.is_borrowed_parameter(local.id) && !self.borrowed_iteration_items.contains(&local.id))
            .map(|local| local.id)
            .collect::<HashSet<_>>();
        if owners.is_empty() {
            return;
        }
        let held_owners = super::loan_holders::held_owners(statements, &owners, &self.locals);
        let mut liveness = Liveness {
            owners: &owners,
            owned_captures: Live::new(),
            fields: &self.field_transfer_candidates,
            patterns: &self.pattern_transfer_candidates,
            input_payloads: &self.input_payload_candidates,
            unobservable_clones: &self.unobservable_clone_calls,
            cursor_payloads: &cursor_payloads,
            indexed_alias_sources: &self.indexed_alias_sources,
            held_owners: &held_owners,
            facts: self.type_info,
            loops: Vec::new(),
            loop_transfers: HashMap::new(),
            pattern_loans: Vec::new(),
            exit: Live::new(),
            apply: true,
        };
        let mut live = Live::new();
        liveness.block(statements, &mut live);
    }
}

impl Liveness<'_> {
    /// Visit a statement list backward. `live` enters as the set after the list and leaves as the set before it.
    fn block(&mut self, statements: &mut [bir::Statement], live: &mut Live) {
        for statement in statements.iter_mut().rev() {
            self.statement(statement, live);
        }
    }

    /// Visit one statement backward. A `Return`, `Break` or `Continue` first resets `live` to the set its exit
    /// continues with, and an `IterNext` adds what is read after the loop; then the statement's write, nested control
    /// flow and own operands apply.
    fn statement(&mut self, statement: &mut bir::Statement, live: &mut Live) {
        match &statement.kind {
            bir::StatementKind::Return { .. } => *live = self.exit.clone(),
            bir::StatementKind::Break { .. } => {
                if let Some(exits) = self.loops.last() {
                    *live = exits.after.clone();
                }
            }
            // An exhausted iterator leaves the loop here, so everything read after the loop is still read.
            bir::StatementKind::IterNext { .. } => {
                if let Some(exits) = self.loops.last() {
                    live.extend(exits.after.iter().copied());
                }
            }
            bir::StatementKind::Continue => {
                if let Some(exits) = self.loops.last() {
                    *live = exits.head.clone();
                }
            }
            bir::StatementKind::Assert {
                kind: bir::AssertionKind::Pattern { pattern, .. },
                ..
            } => bind_pattern(pattern, live),
            _ => {}
        }
        self.write(&statement.kind, live);
        self.replace_last_clone(statement, live);
        self.nested(&mut statement.kind, live);
        self.reads(statement, live);
    }

    /// A whole-local destination ends the value it replaces. A projected write keeps its owner read: the owner must
    /// still hold a value when the statement stores into it.
    fn write(&mut self, kind: &bir::StatementKind, live: &mut Live) {
        let destination = match kind {
            bir::StatementKind::Assign { place, .. }
            | bir::StatementKind::TryPropagate { destination: place, .. }
            | bir::StatementKind::IterNext { destination: place, .. } => Some(place),
            bir::StatementKind::Call { destination, .. }
            | bir::StatementKind::Await { destination, .. }
            | bir::StatementKind::Race { destination, .. } => destination.as_ref(),
            _ => None,
        };
        let Some(place) = destination else {
            return;
        };
        let Some(local) = place.local_id() else {
            self.read_projection(place, live);
            return;
        };
        if place.projection.is_empty() {
            self.observe_pattern_access(local);
            live.remove(&local);
        } else {
            self.read_place(place, live);
        }
    }

    /// Visit the control flow a statement runs after its own operands, joining the paths it selects between.
    fn nested(&mut self, kind: &mut bir::StatementKind, live: &mut Live) {
        match kind {
            bir::StatementKind::If {
                then_block, else_block, ..
            } => {
                let mut otherwise = live.clone();
                self.block(&mut then_block.stmts, live);
                if let Some(block) = else_block {
                    self.block(&mut block.stmts, &mut otherwise);
                }
                live.extend(otherwise);
            }
            bir::StatementKind::Loop { body } => self.repeated(body, live),
            bir::StatementKind::UnsafeRegion { body, .. } => self.block(&mut body.stmts, live),
            bir::StatementKind::Race { arms, .. } => {
                let after = std::mem::take(live);
                for arm in arms {
                    let mut selected = after.clone();
                    self.read(&mut arm.result, &mut selected, &Live::new());
                    self.block(&mut arm.body.stmts, &mut selected);
                    selected.remove(&arm.binding);
                    live.extend(selected);
                }
            }
            bir::StatementKind::Assign { rvalue, .. } => match rvalue {
                bir::Rvalue::Match { scrutinee, arms } => self.arms(scrutinee, arms, live),
                bir::Rvalue::Closure {
                    body,
                    captured_operands,
                    ..
                } => {
                    let owned: Live = if body.consumes_environment {
                        body.capture_locals.iter().copied().zip(captured_operands).filter_map(|(local, value)| {
                            matches!(value, bir::Operand::Place(read) if matches!(read.fact, bir::OwnershipFact::Move | bir::OwnershipFact::Clone))
                                .then_some(local)
                        }).collect()
                    } else {
                        Live::new()
                    };
                    let exit = body
                        .capture_locals
                        .iter()
                        .copied()
                        .filter(|local| !owned.contains(local))
                        .collect();
                    let mut frame = self.frame(exit);
                    frame.owned_captures = owned;
                    let mut inner = frame.exit.clone();
                    frame.read(&mut body.result, &mut inner, &Live::new());
                    frame.block(&mut body.stmts, &mut inner);
                }
                bir::Rvalue::Generator { body, .. } => {
                    let exit = body.capture_locals.iter().copied().collect();
                    let mut frame = self.frame(exit);
                    let mut inner = frame.exit.clone();
                    frame.block(&mut body.stmts, &mut inner);
                }
                _ => {}
            },
            _ => {}
        }
    }

    /// Keep a nested frame's loans and reusable captures alive independently of its enclosing frame. A consuming
    /// closure separately records only the value captures it owns, which may transfer at their own last read.
    fn frame(&self, mut exit: Live) -> Liveness<'_> {
        let captured_alias_roots = exit
            .iter()
            .filter_map(|local| self.alias_root(*local))
            .collect::<Vec<_>>();
        exit.extend(captured_alias_roots);
        Liveness {
            owners: self.owners,
            owned_captures: Live::new(),
            fields: self.fields,
            patterns: self.patterns,
            input_payloads: self.input_payloads,
            unobservable_clones: self.unobservable_clones,
            cursor_payloads: self.cursor_payloads,
            indexed_alias_sources: self.indexed_alias_sources,
            held_owners: self.held_owners,
            facts: self.facts,
            loops: Vec::new(),
            loop_transfers: HashMap::new(),
            pattern_loans: Vec::new(),
            exit,
            apply: self.apply,
        }
    }

    /// Replace a proven effect-free Clone with a transfer only on paths that have finished using the original.
    /// The fixed-point rounds see the same owner read before and after the rewrite.
    fn replace_last_clone(&self, statement: &mut bir::Statement, live: &Live) {
        if !self.apply || !self.unobservable_clones.contains(&statement.span) {
            return;
        }
        let bir::StatementKind::Call {
            args,
            destination: Some(destination),
            ..
        } = &statement.kind
        else {
            return;
        };
        let [bir::ArgumentElement::One(bir::Operand::Place(read))] = args.as_slice() else {
            return;
        };
        let Some(owner) = read.place.local_id() else {
            return;
        };
        if !live.contains(&owner) && !self.read_by_live_holder(owner, live) && self.transfers_owner(owner, &read.place)
        {
            statement.kind = bir::StatementKind::Assign {
                place: destination.clone(),
                rvalue: bir::Rvalue::Use(bir::Operand::place(read.place.clone(), bir::OwnershipFact::Move, true)),
            };
        }
    }

    /// Join a match's arms. A pattern or guard that fails continues with the next arm, so an arm's guard statements
    /// also keep every owner a later arm reads. An arm's pattern gives its bindings their values, so no binding is
    /// read before its arm.
    fn arms(&mut self, scrutinee: &bir::Operand, arms: &mut [bir::MatchArm], live: &mut Live) {
        let after = std::mem::take(live);
        let mut following = Live::new();
        let carrier = match scrutinee {
            bir::Operand::Place(read) if read.place.projection.is_empty() => {
                read.place.local_id().filter(|local| self.owners.contains(local))
            }
            _ => None,
        };
        for arm in arms.iter_mut().rev() {
            let mut selected = after.clone();
            let candidate = carrier
                .filter(|_| self.apply && arm.guard.is_none())
                .and_then(|owner| self.pattern_candidate(&mut arm.pattern).map(|binding| (owner, binding)));
            let loan = candidate.as_ref().and_then(|(owner, binding)| {
                (binding.fact == bir::OwnershipFact::MutBorrow && !after.contains(owner)).then_some(PatternLoan {
                    carrier: *owner,
                    binding: binding.local,
                    carrier_accessed: false,
                })
            });
            let watches_loan = loan.is_some();
            self.pattern_loans.extend(loan);
            self.read(&mut arm.result, &mut selected, &Live::new());
            self.block(&mut arm.body_stmts, &mut selected);
            let loan_can_transfer = watches_loan && self.pattern_loans.pop().is_some_and(|loan| !loan.carrier_accessed);
            if let Some((owner, binding)) = candidate {
                let can_transfer = if binding.fact == bir::OwnershipFact::MutBorrow {
                    loan_can_transfer
                } else {
                    !selected.contains(&owner)
                };
                if can_transfer {
                    if !self.input_payloads.contains(&binding.local) {
                        binding.fact = bir::OwnershipFact::Move;
                    }
                    binding.last_use = true;
                }
            }
            // A nominal pattern's field bindings take their fields when nothing reads the model after the pattern.
            if carrier.is_some_and(|owner| self.apply && arm.guard.is_none() && !selected.contains(&owner)) {
                for binding in self.field_candidates(&mut arm.pattern) {
                    binding.fact = bir::OwnershipFact::Move;
                    binding.last_use = true;
                }
            }
            selected.extend(following.iter().copied());
            if let Some(guard) = &mut arm.guard {
                self.read(guard, &mut selected, &Live::new());
            }
            self.block(&mut arm.guard_stmts, &mut selected);
            bind_pattern(&arm.pattern, &mut selected);
            live.extend(selected.iter().copied());
            following = selected;
        }
    }

    /// Find a single payload whose checked binding supplied a candidate before lowering the arm body.
    fn pattern_candidate<'pattern>(
        &self,
        pattern: &'pattern mut bir::Pattern,
    ) -> Option<&'pattern mut bir::PatternBinding> {
        let fields = match pattern {
            bir::Pattern::Result { fields, .. } | bir::Pattern::Enum { fields, .. } => fields,
            _ => return None,
        };
        if let [bir::Pattern::Var(binding)] = fields.as_mut_slice()
            && self.patterns.contains(&binding.local)
        {
            Some(binding)
        } else {
            None
        }
    }

    /// The field bindings of a nominal pattern the builder recorded as candidates to take their field.
    fn field_candidates<'pattern>(
        &self,
        pattern: &'pattern mut bir::Pattern,
    ) -> Vec<&'pattern mut bir::PatternBinding> {
        let bir::Pattern::Nominal { fields, .. } = pattern else {
            return Vec::new();
        };
        fields
            .iter_mut()
            .filter_map(|(_, field)| match field {
                bir::Pattern::Var(binding) if self.patterns.contains(&binding.local) => Some(binding),
                _ => None,
            })
            .collect()
    }

    /// Reuse a nested loop's analysis at the same live-after input. Pattern loan observation still
    /// runs when its owning arm is active, and the final rewrite always uses the settled head.
    fn repeated(&mut self, body: &mut bir::Block, live: &mut Live) {
        let block = std::ptr::from_ref(&*body);
        let reusable = !self.loops.is_empty() && self.pattern_loans.is_empty();
        let after = std::mem::take(live);
        let apply = std::mem::replace(&mut self.apply, false);
        let previous = if reusable {
            self.loop_transfers.remove(&block)
        } else {
            None
        };
        let head = match previous {
            Some(transfer) if transfer.after == after => transfer.head,
            _ => self.settle_loop_head(body, &after),
        };
        self.apply = apply;
        if apply {
            self.iteration(body, &after, &head);
        } else if reusable {
            self.loop_transfers.insert(
                block,
                LoopTransfer {
                    after,
                    head: head.clone(),
                },
            );
        }
        *live = head;
    }

    /// Propagate loop-back liveness to a fixed point without rewriting the statements.
    fn settle_loop_head(&mut self, body: &mut bir::Block, after: &Live) -> Live {
        let mut head = Live::new();
        loop {
            let next = self.iteration(body, after, &head);
            if next == head {
                return head;
            }
            head = next;
        }
    }

    /// The set live before one iteration whose end continues at `head` and whose breaks continue at `after`.
    fn iteration(&mut self, body: &mut bir::Block, after: &Live, head: &Live) -> Live {
        self.loops.push(LoopExits {
            after: after.clone(),
            head: head.clone(),
        });
        let mut live = head.clone();
        self.block(&mut body.stmts, &mut live);
        self.loops.pop();
        live.extend(head.iter().copied());
        live
    }

    /// Visit a statement's own operands, last evaluated first.
    ///
    /// An owner another operand of the same statement borrows stays copied: the loan is still held when the statement
    /// runs. A local callable is read before its arguments.
    fn reads(&mut self, statement: &mut bir::Statement, live: &mut Live) {
        let kind = &mut statement.kind;
        let taking_slots = if let bir::StatementKind::Call { callee, args, .. } = &*kind
            && let Some(overlaps) = self.facts.call_input_overlaps(statement.span)
        {
            (0..args.len())
                .filter(|&index| {
                    shared_reads::call_argument_slot(callee, index).is_some_and(|(target, _, slot)| {
                        target == &overlaps.target
                            && overlaps
                                .pairs
                                .iter()
                                .any(|pair| pair.owner_slot == slot && pair.allows_copy())
                    })
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let callable = local_callable_operand(kind).and_then(|read| read.place.local_id());
        let iterates = matches!(kind, bir::StatementKind::IterNext { .. });
        let mut operands = Vec::new();
        own_operands(kind, &mut operands);
        let mut lent = operands
            .iter()
            .filter_map(|operand| match &**operand {
                bir::Operand::Place(read)
                    if matches!(read.fact, bir::OwnershipFact::Borrow | bir::OwnershipFact::MutBorrow) =>
                {
                    read.place.local_id()
                }
                _ => None,
            })
            .collect::<Live>();
        lent.extend(callable);
        let lent_alias_roots = lent
            .iter()
            .filter_map(|local| self.alias_root(*local))
            .collect::<Vec<_>>();
        lent.extend(lent_alias_roots);
        for (index, operand) in operands.into_iter().enumerate().rev() {
            if iterates {
                self.read_operand(operand, live);
            } else {
                if self.apply
                    && taking_slots.contains(&index)
                    && let bir::Operand::Place(read) = &mut *operand
                    && read.fact == bir::OwnershipFact::Clone
                    && let Some(local) = read.place.local_id()
                    && lent.contains(&local)
                    && !live.contains(&local)
                    && self.transfers_owner(local, &read.place)
                {
                    // This call is the owner's last use. Keep the copy until the settled call can lend a
                    // separate value for the overlapping input.
                    read.last_use = true;
                }
                self.read(operand, live, &lent);
            }
        }
        if let Some(read) = local_callable_operand(kind) {
            if self.apply
                && read.fact == bir::OwnershipFact::MutBorrow
                && let Some(local) = read.place.local_id()
                && !live.contains(&local)
                && self.transfers_owner(local, &read.place)
            {
                // Invocation still borrows the environment, but a proven final call can release its captures.
                read.last_use = true;
            }
            self.read_place_operand(read, live, &Live::new());
        }
    }

    /// Transfer a copy candidate when the owner is dead on all later paths, then keep the owner live before the read.
    fn read(&mut self, operand: &mut bir::Operand, live: &mut Live, lent: &Live) {
        let bir::Operand::Place(read) = operand else {
            return;
        };
        self.read_place_operand(read, live, lent);
    }

    /// Settle the ownership fact of a plain place read or the stored target of a local callable. Lowering uses the
    /// callable's last use to release its captures after invocation, or to consume a once-callable environment.
    fn read_place_operand(&mut self, read: &mut bir::PlaceOperand, live: &mut Live, lent: &Live) {
        if let Some(local) = read.place.local_id()
            && read.fact == bir::OwnershipFact::Clone
            && !live.contains(&local)
            && !lent.contains(&local)
            && !self.read_by_live_holder(local, live)
            && self.apply
            && (self.transfers_owner(local, &read.place)
                || self.transfers_field(local, &read.place)
                || self.transfers_cursor_child(local, &read.place))
        {
            read.fact = bir::OwnershipFact::Move;
            read.last_use = true;
        }
        self.read_place(&read.place, live);
    }

    /// Whether a live value carries a loan holder that may still read `owner` in place: a generator or iterator, a
    /// partial or closure that borrows it, or a reference to it. Moving the owner there would leave the holder
    /// reading storage that moved away, so the read keeps its copy. A holder's own construction writes the holder
    /// first, so the read that builds it at the owner's last use still transfers.
    fn read_by_live_holder(&self, owner: bir::LocalId, live: &Live) -> bool {
        live.iter()
            .any(|carrier| self.held_owners.get(carrier).is_some_and(|read| read.contains(&owner)))
    }

    /// Keep a retained indexed alias's owner live without evaluating its original index again.
    fn alias_root(&self, local: bir::LocalId) -> Option<bir::LocalId> {
        self.indexed_alias_sources.get(&local).and_then(bir::Place::local_id)
    }

    /// Keep an operand's root and the operands of its projection live.
    fn read_operand(&mut self, operand: &bir::Operand, live: &mut Live) {
        if let bir::Operand::Place(read) = operand {
            self.read_place(&read.place, live);
        }
    }

    /// Keep both the reference local and the original owner when reading through a retained alias.
    fn read_place(&mut self, place: &bir::Place, live: &mut Live) {
        if let Some(local) = place.local_id() {
            live.insert(local);
            live.extend(self.alias_root(local));
            self.observe_pattern_access(local);
        }
        self.read_projection(place, live);
    }

    /// A read or replacement through the pattern itself follows the moved payload. An access through the
    /// carrier or another alias still requires the source storage, even if it is dead after the arm.
    fn observe_pattern_access(&mut self, local: bir::LocalId) {
        if self.pattern_loans.is_empty() {
            return;
        }
        let alias_root = self.alias_root(local);
        for loan in &mut self.pattern_loans {
            if local != loan.binding && (local == loan.carrier || alias_root == Some(loan.carrier)) {
                loan.carrier_accessed = true;
            }
        }
    }

    /// Keep live the operands a projection evaluates. Fields, members, payloads and dereferences add no operands.
    fn read_projection(&mut self, place: &bir::Place, live: &mut Live) {
        for element in &place.projection {
            match element {
                bir::PlaceElem::Index(index) => self.read_operand(index, live),
                bir::PlaceElem::Slice { start, end, step } => {
                    for bound in [start, end, step].into_iter().flatten() {
                        self.read_operand(bound, live);
                    }
                }
                bir::PlaceElem::Field { .. }
                | bir::PlaceElem::UnionMember { .. }
                | bir::PlaceElem::OptionPayload { .. }
                | bir::PlaceElem::Deref => {}
            }
        }
    }

    /// Whether this whole read names an owner that can transfer.
    fn transfers_owner(&self, local: bir::LocalId, place: &bir::Place) -> bool {
        place.projection.is_empty() && (self.owners.contains(&local) || self.owned_captures.contains(&local))
    }

    /// An unobservable cursor payload can lose its final selected child when no following access observes the list.
    fn transfers_cursor_child(&self, local: bir::LocalId, place: &bir::Place) -> bool {
        self.cursor_payloads.contains(&local)
            && self.owners.contains(&local)
            && matches!(place.projection.as_slice(), [bir::PlaceElem::Index(_)])
    }

    /// Whether this copy candidate reads one field that can leave its owner.
    fn transfers_field(&self, local: bir::LocalId, place: &bir::Place) -> bool {
        let [
            bir::PlaceElem::Field {
                canonical: Some(field),
                structural: false,
                ..
            },
        ] = place.projection.as_slice()
        else {
            return false;
        };
        self.fields.contains(&(local, field.clone()))
    }
}

/// A local callable is a place operand stored on the call target, separate from the call's arguments.
fn local_callable_operand(kind: &mut bir::StatementKind) -> Option<&mut bir::PlaceOperand> {
    match kind {
        bir::StatementKind::Call {
            callee: bir::Callee::Function(bir::CallableTarget::Local(target)),
            ..
        } => Some(&mut target.operand),
        _ => None,
    }
}

/// End the liveness of every local a pattern binds: the pattern assigns each of them.
fn bind_pattern(pattern: &bir::Pattern, live: &mut Live) {
    match pattern {
        bir::Pattern::Var(binding) => {
            live.remove(&binding.local);
        }
        bir::Pattern::Tuple(fields)
        | bir::Pattern::Or(fields)
        | bir::Pattern::Result { fields, .. }
        | bir::Pattern::Enum { fields, .. }
        | bir::Pattern::UnionMember { fields, .. } => {
            for field in fields {
                bind_pattern(field, live);
            }
        }
        bir::Pattern::Struct { fields, .. } | bir::Pattern::Nominal { fields, .. } => {
            for (_, field) in fields {
                bind_pattern(field, live);
            }
        }
        bir::Pattern::Wildcard | bir::Pattern::Literal(_) | bir::Pattern::FieldlessEnumVariant(_) => {}
    }
}

/// Collect the operands a statement evaluates itself, in evaluation order, leaving nested statements to the walk.
pub(in crate::body_ir) fn own_operands<'statement>(
    kind: &'statement mut bir::StatementKind,
    operands: &mut Vec<&'statement mut bir::Operand>,
) {
    match kind {
        bir::StatementKind::Assign { rvalue, .. } => rvalue_operands(rvalue, operands),
        bir::StatementKind::Call { args, .. } => argument_operands(args, operands),
        bir::StatementKind::If { cond, .. } => operands.push(cond),
        bir::StatementKind::Break { value } | bir::StatementKind::Return { value } => operands.extend(value.as_mut()),
        bir::StatementKind::Await { awaited, .. } => operands.push(awaited),
        bir::StatementKind::Race { arms, .. } => operands.extend(arms.iter_mut().map(|arm| &mut arm.awaitable)),
        bir::StatementKind::Yield { value } | bir::StatementKind::Expr { value } => operands.push(value),
        bir::StatementKind::Assert { kind, message, .. } => {
            match kind {
                bir::AssertionKind::Condition { cond } => operands.push(cond),
                bir::AssertionKind::Pattern { scrutinee, .. } => operands.push(scrutinee),
                bir::AssertionKind::Raises { call, .. } => operands.push(call),
            }
            operands.extend(message.as_mut());
        }
        bir::StatementKind::TryPropagate { operand, .. } => operands.push(operand),
        bir::StatementKind::IterNext { iterator, .. } => operands.push(iterator),
        bir::StatementKind::UnsafeRegion { .. }
        | bir::StatementKind::Drop { .. }
        | bir::StatementKind::Loop { .. }
        | bir::StatementKind::Continue
        | bir::StatementKind::Unsupported { .. } => {}
    }
}

/// Collect the operands an rvalue evaluates, in evaluation order.
fn rvalue_operands<'statement>(rvalue: &'statement mut bir::Rvalue, operands: &mut Vec<&'statement mut bir::Operand>) {
    match rvalue {
        bir::Rvalue::Use(value) | bir::Rvalue::UnaryOp(_, value) => operands.push(value),
        bir::Rvalue::BinaryOp(_, left, right) => operands.extend([left, right]),
        bir::Rvalue::IsInstance(test) => operands.push(&mut test.value),
        bir::Rvalue::Aggregate(_, elements) => argument_operands(elements, operands),
        bir::Rvalue::Dict(entries) => {
            for entry in entries {
                match entry {
                    bir::DictEntry::Pair(key, value) => operands.extend([key, &mut **value]),
                    bir::DictEntry::Spread(spread) => operands.push(&mut spread.source),
                }
            }
        }
        bir::Rvalue::ResultVariant(variant) => operands.push(&mut variant.payload),
        bir::Rvalue::Format(parts) => {
            for part in parts {
                if let bir::FormatPart::Expr { operand, .. } = part {
                    operands.push(&mut **operand);
                }
            }
        }
        bir::Rvalue::Closure { captured_operands, .. } => operands.extend(captured_operands.iter_mut()),
        bir::Rvalue::Generator {
            source,
            captured_operands,
            ..
        } => {
            operands.push(source);
            operands.extend(captured_operands.iter_mut());
        }
        bir::Rvalue::Match { scrutinee, .. } => operands.push(scrutinee),
        bir::Rvalue::ValueEnumVariant(_) | bir::Rvalue::FieldlessEnumVariant(_) => {}
    }
}

/// Collect each argument's operand, or a spread's source, in written order.
fn argument_operands<'statement>(
    arguments: &'statement mut [bir::ArgumentElement],
    operands: &mut Vec<&'statement mut bir::Operand>,
) {
    for argument in arguments {
        match argument {
            bir::ArgumentElement::One(operand) | bir::ArgumentElement::Named { operand, .. } => operands.push(operand),
            bir::ArgumentElement::Spread(spread) => operands.push(&mut spread.source),
        }
    }
}

//! Loop-owned scalar checkpoints for text storage the loop cannot replace or mutably lend.

use std::collections::BTreeSet;

use incan_lang::lang::surface::string_methods::StringMethodId;
use incan_mir_plan_native::{
    ListLeaf, Operand, Place, PlanType, Projection, RvalueKind, SourceSpan, assign as plan_assign, place as plan_place,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, AssertionKind, Block, CallableTarget, Callee, DictEntry, FormatPart, LocalId,
    Operand as SourceOperand, OwnershipFact, Place as SourcePlace, PlaceElem, Rvalue, Statement, StatementKind,
};

use crate::builtins::list_declaration;
use crate::frame::{Builder, drop_owned, read_place, temporary};
use crate::plan_indices::table_position;

/// Read and replacement effects of one normalized loop, in its own frame.
#[derive(Default)]
struct LoopText {
    indexed: BTreeSet<LocalId>,
    changed: BTreeSet<LocalId>,
    opaque_mutation: bool,
}

impl LoopText {
    /// Record a root that the loop may replace, including through a projected destination.
    fn write(&mut self, place: &SourcePlace) {
        self.changed.extend(place.local_id());
    }

    /// A pattern can create a write-through binding whose later writes only name the binding.
    fn pattern_source(&mut self, operand: &SourceOperand) {
        self.operand(operand);
        if let SourceOperand::Place(read) = operand {
            self.write(&read.place);
        }
    }

    /// Record indexed reads, moves and exclusive lends, including expressions embedded in projection bounds.
    fn operand(&mut self, operand: &SourceOperand) {
        let SourceOperand::Place(read) = operand else { return };
        let place = &read.place;
        if read.fact == OwnershipFact::MutBorrow || read.fact == OwnershipFact::Move && place.projection.is_empty() {
            self.write(place);
        }
        let steps = match place.projection.as_slice() {
            [PlaceElem::Deref, rest @ ..] => rest,
            steps => steps,
        };
        if matches!(steps.first(), Some(PlaceElem::Index(_) | PlaceElem::Slice { .. })) {
            self.indexed.extend(place.local_id());
        }
        for step in steps {
            match step {
                PlaceElem::Index(index) => self.operand(index),
                PlaceElem::Slice { start, end, step } => {
                    for bound in [start, end, step].into_iter().flatten() {
                        self.operand(bound);
                    }
                }
                _ => {}
            }
        }
    }

    /// Observe the operands of an argument list, including evaluated spread sources.
    fn arguments(&mut self, args: &[ArgumentElement]) {
        for argument in args {
            self.operand(match argument {
                ArgumentElement::One(operand) | ArgumentElement::Named { operand, .. } => operand,
                ArgumentElement::Spread(spread) => &spread.source,
            });
        }
    }

    /// Traverse immediate rvalue operands and same-frame match arms. A closure contributes only its captures.
    fn rvalue(&mut self, rvalue: &Rvalue) {
        match rvalue {
            Rvalue::Use(value) | Rvalue::UnaryOp(_, value) => self.operand(value),
            Rvalue::BinaryOp(_, left, right) => {
                self.operand(left);
                self.operand(right);
            }
            Rvalue::IsInstance(test) => self.operand(&test.value),
            Rvalue::Aggregate(_, args) => self.arguments(args),
            Rvalue::Dict(entries) => {
                for entry in entries {
                    match entry {
                        DictEntry::Pair(key, value) => {
                            self.operand(key);
                            self.operand(value);
                        }
                        DictEntry::Spread(spread) => self.operand(&spread.source),
                    }
                }
            }
            Rvalue::ResultVariant(variant) => self.operand(&variant.payload),
            Rvalue::Format(parts) => {
                for part in parts {
                    if let FormatPart::Expr { operand, .. } = part {
                        self.operand(operand);
                    }
                }
            }
            Rvalue::Closure { captured_operands, .. } => {
                for value in captured_operands {
                    self.operand(value);
                }
            }
            Rvalue::Generator {
                source,
                captured_operands,
                ..
            } => {
                self.operand(source);
                for value in captured_operands {
                    self.operand(value);
                }
            }
            Rvalue::Match { scrutinee, arms } => {
                self.pattern_source(scrutinee);
                for arm in arms {
                    self.statements(&arm.guard_stmts);
                    self.statements(&arm.body_stmts);
                    if let Some(guard) = &arm.guard {
                        self.operand(guard);
                    }
                    self.operand(&arm.result);
                }
            }
            Rvalue::ValueEnumVariant(_) | Rvalue::FieldlessEnumVariant(_) => {}
        }
    }

    /// Read all effects that can affect a cached string in this loop or any of its same-frame branches.
    fn statements(&mut self, statements: &[Statement]) {
        for statement in statements {
            match &statement.kind {
                StatementKind::Assign { place, rvalue } => {
                    self.write(place);
                    self.rvalue(rvalue);
                }
                StatementKind::Call {
                    destination,
                    callee,
                    args,
                    ..
                } => {
                    if let Some(place) = destination {
                        self.write(place);
                    }
                    self.opaque_mutation |= matches!(
                        callee,
                        Callee::CheckedForeign(_) | Callee::Function(CallableTarget::Local(_))
                    );
                    if matches!(callee, Callee::Method(target) if target.builtin_str() == Some(StringMethodId::Slice))
                        && let Some(SourceOperand::Place(read)) = args.first().and_then(ArgumentElement::as_one)
                    {
                        self.indexed.extend(read.place.local_id());
                    }
                    self.arguments(args);
                }
                StatementKind::If {
                    cond,
                    then_block,
                    else_block,
                } => {
                    self.operand(cond);
                    self.statements(&then_block.stmts);
                    if let Some(otherwise) = else_block {
                        self.statements(&otherwise.stmts);
                    }
                }
                StatementKind::Loop { body } => self.statements(&body.stmts),
                StatementKind::UnsafeRegion { .. } => self.opaque_mutation = true,
                StatementKind::Drop { local } => {
                    self.changed.insert(*local);
                }
                StatementKind::Break { value } | StatementKind::Return { value } => {
                    if let Some(value) = value {
                        self.operand(value);
                    }
                }
                StatementKind::Await { destination, awaited } => {
                    if let Some(place) = destination {
                        self.write(place);
                    }
                    self.operand(awaited);
                }
                StatementKind::Race { destination, arms } => {
                    if let Some(place) = destination {
                        self.write(place);
                    }
                    for arm in arms {
                        self.operand(&arm.awaitable);
                        self.changed.insert(arm.binding);
                        self.statements(&arm.body.stmts);
                        self.operand(&arm.result);
                    }
                }
                StatementKind::Yield { value } | StatementKind::Expr { value } => self.operand(value),
                StatementKind::Assert { kind, message, .. } => {
                    match kind {
                        AssertionKind::Condition { cond } => self.operand(cond),
                        AssertionKind::Pattern { scrutinee, .. } => self.pattern_source(scrutinee),
                        AssertionKind::Raises { call, .. } => self.operand(call),
                    }
                    if let Some(message) = message {
                        self.operand(message);
                    }
                }
                StatementKind::TryPropagate {
                    destination, operand, ..
                }
                | StatementKind::IterNext {
                    destination,
                    iterator: operand,
                    ..
                } => {
                    self.write(destination);
                    self.operand(operand);
                }
                StatementKind::Continue | StatementKind::Unsupported { .. } => {}
            }
        }
    }
}

/// Keep the same indexed roots a loop can retain without a replacement or exclusive lend.
pub(crate) fn invariant_roots(body: &Block) -> Vec<usize> {
    let mut effects = LoopText::default();
    effects.statements(&body.stmts);
    if effects.opaque_mutation {
        return Vec::new();
    }
    effects
        .indexed
        .difference(&effects.changed)
        .map(|local| local.index())
        .collect()
}

/// Borrow the exact declaration record for this loop's checked position.
pub(crate) fn loop_roots(
    records: &[internal_models_native::namespace_nominal_records::TextLoopFacts],
    site: (usize, usize),
) -> &[usize] {
    records
        .binary_search_by_key(&site, |record| (record.scope, record.start))
        .ok()
        .map_or(&[], |index| &records[index].roots)
}

/// A loop can store Unicode checkpoints only for an ordinary owned or shared string local.
pub(crate) fn checkpoint_owner(ty: &PlanType) -> bool {
    matches!(ty, PlanType::String | PlanType::StringRef)
}

/// Native identity of the vector seeded for a string's lazy scalar positions.
pub(crate) const CHECKPOINT_STORAGE_PATH: &str = "incan_native_runtime::empty_list";

/// Allocate one vector whose entries are lazily populated by checked text observations.
pub(crate) fn checkpoint_declaration(span: &SourceSpan) -> incan_mir_plan_native::ExternalFunction {
    list_declaration(
        "empty_list",
        PlanType::USize,
        Vec::new(),
        PlanType::List(ListLeaf::USize, 1),
        span,
    )
}

/// Allocate an empty, lazy index for each invariant string the loop indexes, sharing any enclosing loop's index.
pub fn enter(builder: &mut Builder, body: &Block, start: usize, span: &SourceSpan) -> Result<usize, String> {
    let enclosing = builder.text_positions.len();
    if builder.in_unsafe_region {
        return Ok(enclosing);
    }
    let records = builder.checked_text_loops.clone().filter(|_| builder.local_offset == 0);
    let unrecorded;
    let roots = if let Some(records) = &records {
        loop_roots(records, (body.scope.0 as usize, start))
    } else {
        unrecorded = invariant_roots(body);
        &unrecorded
    };
    for &local in roots {
        let slot = crate::plan_indices::plan_index(local) + 1 + builder.local_offset;
        let Some(declaration) = builder.locals.get(table_position(slot)) else {
            continue;
        };
        if !checkpoint_owner(&declaration.ty) || builder.text_positions.iter().any(|&(root, _)| root == slot) {
            continue;
        }
        let declaration = checkpoint_declaration(span);
        let positions = temporary(builder, declaration.return_type.clone(), span);
        crate::builtins::emit_list_declaration(builder, declaration, Vec::new(), positions.clone(), span)?;
        builder.text_positions.push((slot, positions.local));
    }
    Ok(enclosing)
}

/// End caches owned by this loop after its last reachable exit. Returns and unwinds use normal owner cleanup.
pub fn leave(builder: &mut Builder, enclosing: usize, reachable: bool, span: &SourceSpan) {
    while builder.text_positions.len() > enclosing {
        if let Some((_, local)) = builder.text_positions.pop()
            && reachable
        {
            drop_owned(builder, local, span);
        }
    }
}

/// Borrow the checkpoints for a direct string place, never for a dynamic projection of the same slot.
pub fn borrow(builder: &mut Builder, text: &Place, span: &SourceSpan) -> Option<Operand> {
    if builder.in_unsafe_region || !matches!(text.projection, Projection::Whole | Projection::Deref(PlanType::String)) {
        return None;
    }
    let slot = builder
        .text_positions
        .iter()
        .find(|&&(local, _)| local == text.local)?
        .1;
    let reference = temporary(builder, reference_type(), span);
    builder.emit(plan_assign(
        reference.clone(),
        RvalueKind::MutBorrow(plan_place(slot, span)),
        span,
    ));
    Some(read_place(reference, true, span))
}

/// Borrow an indexed source root used as a receiver of a checked slice or length operation.
pub fn borrow_source(builder: &mut Builder, operand: &SourceOperand, span: &SourceSpan) -> Option<Operand> {
    let SourceOperand::Place(read) = operand else {
        return None;
    };
    if !matches!(read.place.projection.as_slice(), [] | [PlaceElem::Deref]) {
        return None;
    }
    let root = builder.plan_local(read.place.local_id()?);
    borrow(builder, &plan_place(root, span), span)
}

/// Runtime storage signature for one loop's mutable lazy index.
pub fn reference_type() -> PlanType {
    PlanType::ListMutRef(ListLeaf::USize, 1)
}

#[cfg(test)]
mod tests {
    use super::{LocalId, LoopText, OwnershipFact, PlaceElem, SourceOperand, SourcePlace};
    use incan_semantics_core::body_ir::Constant;

    /// A positional read can cache its owner until a replacement, exclusive lend or pattern alias intervenes.
    #[test]
    fn text_index_reuse_requires_unchanged_storage() {
        let local = LocalId(4);
        let root = SourcePlace::from_local(local);
        let mut indexed = root.clone();
        indexed
            .projection
            .push(PlaceElem::Index(Box::new(SourceOperand::Constant(Constant::Int(17)))));
        let position = SourceOperand::place(indexed, OwnershipFact::Move, false);
        let mut effects = LoopText::default();
        effects.operand(&position);
        assert!(effects.indexed.contains(&local));
        assert!(!effects.changed.contains(&local));

        effects.operand(&SourceOperand::place(root.clone(), OwnershipFact::MutBorrow, false));
        assert!(effects.changed.contains(&local));

        effects.changed.clear();
        effects.pattern_source(&SourceOperand::place(root, OwnershipFact::Borrow, false));
        assert!(effects.changed.contains(&local));
    }
}

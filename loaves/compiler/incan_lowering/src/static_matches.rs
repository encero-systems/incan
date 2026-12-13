//! Select a pattern of a static under its guard, transferring only the selected ordinary bindings.

use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::{
    BinaryOp, Carrier, Constant, EnumDeclaration, Operand, Place, PlanType, RvalueKind, SourceSpan, TerminatorKind,
    TupleElement, assign as plan_assign, carrier_index, place as plan_place,
};
use incan_semantics_core::body_ir::{
    LocalId, MatchArm, Operand as CheckedOperand, OwnershipFact, Pattern, Place as CheckedPlace,
};
use incan_semantics_core::{IncanType, generic};
use internal_models_native::namespace_nominal_records::StaticMatchBinding;

use crate::frame::{
    Builder, bind_read_value, drop_owned, forget_owned, literal, read_place, temporary, track_rvalue_moves,
    variant_payload_place,
};
use crate::matches::{bind_alternatives, bind_structural_pattern, binds_through_alternation};
use crate::options::assign_carrier;
use crate::patterns::pattern_tests;
use crate::plan_indices::{plan_index, table_position};
use crate::static_observations::StaticObservation;
use crate::static_storage::snapshot_owns;
use crate::tuples::tuple_fields;

/// Visit each binding of a checked pattern, including the shared locals of binding alternations.
pub(crate) fn pattern_locals(pattern: &Pattern, visit: &mut impl FnMut(LocalId)) {
    visit_bindings(pattern, &mut |local, _| visit(local));
}

/// Visit each checked binding with the payload ownership that a guarded reader must preserve.
fn visit_bindings(pattern: &Pattern, visit: &mut impl FnMut(LocalId, OwnershipFact)) {
    match pattern {
        Pattern::Var(binding) => visit(binding.local, binding.fact),
        Pattern::Tuple(fields) | Pattern::Or(fields) => {
            for field in fields {
                visit_bindings(field, visit);
            }
        }
        Pattern::Nominal { fields, .. } | Pattern::Struct { fields, .. } => {
            for (_, field) in fields {
                visit_bindings(field, visit);
            }
        }
        Pattern::Result { fields, .. } | Pattern::Enum { fields, .. } | Pattern::UnionMember { fields, .. } => {
            for field in fields {
                visit_bindings(field, visit);
            }
        }
        Pattern::Wildcard | Pattern::Literal(_) | Pattern::FieldlessEnumVariant(_) => {}
    }
}

/// Lend the scrutinee of a match that can finish its pattern tests before it runs any arm.
pub(crate) fn guarded_scrutinee<'a>(scrutinee: &'a CheckedOperand, arms: &[MatchArm]) -> Option<&'a CheckedPlace> {
    let CheckedOperand::Place(read) = scrutinee else {
        return None;
    };
    (arms.iter().all(|arm| arm.guard.is_none()) && StaticObservation::selects_place(&read.place)).then_some(&read.place)
}

/// Retain the distinct result slots in the order used to pack and unpack the observer's result.
pub(crate) fn match_bindings(arms: &[MatchArm]) -> Vec<StaticMatchBinding> {
    let mut bindings: Vec<StaticMatchBinding> = Vec::new();
    for arm in arms {
        visit_bindings(&arm.pattern, &mut |local, fact| {
            let local = local.index();
            let copy_payload = matches!(fact, OwnershipFact::Clone | OwnershipFact::Borrow | OwnershipFact::Move);
            if let Some(binding) = bindings.iter_mut().find(|binding| binding.local == local) {
                binding.copy_payload |= copy_payload;
            } else {
                bindings.push(StaticMatchBinding { local, copy_payload });
            }
        });
    }
    bindings
}

/// An owned binding can leave the guard in its concrete optional carrier, whose empty variant fills other arms.
pub(crate) fn binding_carrier(ty: &IncanType) -> IncanType {
    generic(collections::as_str(CollectionTypeId::Option).into(), vec![ty.clone()])
}

/// A selection record stores its arm index followed by the owned bindings, present only for the selected arm.
pub(crate) struct StaticMatch {
    output: Place,
    layout: PlanType,
    bindings: Vec<Binding>,
}

/// The caller's checked binding and its existing concrete option layout.
struct Binding {
    local: LocalId,
    ty: PlanType,
    carrier: PlanType,
}

impl StaticMatch {
    /// Run tests and materialize the selected bindings in one observation, with no user arm code under the lock.
    pub(crate) fn select(
        builder: &mut Builder,
        observation: StaticObservation,
        arms: &[MatchArm],
        span: &SourceSpan,
    ) -> Result<Self, String> {
        let bindings: Vec<_> = match_bindings(arms)
            .into_iter()
            .map(|binding| {
                let local = LocalId(u32::try_from(binding.local).map_err(|_| "invalid static match local")?);
                let ty = builder.locals[table_position(builder.plan_local(local))].ty.clone();
                let carrier = binding_layout(&ty, &builder.intrinsics)?;
                Ok::<_, String>(Binding { local, ty, carrier })
            })
            .collect::<Result<_, _>>()?;
        let layout = selection_layout(bindings.iter().map(|binding| &binding.carrier))?;
        let output = observation.emit(builder, layout.clone(), Vec::new(), span, |frame, source| {
            select_under_guard(frame, source, arms, &bindings, &layout, span)
        })?;
        Ok(Self {
            output,
            layout,
            bindings,
        })
    }

    /// Test the returned tag, then extract the selected bindings in the caller's ownership ledger.
    pub(crate) fn enter_arm(
        &self,
        builder: &mut Builder,
        index: usize,
        arm: &MatchArm,
        rejected: i64,
        span: &SourceSpan,
    ) -> Result<(), String> {
        let (tag, fields) = if self.bindings.is_empty() {
            (self.output.clone(), Vec::new())
        } else {
            let mut fields = tuple_fields(&self.output, &self.layout, span)?.into_iter();
            let tag = fields.next().ok_or("invalid static match without an arm index")?;
            (tag, fields.collect())
        };
        let condition = temporary(builder, PlanType::Bool, span);
        let equal = RvalueKind::Binary(
            BinaryOp::Equal,
            read_place(tag, false, span),
            literal(Constant::Int(plan_index(index)), span),
        );
        builder.emit(plan_assign(condition.clone(), equal, span));
        let selected = builder.new_block(span);
        builder.finish(
            TerminatorKind::SwitchBool(read_place(condition, false, span), rejected, selected),
            span,
        );
        builder.select(selected);
        let mut bound = Vec::new();
        pattern_locals(&arm.pattern, &mut |local| bound.push(local));
        for (binding, field) in self.bindings.iter().zip(fields) {
            if !bound.contains(&binding.local) {
                continue;
            }
            let carrier = temporary(builder, binding.carrier.clone(), span);
            bind_read_value(builder, carrier.local, read_place(field, true, span), span);
            let payload = variant_payload_place(&carrier, 1, 0, binding.ty.clone(), span)?;
            let owns = snapshot_owns(&binding.ty);
            let target = builder.plan_local(binding.local);
            bind_read_value(builder, target, read_place(payload, owns, span), span);
            if owns {
                forget_owned(builder, carrier.local);
            } else {
                drop_owned(builder, carrier.local, span);
            }
        }
        drop_owned(builder, self.output.local, span);
        Ok(())
    }

    /// Return the selection's scratch owner so the enclosing match can restore its nonselected branch ledger.
    pub(crate) fn scratch(&self) -> i64 {
        self.output.local
    }
}

/// Resolve the optional result slot by the concrete payload that the checked match already demanded.
pub(crate) fn binding_layout(ty: &PlanType, intrinsics: &[EnumDeclaration]) -> Result<PlanType, String> {
    let (index, declaration) = intrinsics
        .iter()
        .enumerate()
        .find(|(_, decl)| {
            decl.carrier == Carrier::Option && decl.variants[1].fields.as_slice() == std::slice::from_ref(ty)
        })
        .ok_or_else(|| format!("invalid checked static match without binding layout for {ty:?}"))?;
    Ok(PlanType::Enum(
        carrier_index(plan_index(index)),
        declaration.name.clone(),
    ))
}

/// Share the exact guarded result layout between helper declaration and executable selection.
pub(crate) fn selection_layout<'a>(carriers: impl Iterator<Item = &'a PlanType>) -> Result<PlanType, String> {
    let mut carriers = carriers.peekable();
    if carriers.peek().is_none() {
        return Ok(PlanType::Int);
    }
    let mut fields = vec![TupleElement::Int];
    for carrier in carriers {
        let PlanType::Enum(index, name) = carrier else {
            return Err("invalid static match binding carrier".into());
        };
        fields.push(TupleElement::Enum(*index, name.clone()));
    }
    Ok(PlanType::Tuple(fields))
}

/// Match under one guard. Retain the selected binding locals long enough to pack them into the owned arm result.
fn select_under_guard(
    builder: &mut Builder,
    source: Place,
    arms: &[MatchArm],
    bindings: &[Binding],
    layout: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let output = temporary(builder, layout.clone(), span);
    let mut temporary_bindings = Vec::with_capacity(bindings.len());
    for binding in bindings {
        let place = temporary(builder, binding.ty.clone(), span);
        temporary_bindings.push(LocalId(
            u32::try_from(place.local - 1).map_err(|_| "static match local exceeds Body IR range")?,
        ));
    }
    let joined = builder.new_block(span);
    for (index, arm) in arms.iter().enumerate() {
        let selected = builder.new_block(span);
        let missed = builder.new_block(span);
        let mut pattern = arm.pattern.clone();
        remap_pattern(&mut pattern, bindings, &temporary_bindings)?;
        if binds_through_alternation(&pattern) {
            builder.owned = bind_alternatives(builder, &source, &pattern, selected, missed, &[], span)?;
            builder.select(selected);
        } else {
            pattern_tests(builder, &source, &pattern, selected, missed, span)?;
            builder.select(selected);
            bind_structural_pattern(builder, &source, &pattern, span)?;
        }
        let mut selected_locals = Vec::new();
        pattern_locals(&pattern, &mut |local| selected_locals.push(local));
        let value = pack_selection(builder, index, bindings, &temporary_bindings, &selected_locals, span)?;
        track_rvalue_moves(builder, &value);
        builder.emit(plan_assign(output.clone(), value, span));
        builder.finish(TerminatorKind::Goto(joined), span);
        builder.select(missed);
        builder.owned.clear();
    }
    builder.finish(TerminatorKind::Unreachable, span);
    builder.select(joined);
    let owns = snapshot_owns(layout);
    if owns {
        builder.owned.push(output.local);
    }
    Ok(read_place(output, owns, span))
}

/// Replace the source frame locals with observer locals. A binding of a borrowed static cannot move from that cell.
fn remap_pattern(pattern: &mut Pattern, bindings: &[Binding], temporary: &[LocalId]) -> Result<(), String> {
    match pattern {
        Pattern::Var(binding) => {
            let index = bindings
                .iter()
                .position(|row| row.local == binding.local)
                .ok_or("invalid checked static match binding")?;
            binding.local = temporary[index];
            if binding.fact == incan_semantics_core::body_ir::OwnershipFact::Move {
                binding.fact = incan_semantics_core::body_ir::OwnershipFact::Clone;
            }
        }
        Pattern::Tuple(fields)
        | Pattern::Or(fields)
        | Pattern::Result { fields, .. }
        | Pattern::Enum { fields, .. }
        | Pattern::UnionMember { fields, .. } => {
            for field in fields {
                remap_pattern(field, bindings, temporary)?;
            }
        }
        Pattern::Nominal { fields, .. } | Pattern::Struct { fields, .. } => {
            for (_, field) in fields {
                remap_pattern(field, bindings, temporary)?;
            }
        }
        Pattern::Wildcard | Pattern::Literal(_) | Pattern::FieldlessEnumVariant(_) => {}
    }
    Ok(())
}

/// Build one selected branch's result, moving only its own bindings into optional slots.
fn pack_selection(
    builder: &mut Builder,
    index: usize,
    bindings: &[Binding],
    temporary_bindings: &[LocalId],
    selected_locals: &[LocalId],
    span: &SourceSpan,
) -> Result<RvalueKind, String> {
    let tag = literal(Constant::Int(plan_index(index)), span);
    if bindings.is_empty() {
        return Ok(RvalueKind::Use(tag));
    }
    let mut fields = vec![tag];
    for (binding, local) in bindings.iter().zip(temporary_bindings) {
        let PlanType::Enum(owner, _) = &binding.carrier else {
            return Err("invalid static match binding result".into());
        };
        let output = temporary(builder, binding.carrier.clone(), span);
        let selected = selected_locals.contains(local);
        let operands = if selected {
            let local = plan_place(builder.plan_local(*local), span);
            vec![read_place(local, snapshot_owns(&binding.ty), span)]
        } else {
            Vec::new()
        };
        assign_carrier(builder, output.clone(), *owner, i64::from(selected), operands, span);
        fields.push(read_place(output, true, span));
    }
    Ok(RvalueKind::Tuple(fields))
}

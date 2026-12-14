//! Retain checked call inputs that need their settled passing modes to decide an overlap.

use incan_lang::lang::types::collections::CollectionTypeId;
use incan_semantics_core::body_ir::{Body, LocalOrigin};
use incan_semantics_core::{CanonicalSymbolId, IncanInputAccess, IncanType, SemanticSourceTargetKind, SymbolOrigin};

use crate::ast::{CallArg, Expr, Receiver, Span, Spanned};
use crate::diagnostics::{CompileError, errors};
use crate::symbols::ResolvedType;
use crate::typechecker::{TypeCheckInfo, TypeChecker};

use super::flow::{Place, Projection, Root};
use super::{InputCall, InputCallKind, source::call_results::stored_field_projections};

/// One checked input and conflicting access to the same storage, with implicit copy availability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CallInputOverlap {
    /// Full declaration slot of the input that may need an independent copy, including the receiver.
    pub(crate) projected_slot: usize,
    /// Full declaration slot of the input that may invalidate the original.
    pub(crate) owner_slot: usize,
    /// Source location of the input that may need a copy.
    pub(crate) projected_span: Span,
    /// Source location of the potentially invalidating input.
    pub(crate) owner_span: Span,
    /// What the checker proved about supplying independent storage at this overlap.
    pub(crate) repair: OverlapRepair,
}

/// The checked copy boundary of one argument pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OverlapRepair {
    /// A direct expression can supply a snapshot.
    Copy,
    /// The other input may lend an alias while this direct owner supplies an independent copy.
    CopyOwner,
    /// A direct expression cannot supply a snapshot of this type.
    Uncloneable(String),
    /// Both places may need exclusive access, which cannot be repaired with a copy.
    Exclusive,
    /// The caller wrote a place binding whose storage identity must be preserved.
    Alias(CanonicalSymbolId),
}

/// One selected call and its exact pairs of potentially conflicting source arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CallInputOverlaps {
    /// Full declaration selected by the source checker.
    pub(crate) target: CanonicalSymbolId,
    /// Pairs ordered by input position.
    pub(crate) pairs: Vec<CallInputOverlap>,
}

impl CallInputOverlap {
    /// Report a real overlap using the selected frame rather than the declared plain parameter types.
    pub(crate) fn refusal(&self, frame: &Body) -> Option<CompileError> {
        let projected = frame.params.get(self.projected_slot)?;
        let owner = frame.params.get(self.owner_slot)?;
        let projected_access = settled_call_access(frame, self.projected_slot)?;
        let owner_access = settled_call_access(frame, self.owner_slot)?;
        let exclusive = owner_access == IncanInputAccess::Exclusive;
        let taken = owner_access == IncanInputAccess::Owned;
        if let OverlapRepair::Alias(alias) = &self.repair {
            if !(exclusive || taken || projected_access == IncanInputAccess::Exclusive) {
                return None;
            }
            return Some(self.alias_refusal(alias, &projected.name, &owner.name));
        }
        if self.repair == OverlapRepair::Exclusive {
            return (exclusive && projected_access == IncanInputAccess::Exclusive).then(|| {
                CompileError::type_error(
                    format!(
                        "Call arguments '{}' and '{}' need exclusive access to the same storage",
                        projected.name, owner.name,
                    ),
                    self.projected_span,
                )
                .with_stable_code("INCAN-T0126")
                .with_related_span(self.owner_span, format!("overlapping argument '{}'", owner.name))
            });
        }
        let OverlapRepair::Uncloneable(value) = &self.repair else {
            return None;
        };
        if !(exclusive || taken) || projected_access == IncanInputAccess::Exclusive {
            return None;
        }
        Some(
            errors::borrowed_value_without_clone(&format!("Borrowed[{value}]"), value, self.projected_span)
                .with_stable_code("INCAN-T0123")
                .with_related_span(
                    self.owner_span,
                    if exclusive {
                        "this argument requires exclusive access"
                    } else {
                        "this argument gives away the owner"
                    },
                ),
        )
    }

    /// Name both declaration slots when the source graph has already proved this pair conflicts.
    fn describe_proven_conflict(&self, call: &InputCall, error: &CompileError) -> Option<CompileError> {
        let OverlapRepair::Alias(alias) = &self.repair else {
            return None;
        };
        let other = if error.span == self.projected_span {
            self.owner_span
        } else if error.span == self.owner_span {
            self.projected_span
        } else {
            return None;
        };
        if error.stable_code() != Some("INCAN-T0126")
            || !error.related_spans().iter().any(|related| related.span == other)
        {
            return None;
        }
        let name = |slot: usize| {
            let offset = usize::from(call.receiver.is_some());
            match slot.checked_sub(offset) {
                Some(parameter) => call.parameters.get(parameter)?.name.as_deref(),
                None => Some("self"),
            }
        };
        Some(self.alias_refusal(alias, name(self.projected_slot)?, name(self.owner_slot)?))
    }

    /// Render a selected alias conflict with the same argument and binding provenance for both proofs.
    fn alias_refusal(&self, alias: &CanonicalSymbolId, projected: &str, owner: &str) -> CompileError {
        CompileError::type_error(
            format!(
                "Call arguments '{projected}' and '{owner}' conflict with live alias '{}'",
                alias.declaration_name
            ),
            self.projected_span,
        )
        .with_stable_code("INCAN-T0126")
        .with_related_span(self.owner_span, format!("overlapping argument '{owner}'"))
        .with_related_span(alias.declaration_span, "this alias borrows the same storage")
        .with_hint("Use .clone() when the argument should use independent storage")
    }

    /// The direct input may furnish a snapshot when its ABI requires one.
    pub(crate) fn allows_copy(&self) -> bool {
        self.repair == OverlapRepair::Copy
    }

    /// Copyable direct inputs can be settled by Body IR without admitting a conflicting alias transfer.
    pub(crate) fn requires_refusal_check(&self) -> bool {
        !matches!(self.repair, OverlapRepair::Copy | OverlapRepair::CopyOwner)
    }
}

/// Give a proven graph conflict the selected call's argument names without changing graph admission.
pub(super) fn describe_proven_alias_conflicts(
    facts: &TypeCheckInfo,
    overlaps: &[(Span, Vec<CallInputOverlap>)],
    errors: Vec<CompileError>,
) -> Vec<CompileError> {
    if overlaps.is_empty() || errors.is_empty() {
        return errors;
    }
    let mut described = Vec::with_capacity(errors.len());
    for error in errors {
        let replacement = overlaps.iter().find_map(|(site, pairs)| {
            let call = facts.protocols.explicit_input_calls.get(site)?;
            pairs
                .iter()
                .find_map(|pair| pair.describe_proven_conflict(call, &error))
        });
        if let Some(replacement) = replacement {
            if !described.contains(&replacement) {
                described.push(replacement);
            }
        } else {
            described.push(error);
        }
    }
    described
}

/// Read the settled parameter and receiver authority consumed by native argument lowering.
pub(crate) fn settled_call_access(frame: &Body, slot: usize) -> Option<IncanInputAccess> {
    let parameter = frame.params.get(slot)?;
    let access = match parameter.input_access {
        IncanInputAccess::Inferred => match frame.locals.get(parameter.local.index()).map(|local| &local.origin) {
            Some(LocalOrigin::Receiver { mutable: false }) => IncanInputAccess::Shared,
            Some(LocalOrigin::Receiver { mutable: true }) => IncanInputAccess::Exclusive,
            _ if matches!(parameter.ty, IncanType::Ref(_)) => IncanInputAccess::Shared,
            _ if matches!(parameter.ty, IncanType::RefMut(_)) => IncanInputAccess::Exclusive,
            _ if parameter.mutable
                && !parameter.native_owned
                && !parameter.ty.abi_v0_facts().ownership.is_trivially_copy() =>
            {
                IncanInputAccess::Exclusive
            }
            _ if !parameter.native_owned
                && !frame.is_generator()
                && parameter.ty.collection().is_some_and(|(id, _)| {
                    matches!(
                        id,
                        CollectionTypeId::List | CollectionTypeId::Dict | CollectionTypeId::Set
                    )
                }) =>
            {
                IncanInputAccess::Shared
            }
            _ => IncanInputAccess::Owned,
        },
        access => access,
    };
    Some(access)
}

/// One source operand after checking its exact storage and binding.
struct InputPlace {
    place: Place,
    slot: usize,
    span: Span,
    alias: Option<CanonicalSymbolId>,
}

impl TypeChecker {
    /// Retain genuine direct-place overlaps at the canonical argument slots, including the receiver.
    /// Refuse a native snapshot without proven Copy or Clone when evaluating a later input already transfers its owner.
    pub(in crate::typechecker) fn record_call_input_overlaps(&mut self, expr: &Spanned<Expr>) {
        let (receiver, arguments) = match &expr.node {
            Expr::Call(_, _, args) => (None, args),
            Expr::MethodCall(receiver, _, _, args) => (Some(receiver.as_ref()), args),
            _ => return,
        };
        let Some(call) = self
            .type_info
            .protocols
            .explicit_input_calls
            .get(&expr.span)
            .filter(|call| selected(call))
        else {
            return;
        };
        let offset = usize::from(call.receiver.is_some());
        if arguments.len() + offset < 2 {
            return;
        }
        let mut places = Vec::new();
        if let Some(value) = receiver.filter(|_| offset == 1)
            && let Some(place) = direct_place(&self.type_info, value)
        {
            places.push(InputPlace {
                place,
                slot: 0,
                span: value.span,
                alias: None,
            });
        }
        let mut selected_inputs = Self::arguments_with_parameter_slots(&call.parameters, arguments);
        if call.evaluates_in_declaration_order()
            && arguments.iter().any(|argument| matches!(argument, CallArg::Named(..)))
        {
            selected_inputs.sort_by_key(|(_, slot)| *slot);
        }
        let mut refusals = Vec::new();
        let mut snapshots = Vec::new();
        for (value, slot) in selected_inputs {
            let Some(slot) = slot else { continue };
            for snapshot in self.checked_input_snapshots(call, slot, value, &places) {
                match snapshot {
                    Ok(snapshot) => snapshots.push(snapshot),
                    Err(refusal) => refusals.push(refusal),
                }
            }
            if let Some(place) = direct_place(&self.type_info, value) {
                places.push(InputPlace {
                    place,
                    slot: slot + offset,
                    span: value.span,
                    alias: None,
                });
            }
        }
        snapshots.extend(self.overlap_pairs(call, &places, false));
        self.errors.extend(refusals);
        self.retain_overlap_pairs(expr.span, snapshots);
    }

    /// Retain the checked earlier projection and the exact later transfer. A transfer inside a carrier
    /// consumes the owner during argument evaluation, so its independent snapshot must exist before then.
    fn checked_input_snapshots(
        &self,
        call: &InputCall,
        slot: usize,
        value: &Spanned<Expr>,
        earlier: &[InputPlace],
    ) -> Vec<Result<CallInputOverlap, CompileError>> {
        if !earlier.iter().any(|input| !input.place.projection.is_empty()) {
            return Vec::new();
        }
        let Some(transferred) = self.transferred_input_source(call, slot, value) else {
            return Vec::new();
        };
        let Some(owner) = direct_place(&self.type_info, transferred) else {
            return Vec::new();
        };
        earlier
            .iter()
            .filter_map(|input| {
                if input.place.projection.is_empty() || !input.place.overlaps(&owner) {
                    return None;
                }
                let ty = self.type_info.expr_type(input.span)?;
                self.rust_identity_for_type(ty)?;
                if self.argument_has_checked_copy(ty) {
                    return (transferred.span != value.span
                        && self.prospective_call_access(call, input) == Some(IncanInputAccess::Inferred))
                    .then_some(Ok(CallInputOverlap {
                        projected_slot: input.slot,
                        owner_slot: slot + usize::from(call.receiver.is_some()),
                        projected_span: input.span,
                        owner_span: transferred.span,
                        repair: OverlapRepair::Copy,
                    }));
                }
                let ty = self.diagnostic_type(ty);
                Some(Err(CompileError::type_error(
                    format!("Earlier argument needs an independent '{ty}' before its owner transfers"),
                    input.span,
                )
                .with_stable_code("INCAN-T0126")
                .with_related_span(transferred.span, "this input gives away the owner")
                .with_hint(
                    "The selected Rust type has no retained Copy or Clone implementation",
                )))
            })
            .collect()
    }

    /// Locate an exact transfer performed while evaluating an argument. Builtin carriers store their payload even
    /// if the receiving slot itself lends the completed carrier.
    fn transferred_input_source<'a>(
        &self,
        call: &InputCall,
        slot: usize,
        value: &'a Spanned<Expr>,
    ) -> Option<&'a Spanned<Expr>> {
        let mut source = value;
        let mut stored = false;
        loop {
            if let Expr::Paren(inner) = &source.node {
                source = inner;
            } else if let Some((_, [CallArg::Positional(payload)])) =
                super::builtins::carrier_construction(&self.type_info, source)
            {
                source = payload;
                stored = true;
            } else {
                break;
            }
        }
        let ty = self.type_info.expr_type(source.span)?;
        if stored {
            return self.value_type_cannot_be_copied(ty).then_some(source);
        }
        let contract = self.type_info.selected_prospective_input_contract(call).ok()?;
        let access = self.type_info.selected_input_access(call, contract, slot).ok()?;
        (access == IncanInputAccess::Owned && !self.input_copy_value(ty)).then_some(source)
    }

    /// Resolve selected arguments through local loans already introduced by source flow.
    pub(super) fn alias_call_overlaps<'a, 'b>(
        &self,
        call: &InputCall,
        inputs: impl Iterator<Item = (usize, &'a Spanned<Expr>)>,
        borrowed_place: impl Fn(&CanonicalSymbolId) -> Option<&'b Place>,
    ) -> Vec<CallInputOverlap> {
        if !selected(call) {
            return Vec::new();
        }
        let places = inputs
            .filter_map(|(slot, expression)| {
                let Place { root, mut projection } = direct_place(&self.type_info, expression)?;
                let Root::Binding(binding) = root else {
                    return None;
                };
                let (place, alias) = match borrowed_place(&binding) {
                    Some(borrowed) => {
                        let mut original = borrowed.clone();
                        original.projection.append(&mut projection);
                        (original, Some(binding))
                    }
                    None => (
                        Place {
                            root: Root::Binding(binding),
                            projection,
                        },
                        None,
                    ),
                };
                Some(InputPlace {
                    place,
                    slot,
                    span: expression.span,
                    alias,
                })
            })
            .collect::<Vec<_>>();
        self.overlap_pairs(call, &places, true)
    }

    /// Keep a pair only when its places overlap and a selected input can invalidate the other's storage.
    fn overlap_pairs(&self, call: &InputCall, places: &[InputPlace], aliases_only: bool) -> Vec<CallInputOverlap> {
        let mut result = Vec::new();
        for owner in places {
            let Some(owner_type) = self.type_info.expr_type(owner.span) else {
                continue;
            };
            let access = self.prospective_call_access(call, owner);
            let exclusive = access == Some(IncanInputAccess::Exclusive);
            let takes = matches!(access, Some(IncanInputAccess::Owned | IncanInputAccess::Inferred))
                && !self.input_copy_value(owner_type);
            if !exclusive && !takes {
                continue;
            }
            for projected in places {
                if projected.slot == owner.slot || !projected.place.overlaps(&owner.place) {
                    continue;
                }
                let projected_access = self.prospective_call_access(call, projected);
                // Rust's two-phase borrow: a declared `BorrowedMut[T]` alias passed whole before a later read of what
                // it borrows is reserved until the call, so that read keeps the snapshot rule of any exclusive input.
                let reserved = exclusive
                    && owner.slot < projected.slot
                    && owner.alias.is_some()
                    && matches!(owner_type, ResolvedType::RefMut(_))
                    && !matches!(
                        projected_access,
                        Some(IncanInputAccess::Exclusive | IncanInputAccess::Owned)
                    );
                let alias = projected.alias.as_ref().or(owner.alias.as_ref()).filter(|_| !reserved);
                if aliases_only && alias.is_none() {
                    continue;
                }
                let Some(ty) = self.type_info.expr_type(projected.span) else {
                    continue;
                };
                if projected_access.is_none() {
                    continue;
                }
                let repair = if let Some(alias) = alias {
                    if takes && self.argument_has_checked_copy(owner_type) {
                        if owner.alias.is_some() {
                            // Passing borrowed contents by value already materializes the ordinary owned input.
                            continue;
                        }
                        OverlapRepair::CopyOwner
                    } else {
                        OverlapRepair::Alias(alias.clone())
                    }
                } else if exclusive && projected_access == Some(IncanInputAccess::Exclusive) {
                    if projected.slot > owner.slot {
                        continue;
                    }
                    OverlapRepair::Exclusive
                } else {
                    if self.input_copy_value(ty)
                        || (!exclusive
                            && access != Some(IncanInputAccess::Owned)
                            && !self.value_type_cannot_be_copied(owner_type))
                        || projected_access == Some(IncanInputAccess::Exclusive)
                    {
                        continue;
                    }
                    if self.argument_has_checked_copy(ty) {
                        OverlapRepair::Copy
                    } else {
                        OverlapRepair::Uncloneable(self.diagnostic_type(ty))
                    }
                };
                result.push(CallInputOverlap {
                    projected_slot: projected.slot,
                    owner_slot: owner.slot,
                    projected_span: projected.span,
                    owner_span: owner.span,
                    repair,
                });
            }
        }
        result
    }

    /// The checked mutable argument marker distinguishes a write-through input from a by-value mut parameter.
    fn prospective_call_access(&self, call: &InputCall, input: &InputPlace) -> Option<IncanInputAccess> {
        let offset = usize::from(call.receiver.is_some());
        if input.slot < offset {
            return call.receiver.map(|receiver| match receiver {
                Receiver::Mutable => IncanInputAccess::Exclusive,
                Receiver::Immutable => IncanInputAccess::Shared,
            });
        }
        let slot = input.slot - offset;
        let contract = self.type_info.selected_prospective_input_contract(call).ok()?;
        let access = self.type_info.selected_input_access(call, contract, slot).ok()?;
        if access == IncanInputAccess::Inferred && call.parameters.get(slot)?.is_mut {
            if self.mutation.mut_argument_writes_through(input.span, slot) == Some(false) {
                return None;
            }
            return Some(IncanInputAccess::Exclusive);
        }
        Some(access)
    }

    /// Keep a single record for the selected call, preferring bound loan identity over its direct spelling.
    pub(super) fn retain_overlap_pairs(&mut self, span: Span, pairs: Vec<CallInputOverlap>) {
        if pairs.is_empty() {
            return;
        }
        let target = &self.type_info.protocols.explicit_input_calls[&span].callee;
        let overlaps = self
            .type_info
            .protocols
            .call_input_overlaps
            .entry(span)
            .or_insert_with(|| CallInputOverlaps {
                target: target.clone(),
                pairs: Vec::new(),
            });
        for pair in pairs {
            if matches!(pair.repair, OverlapRepair::Alias(_) | OverlapRepair::CopyOwner) {
                overlaps.pairs.retain(|direct| {
                    let same = direct.projected_slot == pair.projected_slot && direct.owner_slot == pair.owner_slot;
                    let reversed = direct.owner_slot == pair.projected_slot && direct.projected_slot == pair.owner_slot;
                    !(same || reversed && matches!(pair.repair, OverlapRepair::Alias(_)))
                });
            }
            overlaps.pairs.push(pair);
        }
    }
}

impl TypeCheckInfo {
    /// Return the checked pairs whose arguments can overlap at this exact selected call.
    pub(crate) fn call_input_overlaps(&self, span: Span) -> Option<&CallInputOverlaps> {
        self.protocols.call_input_overlaps.get(&span)
    }

    /// The declarations whose published passing modes can change an overlapping source call.
    pub fn call_overlap_targets(&self) -> impl Iterator<Item = &CanonicalSymbolId> {
        self.protocols.call_input_overlaps.values().map(|call| &call.target)
    }
}

/// Only a selected source declaration publishes the settled passing modes this check reads.
fn selected(call: &InputCall) -> bool {
    matches!(call.kind, InputCallKind::Ordinary | InputCallKind::Explicit)
        && matches!(
            call.callee.origin,
            SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }
        )
}

/// Follow canonical members and structural projections, excluding computed properties.
fn direct_place(facts: &TypeCheckInfo, value: &Spanned<Expr>) -> Option<Place> {
    match &value.node {
        Expr::Paren(inner) => direct_place(facts, inner),
        Expr::Ident(_) | Expr::SelfExpr => {
            let identity = facts.resolved_identity(value.span)?;
            matches!(
                identity.kind,
                SemanticSourceTargetKind::Local
                    | SemanticSourceTargetKind::Parameter
                    | SemanticSourceTargetKind::Receiver
                    | SemanticSourceTargetKind::Static
            )
            .then(|| Place {
                root: Root::Binding(identity.clone()),
                projection: Vec::new(),
            })
        }
        Expr::Field(base, _) => {
            if let Some(identity) = facts
                .resolved_identity(value.span)
                .filter(|identity| identity.kind == SemanticSourceTargetKind::Static)
            {
                return Some(Place {
                    root: Root::Binding(identity.clone()),
                    projection: Vec::new(),
                });
            }
            let projections = stored_field_projections(facts, value)?;
            let mut place = direct_place(facts, base)?;
            place.projection.extend(projections);
            Some(place)
        }
        Expr::Index(base, index) if super::place_bindings::checked_place(facts, value) => {
            let mut place = direct_place(facts, base)?;
            place.projection.push(Projection::Element(index.span));
            Some(place)
        }
        _ => None,
    }
}

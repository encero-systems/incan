//! Retain checked call inputs that need their settled passing modes to decide an overlap.

use incan_semantics_core::body_ir::{Body, LocalOrigin};
use incan_semantics_core::{CanonicalSymbolId, IncanInputAccess, SemanticSourceTargetKind, SymbolOrigin};

use crate::ast::{Expr, Receiver, Span, Spanned};
use crate::diagnostics::{CompileError, errors};
use crate::symbols::ResolvedType;
use crate::typechecker::{TypeCheckInfo, TypeChecker};

use super::flow::{Place, Projection, Root};
use super::{InputCall, InputCallKind, source::call_results::stored_projection_identity};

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
        let projected_access = settled_access(frame, self.projected_slot)?;
        let owner_access = settled_access(frame, self.owner_slot)?;
        let exclusive = owner_access == IncanInputAccess::Exclusive;
        let taken = owner_access == IncanInputAccess::Owned;
        if let OverlapRepair::Alias(alias) = &self.repair {
            if !(exclusive || taken || projected_access == IncanInputAccess::Exclusive) {
                return None;
            }
            return Some(
                CompileError::type_error(
                    format!(
                        "Call arguments '{}' and '{}' conflict with live alias '{}'",
                        projected.name, owner.name, alias.declaration_name
                    ),
                    self.projected_span,
                )
                .with_stable_code("INCAN-T0126")
                .with_related_span(self.owner_span, format!("overlapping argument '{}'", owner.name))
                .with_related_span(alias.declaration_span, "this alias borrows the same storage")
                .with_hint("Use .clone() when the argument should use independent storage"),
            );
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

    /// The direct input may furnish a snapshot when its ABI requires one.
    pub(crate) fn allows_copy(&self) -> bool {
        self.repair == OverlapRepair::Copy
    }
}

/// Read the settled parameter and receiver authority consumed by native argument lowering.
pub(crate) fn settled_access(frame: &Body, slot: usize) -> Option<IncanInputAccess> {
    let parameter = frame.params.get(slot)?;
    let access = match parameter.input_access {
        IncanInputAccess::Inferred => match frame.locals.get(parameter.local.index()).map(|local| &local.origin) {
            Some(LocalOrigin::Receiver { mutable: false }) => IncanInputAccess::Shared,
            Some(LocalOrigin::Receiver { mutable: true }) => IncanInputAccess::Exclusive,
            _ if parameter.mutable
                && !parameter.native_owned
                && !parameter.ty.abi_v0_facts().ownership.is_trivially_copy() =>
            {
                IncanInputAccess::Exclusive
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
        for (value, slot) in Self::arguments_with_parameter_slots(&call.parameters, arguments) {
            if let Some(slot) = slot
                && let Some(place) = direct_place(&self.type_info, value)
            {
                places.push(InputPlace {
                    place,
                    slot: slot + offset,
                    span: value.span,
                    alias: None,
                });
            }
        }
        let pairs = self.overlap_pairs(call, &places, false);
        self.retain_overlap_pairs(expr.span, pairs);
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
                    OverlapRepair::Alias(alias.clone())
                } else if exclusive && projected_access == Some(IncanInputAccess::Exclusive) {
                    if projected.slot > owner.slot {
                        continue;
                    }
                    OverlapRepair::Exclusive
                } else {
                    if self.input_copy_value(ty)
                        || (!exclusive && !self.value_type_cannot_be_copied(owner_type))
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
            if matches!(pair.repair, OverlapRepair::Alias(_)) {
                overlaps.pairs.retain(|direct| {
                    let same = direct.projected_slot == pair.projected_slot && direct.owner_slot == pair.owner_slot;
                    let reversed = direct.owner_slot == pair.projected_slot && direct.projected_slot == pair.owner_slot;
                    !(same || reversed)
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
        Expr::Field(base, name) => {
            if let Some(identity) = facts
                .resolved_identity(value.span)
                .filter(|identity| identity.kind == SemanticSourceTargetKind::Static)
            {
                return Some(Place {
                    root: Root::Binding(identity.clone()),
                    projection: Vec::new(),
                });
            }
            let projection = if let Some(field) = stored_projection_identity(facts, value) {
                Projection::Field(field.clone())
            } else {
                let slot = name.parse::<usize>().ok()?;
                facts.expr_type(base.span)?.tuple_elements()?.get(slot)?;
                Projection::TupleSlot(slot)
            };
            let mut place = direct_place(facts, base)?;
            place.projection.push(projection);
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

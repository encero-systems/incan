//! Project an authenticated invocation into the facts required by native argument materialization.

use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, IncanInputAccess};

use super::{CheckedInputBody, TypeCheckInfo, flow};
use crate::symbols::CallableParam;

/// A checked input source names existing storage, a retained view-carrying local or a real invocation-bounded
/// temporary.
pub(crate) enum CheckedInputSource {
    /// Field projections retain canonical declaration identities rather than matching display names.
    Place {
        root: CanonicalSymbolId,
        fields: Vec<CanonicalSymbolId>,
        /// Projection positions with a dynamic index or the checked ordinal of a structural tuple field.
        elements: Vec<(usize, Option<usize>)>,
    },
    /// A stored aggregate owns its carrier while retaining a checked loan to one borrowed component.
    CarriedLocal,
    /// The native call materializes the reference while the source graph tracks the storage it borrows.
    NativeReference(HirSourceSpan),
    /// The source graph owns the temporary's expression and invocation ancestry.
    Temporary,
}

/// One argument in actual evaluation order, with its original written position kept separately.
pub(crate) struct CheckedInputArgument {
    pub span: HirSourceSpan,
    pub slot: usize,
    pub written_position: usize,
    pub access: IncanInputAccess,
    pub source: Option<CheckedInputSource>,
    /// Existing storage has an authenticated current-source ordinary read classification.
    pub ordinary_read: bool,
    /// An ordinary read that may need independent storage before another input takes its owner.
    pub copies_if_overlapping: bool,
}

/// A method receiver borrowed for one invocation: shared for `self`, exclusive for `mut self`.
pub(crate) struct CheckedInputReceiver {
    pub source: Option<CheckedInputSource>,
    pub exclusive: bool,
    pub owned: bool,
}

/// Instantiated value parameters and authenticated source access belong to one selected invocation.
pub(crate) struct CheckedInputInvocation<'a> {
    pub parameters: &'a [CallableParam],
    pub arguments: Vec<CheckedInputArgument>,
    pub receiver: Option<CheckedInputReceiver>,
    /// Direct functions evaluate selected slots in declaration order; callable values and methods keep written order.
    pub declaration_order: bool,
    /// The parameters of a held callable still carry their authored wrappers.
    pub indirect: bool,
}

impl<'a> CheckedInputBody<'a> {
    /// Identify a source invocation that this body proved, including an ordinary operator slot with checked loans.
    pub(crate) fn has_invocation(&self, span: HirSourceSpan) -> bool {
        self.graph.invocations.contains_key(&span)
    }

    /// Select exactly the call already authenticated in this body's flow. Missing or unsupported source facts
    /// refuse rather than recovering access from the native signature or the spelling of the function.
    /// Current-source read classifications keep ordinary value settlement beside explicit input slots.
    pub(crate) fn invocation(
        &self,
        span: HirSourceSpan,
        callee: &CanonicalSymbolId,
    ) -> Result<CheckedInputInvocation<'a>, &'static str> {
        let invocation = self
            .graph
            .invocations
            .get(&span)
            .ok_or("explicit invocation has no source flow binding")?;
        if &invocation.callee != callee {
            return Err("explicit invocation selected a different canonical callee");
        }
        let call = self
            .facts
            .protocols
            .explicit_input_calls
            .get(&span)
            .ok_or("explicit invocation has no checked parameters")?;
        let mut arguments = Vec::with_capacity(invocation.arguments.len());
        let overlaps = self
            .facts
            .call_input_overlaps(span)
            .filter(|inputs| &inputs.target == callee);
        for argument in &invocation.arguments {
            let source = if let Some(producer) = self.native_reference_argument(argument) {
                Some(CheckedInputSource::NativeReference(producer))
            } else {
                argument.source.as_ref().map(project_source).transpose()?
            };
            arguments.push(CheckedInputArgument {
                span: argument.span,
                slot: argument.slot,
                written_position: argument.written_position,
                access: argument.access,
                source,
                ordinary_read: self
                    .graph
                    .value_uses
                    .get(&argument.span)
                    .is_some_and(|value| value.kind == flow::ValueUseKind::Read),
                copies_if_overlapping: overlaps.is_some_and(|inputs| {
                    inputs
                        .pairs
                        .iter()
                        .any(|pair| pair.projected_span == argument.span && pair.allows_copy())
                }),
            });
        }
        let receiver = if invocation.receiver_owned {
            Some(CheckedInputReceiver {
                source: invocation.receiver_source.as_ref().map(project_source).transpose()?,
                exclusive: false,
                owned: true,
            })
        } else {
            invocation
                .receiver
                .map(|loan| {
                    let loan = self
                        .graph
                        .loans
                        .get(loan.0)
                        .ok_or("explicit method receiver has no checked loan")?;
                    Ok::<_, &'static str>(CheckedInputReceiver {
                        source: Some(project_source(&loan.source)?),
                        exclusive: loan.kind == flow::LoanKind::Exclusive,
                        owned: false,
                    })
                })
                .transpose()?
        };
        Ok(CheckedInputInvocation {
            parameters: &call.parameters,
            arguments,
            receiver,
            declaration_order: call.evaluates_in_declaration_order(),
            indirect: call.kind == super::super::InputCallKind::Indirect,
        })
    }

    /// Authenticate a native reference produced inside this argument. Its reborrow must descend from the
    /// selected call's retained result loan, while the parent place remains the authority for conflicts.
    fn native_reference_argument(&self, argument: &flow::InvocationArgument) -> Option<HirSourceSpan> {
        let loan = self.graph.loans.get(argument.loan?.0)?;
        let result = self.graph.loans.get(loan.parent?.0)?;
        let span = result.span;
        if span.start < argument.span.start || span.end > argument.span.end || loan.source != result.source {
            return None;
        }
        let call = self.facts.rust.checked_calls.get(&span)?;
        matches!(
            call.return_type,
            crate::symbols::ResolvedType::Ref(_) | crate::symbols::ResolvedType::RefMut(_)
        )
        .then_some(span)
    }
}

impl TypeCheckInfo {
    /// The substituted input whose type parameter supplies the selected source result's stored dependency.
    pub(crate) fn retained_generic_result_source(
        &self,
        span: HirSourceSpan,
    ) -> Option<&crate::ownership_metadata::SourceSlot> {
        self.protocols
            .explicit_input_calls
            .get(&span)?
            .generic_result_source
            .as_ref()
    }

    /// The selected storage owner of an indirect call with authored input modes. A projected value can have a
    /// different syntax span than its storage declaration, so the checked call fact supplies the identity.
    pub(crate) fn held_function_call_target(&self, span: HirSourceSpan) -> Option<&CanonicalSymbolId> {
        self.protocols
            .explicit_input_calls
            .get(&span)
            .filter(|call| {
                call.kind == super::super::InputCallKind::Indirect
                    && call
                        .parameters
                        .iter()
                        .any(|slot| self.checked_function_input(&slot.ty).is_some())
            })
            .map(|call| &call.callee)
    }

    /// The direct returned view a selected call produces, read from its callee's contract: the access, the source
    /// slot and the declared stored-field path. Calls without a direct returned view, including calls whose view is
    /// carried in a `Result` or `Option`, or without selected facts, give `None`.
    pub(crate) fn selected_call_view(
        &self,
        span: HirSourceSpan,
    ) -> Option<(
        IncanInputAccess,
        crate::ownership_metadata::SourceSlot,
        Vec<CanonicalSymbolId>,
    )> {
        let view = self
            .selected_returned_view(span)
            .filter(|view| view.component.is_empty())?;
        Some((view.access, view.source.slot.clone(), view.source.fields.clone()))
    }

    /// The returned view a selected call carries in one payload of its result, with the same access, source slot
    /// and stored-field path as a direct view, and the payload carrying it: `0` for `Ok` or `Some`, `1` for `Err`,
    /// or the borrowed element's position in a tuple.
    pub(crate) fn selected_carried_view(
        &self,
        span: HirSourceSpan,
    ) -> Option<(
        IncanInputAccess,
        crate::ownership_metadata::SourceSlot,
        Vec<CanonicalSymbolId>,
        usize,
    )> {
        let view = self.selected_returned_view(span)?;
        Some((
            view.access,
            view.source.slot.clone(),
            view.source.fields.clone(),
            view.carried?,
        ))
    }

    /// Select a builtin carrier's payload regardless of whether that payload names the substituted place
    /// or stores a returned reference.
    pub(super) fn selected_builtin_carrier_payload(&self, span: HirSourceSpan) -> Option<usize> {
        let view = self.selected_returned_view(span)?;
        view.carried
            .or_else(|| crate::ownership_metadata::builtin_carrier_payload(self.expr_type(span)?, view.component))
    }

    /// The returned view stored inside a user-defined or nested aggregate, including its complete result component.
    pub(crate) fn selected_aggregate_view(
        &self,
        span: HirSourceSpan,
    ) -> Option<(
        IncanInputAccess,
        crate::ownership_metadata::SourceSlot,
        Vec<CanonicalSymbolId>,
        Vec<usize>,
    )> {
        let view = self
            .selected_returned_view(span)
            .filter(|view| !view.component.is_empty() && view.carried.is_none())?;
        Some((
            view.access,
            view.source.slot.clone(),
            view.source.fields.clone(),
            view.component.to_vec(),
        ))
    }

    /// The returned view of the explicit-input call at `span`, read from its selected input contract; `None` when the
    /// call is not explicit, its contract is unavailable, or it returns no view.
    pub(in crate::typechecker::ownership_contracts) fn selected_returned_view(
        &self,
        span: HirSourceSpan,
    ) -> Option<crate::ownership_metadata::ReturnedView<'_>> {
        let call = self.protocols.explicit_input_calls.get(&span)?;
        let contract = self.selected_input_contract(call).ok()?;
        crate::ownership_metadata::returned_view(contract).ok()?
    }

    /// Select the explicit route even when its owning body proof is absent, so defaults and indirect evaluations
    /// cannot fall back to ordinary inferred passing merely because the supported source flow was unavailable.
    pub(crate) fn has_explicit_input_invocation(
        &self,
        span: HirSourceSpan,
        callee: Option<&CanonicalSymbolId>,
    ) -> bool {
        self.protocols
            .explicit_input_calls
            .get(&span)
            .is_some_and(|call| call.kind != super::InputCallKind::Ordinary)
            || callee
                .and_then(|callee| self.declarations.ownership_contracts.get(callee))
                .is_some_and(|contract| {
                    contract.result_source.is_some()
                        || contract.modes.iter().any(|mode| mode.component.parameter.is_some())
                })
    }
}

/// Project the checked shape of stored fields, tuple slots, and evaluated indices for Body IR authentication.
pub(super) fn project_source(source: &flow::Place) -> Result<CheckedInputSource, &'static str> {
    match &source.root {
        flow::Root::Binding(root) => {
            let mut fields = Vec::with_capacity(source.projection.len());
            let mut elements = Vec::new();
            for (position, projection) in source.projection.iter().enumerate() {
                match projection {
                    flow::Projection::Field(field) => fields.push(field.clone()),
                    flow::Projection::Element(_) => elements.push((position, None)),
                    flow::Projection::TupleSlot(slot) => elements.push((position, Some(*slot))),
                }
            }
            Ok(CheckedInputSource::Place {
                root: root.clone(),
                fields,
                elements,
            })
        }
        flow::Root::Temporary { .. } if source.projection.is_empty() => Ok(CheckedInputSource::Temporary),
        _ => Err("explicit temporary input has an unsupported projection"),
    }
}

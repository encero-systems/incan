//! Declare the contextual input forwarder for a checked named function value.

use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, Parameter, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{Body, CallableTarget, Callee as SourceCallee, Rvalue, Statement, StatementKind};
use incan_semantics_core::{IncanInputAccess, IncanType, SemanticSourceTargetKind};
use internal_models_native::namespace_nominal_records::{CallableItemFacts, ClosureBranch, OwnedCloneKind};

use crate::call_arguments::declare_call_parameter_type;
use crate::callable_adapters::{InputTransfer, adapter_argument, item_adapter_name};
use crate::closures::callable_signature;
use crate::function_frames::FrameSelection;
use crate::helper_sites::HelperSite;

/// Retain the checked target of a stateless item whose destination requests an input contract.
pub(crate) fn checked_named_item(
    owner: &Body,
    source: &Statement,
    statement: usize,
    branches: &[ClosureBranch],
) -> Option<CallableItemFacts> {
    let StatementKind::Assign {
        place,
        rvalue: Rvalue::Closure {
            captured_operands,
            body,
            ..
        },
    } = &source.kind
    else {
        return None;
    };
    if !body.function_item || !captured_operands.is_empty() || !body.capture_locals.is_empty() {
        return None;
    }
    let destination = crate::nominal_frames::whole_slot(place)?;
    let IncanType::Function { params, .. } = &owner.locals.get(destination)?.ty else {
        return None;
    };
    if !params.iter().any(|parameter| {
        matches!(
            parameter.input_access,
            IncanInputAccess::Owned | IncanInputAccess::Shared | IncanInputAccess::InferredShared
        )
    }) {
        return None;
    }
    let [
        Statement {
            kind:
                StatementKind::Call {
                    callee: SourceCallee::Function(CallableTarget::Named(target)),
                    ..
                },
            ..
        },
    ] = body.stmts.as_slice()
    else {
        return None;
    };
    let identity = target.canonical.as_ref()?;
    if identity.kind != SemanticSourceTargetKind::Function || target.builtin.is_some() {
        return None;
    }
    Some(CallableItemFacts {
        target: identity.clone(),
        arguments: target.type_args.clone(),
        destination,
        statement,
        branches: branches.to_vec(),
        start: source.span.start,
    })
}

/// Native signature and injected operations selected for one contextual named-item adapter.
pub(crate) struct ItemAdapter {
    name: String,
    parameters: Vec<Parameter>,
    result: PlanType,
    span: SourceSpan,
    effects: Vec<Callee>,
}

impl ItemAdapter {
    /// Close the original and contextual signatures, preparing the corresponding argument transfers.
    pub(crate) fn declare(
        frame: &FrameSelection<'_>,
        item: &CallableItemFacts,
        contextual: &PlanType,
        intrinsics: &[EnumDeclaration],
        owner: &str,
        span: &SourceSpan,
        externals: &mut Vec<ExternalFunction>,
    ) -> Result<Option<Self>, String> {
        let target = frame.module.body_for_canonical_target(&item.target).or_else(|| {
            if let Some(position) = frame.program.body_indices.unique(&item.target) {
                return frame.module.bodies.get(position);
            }
            frame
                .module
                .loaf_callables
                .iter()
                .find(|call| call.canonical == item.target)?
                .declaration_frame()
        });
        let Some(target) = target else { return Ok(None) };
        let closed;
        let target = if item.arguments.is_empty() {
            target
        } else {
            let arguments = item
                .arguments
                .iter()
                .map(|ty| crate::type_parameters::substitute(ty, &frame.body.type_parameters, frame.type_arguments))
                .collect::<Result<Vec<_>, _>>()?;
            closed = crate::type_parameters::instantiate_declaration(target, &arguments, &[])?;
            &closed
        };
        let contextual = callable_signature(contextual)?;
        let Some((result, provided)) = contextual.split_last() else {
            return Err("checked named item lost its contextual return type".into());
        };
        let Some(IncanType::Function { params: parameters, .. }) =
            frame.body.locals.get(item.destination).map(|local| &local.ty)
        else {
            return Err("checked named item lost its contextual inputs".into());
        };
        if target.params.len() != provided.len() || parameters.len() != provided.len() {
            return Ok(None);
        }
        let mut differs = false;
        let mut effects = Vec::new();
        for ((provided, parameter), source) in provided.iter().zip(parameters).zip(&target.params) {
            let required = declare_call_parameter_type(
                frame.program,
                target.into(),
                source,
                frame.unions,
                intrinsics,
                frame.file,
            )?;
            let transfer = InputTransfer::select(provided, &required, parameter.input_access, source.input_access)?;
            differs |= provided != &required;
            declare_transfer(frame, transfer, provided, span, externals, &mut effects)?;
        }
        if !differs {
            return Ok(None);
        }
        let suffix = HelperSite::closure_suffix(&item.branches, item.statement);
        Ok(Some(Self {
            name: item_adapter_name(owner, &suffix),
            parameters: provided
                .iter()
                .enumerate()
                .map(|(index, ty)| adapter_argument(index, ty, span))
                .collect(),
            result: result.clone(),
            span: span.clone(),
            effects,
        }))
    }

    /// Lend the exact adapter header before any of the enclosing executable is authorized.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
            name: &self.name,
            parameters: &self.parameters,
            yield_parameter: None,
            return_type: &self.result,
            span: &self.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            injected_call: None,
            native_effects: &self.effects,
            rust_items: &[],
            future_callee: None,
        }
    }
}

/// Admit the native loan or materialization of one selected forwarded argument.
fn declare_transfer(
    frame: &FrameSelection<'_>,
    transfer: InputTransfer,
    provided: &PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    match transfer {
        InputTransfer::Direct | InputTransfer::Borrow => {}
        InputTransfer::ViewList => {
            let (leaf, depth) = crate::lists::list_shape(provided).ok_or("callable list view lost its carrier")?;
            let element = crate::lists::list_element(&leaf, depth);
            externals.push(crate::operand_borrows::list_slice_declaration(
                PlanType::ListRef(leaf, depth),
                &[element],
                false,
                span,
            )?);
        }
        InputTransfer::Materialize => {
            if let Some(copy) = crate::frame_collection_uses::declare_collection_copy(provided, span)? {
                externals.push(copy);
            } else if let Some(kind) = crate::frame_clone_uses::declare_copy_carrier(
                frame,
                provided.clone(),
                OwnedCloneKind::Value,
                span,
                externals,
            ) {
                effects.push(Callee {
                    kind,
                    span: span.clone(),
                });
            }
        }
    }
    Ok(())
}

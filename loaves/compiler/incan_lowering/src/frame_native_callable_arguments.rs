//! Declare the owning or lending ABI selected at a checked callable argument.

use std::collections::BTreeMap;

use incan_mir_plan_native::{EnumDeclaration, PlanType, SourceSpan};
use incan_semantics_core::{HirSourceSpan, IncanInputAccess};
use internal_models_native::namespace_nominal_records::{
    CallableArgumentFacts, CallableArgumentSource, ClosureFrameFacts,
};

use super::{FrameDeclaration, FrameSelection};
use crate::call_arguments::declare_call_parameter_type;
use crate::callable_item_declarations::{StoredItemUses, materialized_signature};
use crate::callable_values::{CallableArgumentMode, CallableView};
use crate::checked_values::indexed_location;
use crate::closure_evaluator::{BorrowedArgumentFrame, LiftedDeclaration, PointerCallableFrame};
use crate::closures::callable_signature;
use crate::helper_sites::HelperSite;
use crate::operation_recipes::OperationClosure;

impl FrameSelection<'_> {
    /// Lend the argument's actual evaluator carrier or its checked independent pointer storage.
    pub(super) fn declare_selected_callable_argument(
        &self,
        declaration: &mut FrameDeclaration,
        (argument, fact): (&CallableArgumentFacts, Option<usize>),
        sites: &[ClosureFrameFacts],
        carriers: &BTreeMap<usize, PlanType>,
        intrinsics: &[EnumDeclaration],
        stored_items: &mut StoredItemUses,
        operations: &mut OperationClosure,
    ) -> Result<(), String> {
        match argument.source {
            CallableArgumentSource::Local(slot) => {
                let carrier = match carriers.get(&(slot + 1)).filter(|_| argument.fields.is_empty()) {
                    Some(carrier) => std::borrow::Cow::Borrowed(carrier),
                    None => std::borrow::Cow::Owned(crate::frame_collection_uses::selected_field_type(
                        self,
                        slot,
                        &argument.fields,
                        intrinsics,
                    )?),
                };
                let selected = if argument.fields.is_empty() {
                    crate::scalar_reads::implicit_scalar_referent(&carrier)?.unwrap_or(&carrier)
                } else {
                    &carrier
                };
                self.declare_callable_argument(
                    declaration,
                    (argument, fact),
                    selected,
                    intrinsics,
                    (stored_items, operations),
                )?;
            }
            CallableArgumentSource::ScopedClosure(_) | CallableArgumentSource::Closure(_) => {
                if let Some(carrier) = argument
                    .closure_source(sites)
                    .and_then(|site| carriers.get(&(site.destination + 1)))
                {
                    self.declare_callable_argument(
                        declaration,
                        (argument, fact),
                        carrier,
                        intrinsics,
                        (stored_items, operations),
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Declare the owning view or lending envelope required by the checked call's selected native parameter.
    fn declare_callable_argument(
        &self,
        declaration: &mut FrameDeclaration,
        (argument, fact): (&CallableArgumentFacts, Option<usize>),
        carrier: &PlanType,
        intrinsics: &[EnumDeclaration],
        (stored_items, operations): (&mut StoredItemUses, &mut OperationClosure),
    ) -> Result<(), String> {
        if crate::frame_source_operands::constructor_kind(&argument.target.kind) {
            if let Some(expected) = stored_items.take_bound_argument(argument.start, argument.slot) {
                let span = indexed_location(
                    &declaration.line_starts,
                    &HirSourceSpan::new(argument.start, argument.start),
                    self.file,
                );
                let site = format!(
                    "{}{}",
                    HelperSite::closure_suffix(&argument.branches, argument.statement),
                    HelperSite::Input(argument.slot).suffix(),
                );
                let owner = declaration.native_owner().to_owned();
                if !matches!(argument.source, CallableArgumentSource::Local(slot)
                    if stored_items.has_named_materialization(slot, &span))
                {
                    stored_items.declare_pointer_conversions(
                        (&owner, &site, &span),
                        carrier,
                        &expected,
                        intrinsics,
                        &mut declaration.helpers,
                    )?;
                }
            }
            return Ok(());
        }
        let target = self
            .program
            .body_indices
            .unique(&argument.target)
            .and_then(|position| self.module.bodies.get(position))
            .or_else(|| {
                self.module
                    .loaf_callables
                    .iter()
                    .find(|callable| callable.canonical == argument.target)
                    .and_then(|callable| callable.declaration_frame())
            });
        let Some(target) = target else {
            return Ok(());
        };
        let Some(parameter) = target.params.get(argument.slot) else {
            return Ok(());
        };
        let access = parameter.input_access;
        if !matches!(access, IncanInputAccess::Inferred | IncanInputAccess::InferredShared) {
            return Ok(());
        }
        let expected = if target.type_parameters.is_empty() {
            declare_call_parameter_type(
                self.program,
                target.into(),
                parameter,
                self.unions,
                intrinsics,
                self.file,
            )?
        } else {
            let Some(bound) = stored_items.take_bound_argument(argument.start, argument.slot) else {
                return Ok(());
            };
            bound
        };
        let span = indexed_location(
            &declaration.line_starts,
            &HirSourceSpan::new(argument.start, argument.start),
            self.file,
        );
        // An inferred shared parameter can lend a fresh owned environment, including one that stores a pointer.
        if let Some(signature) = materialized_signature(&expected, access) {
            match carrier {
                PlanType::FunctionItem(name, actual) if actual == signature => {
                    let owner = declaration.native_owner().to_owned();
                    stored_items.declare_constructor(&owner, name, (signature, false), &span, &mut declaration.helpers);
                }
                PlanType::FunctionPointer(actual)
                    if actual == signature
                        && !matches!(argument.source, CallableArgumentSource::Local(slot)
                            if stored_items.has_named_materialization(slot, &span)) =>
                {
                    declare_pointer_argument(declaration, (argument, fact), signature, &span, operations)?;
                }
                _ => {}
            }
            return Ok(());
        }
        let owned_carrier = match (access, &expected) {
            (IncanInputAccess::Inferred, PlanType::Enum(..)) => Some(std::borrow::Cow::Borrowed(&expected)),
            (IncanInputAccess::InferredShared, PlanType::EnumRef(..)) => Some(std::borrow::Cow::Owned(
                crate::explicit_arguments::reference_contract(&expected)?.0,
            )),
            _ => None,
        };
        if let Some(owned) = owned_carrier {
            let site = argument_site(argument);
            let owner = declaration.native_owner().to_owned();
            let signature = crate::callable_calls::carrier_callable_signature(carrier, &owned, intrinsics);
            match (carrier, signature) {
                (PlanType::FunctionItem(name, _), Some(signature)) => {
                    stored_items.declare_constructor(&owner, name, (signature, false), &span, &mut declaration.helpers);
                }
                (PlanType::FunctionPointer(_), Some(signature)) => {
                    declare_pointer_argument(declaration, (argument, fact), signature, &span, operations)?;
                }
                _ => stored_items.declare_pointer_conversions(
                    (&owner, &site, &span),
                    carrier,
                    &owned,
                    intrinsics,
                    &mut declaration.helpers,
                )?,
            }
        }
        declare_lending_argument(declaration, (argument, fact), carrier, expected, &span, operations)
    }
}

/// Declare the pointer adapter and owning view only when the selected loan requires them.
fn declare_lending_argument(
    declaration: &mut FrameDeclaration,
    (argument, fact): (&CallableArgumentFacts, Option<usize>),
    carrier: &PlanType,
    expected: PlanType,
    span: &SourceSpan,
    operations: &mut OperationClosure,
) -> Result<(), String> {
    let (mode, signature) = match expected {
        PlanType::ClosureRef(signature) => (CallableArgumentMode::Shared, signature),
        PlanType::ExclusiveClosure(signature) => (CallableArgumentMode::Exclusive, signature),
        PlanType::LendingClosure(signature) => (CallableArgumentMode::Lending, signature),
        _ => return Ok(()),
    };
    let pointer = crate::closures::callable_copy_type(carrier);
    if mode == CallableArgumentMode::Shared && !pointer {
        return Ok(());
    }
    if !(pointer
        || matches!(
            carrier,
            PlanType::Closure(_)
                | PlanType::ClosureRef(_)
                | PlanType::ExclusiveClosure(_)
                | PlanType::BorrowingClosure(_)
                | PlanType::BorrowingClosureRef(_)
                | PlanType::LendingClosure(_)
                | PlanType::ExclusiveClosureRef(_)
                | PlanType::LendingClosureRef(_)
        ))
        || callable_signature(carrier)? != signature
    {
        return Ok(());
    }
    let site = argument_site(argument);
    if pointer {
        declare_pointer_argument(declaration, (argument, fact), &signature, span, operations)?;
    }
    // A shared parameter lends the existing environment or the pointer's new forwarding owner directly.
    if mode == CallableArgumentMode::Shared {
        return Ok(());
    }
    let carrier = if pointer {
        PlanType::Closure(signature.clone())
    } else {
        carrier.clone()
    };
    let view = CallableView::declare(carrier, &signature)?;
    let borrowed = BorrowedArgumentFrame::declare(
        declaration.native_owner(),
        &site,
        view.carrier().clone(),
        &signature,
        span,
        mode,
    )?;
    declaration.helpers.extend([
        LiftedDeclaration::BorrowedArgument(borrowed.evaluator),
        LiftedDeclaration::Constructor(borrowed.constructor),
    ]);
    Ok(())
}

/// Issue both native forwarding helpers once and close their exact checked call operand.
fn declare_pointer_argument(
    declaration: &mut FrameDeclaration,
    (argument, fact): (&CallableArgumentFacts, Option<usize>),
    signature: &[PlanType],
    span: &SourceSpan,
    operations: &mut OperationClosure,
) -> Result<(), String> {
    let site = argument_site(argument);
    let frame = PointerCallableFrame::declare(declaration.native_owner(), &site, signature, false, span)?;
    let first = declaration.helpers.len();
    declaration.helpers.extend(frame.into_declarations());
    operations.forward_pointer(fact, argument, first)
}

/// Identify the checked argument at the same lexical site as native argument preparation.
fn argument_site(argument: &CallableArgumentFacts) -> String {
    format!(
        "{}{}",
        HelperSite::closure_suffix(&argument.branches, argument.statement),
        HelperSite::Input(argument.slot).suffix(),
    )
}

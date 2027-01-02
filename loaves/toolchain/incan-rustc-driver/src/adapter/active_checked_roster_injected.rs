//! Exact injected environment metadata; each immutable boundary copy owns only selected declaration facts.

use crate::closures::CaptureTransfer;
use crate::native_requirements::{InjectedBody, LiftedClosure};
use incan_mir_plan_native::SourceSpan;
use incan_mir_plan_native::shape_authority::{ShapeAuthority, ShapeAuthorityBuilder};
use incan_mir_plan_native::{capture_native_shape_callee, restore_native_shape_callee, restore_native_source_span};
use std::collections::BTreeMap;

/// Capture each named environment once; names and ABI metadata must outlive the borrowed compilation owner.
pub(super) fn capture_map(
    values: &BTreeMap<String, InjectedBody>,
    shapes: &mut ShapeAuthorityBuilder,
) -> Result<Vec<(String, internal_models::NativeRosterInjected)>, String> {
    values
        .iter()
        .map(|(name, value)| Ok((name.clone(), capture(value, shapes)?)))
        .collect()
}

/// Restore unique named environment owners without dropping a duplicated declaration.
pub(super) fn restore_map(
    values: Vec<(String, internal_models::NativeRosterInjected)>,
    shapes: &ShapeAuthority,
) -> Result<BTreeMap<String, InjectedBody>, String> {
    let mut result = BTreeMap::new();
    for (name, value) in values {
        if result.insert(name, restore(value, shapes)?).is_some() {
            return Err("native roster repeats an injected body; prepare the request again".into());
        }
    }
    Ok(result)
}

/// Keep each generator/open-call fact and closure ABI under its declared field identity.
fn capture(
    value: &InjectedBody,
    shapes: &mut ShapeAuthorityBuilder,
) -> Result<internal_models::NativeRosterInjected, String> {
    let InjectedBody {
        generator,
        closure,
        shared,
        open_callees,
    } = value;
    Ok(internal_models::NativeRosterInjected {
        generator: generator
            .as_ref()
            .map(|callee| capture_native_shape_callee(callee, shapes))
            .transpose()?,
        closure: closure.as_ref().map(capture_closure).transpose()?,
        shared: *shared,
        open_callees: open_callees
            .iter()
            .map(|callee| capture_native_shape_callee(callee, shapes))
            .collect::<Result<_, _>>()?,
    })
}

/// Move each admitted obligation into the existing injected-body owner, without running body use discovery.
fn restore(value: internal_models::NativeRosterInjected, shapes: &ShapeAuthority) -> Result<InjectedBody, String> {
    Ok(InjectedBody {
        generator: value
            .generator
            .map(|callee| restore_native_shape_callee(callee, shapes))
            .transpose()?,
        closure: value.closure.map(restore_closure).transpose()?,
        shared: value.shared,
        open_callees: value
            .open_callees
            .into_iter()
            .map(|callee| restore_native_shape_callee(callee, shapes))
            .collect::<Result<_, _>>()?,
    })
}

/// Copy only the selected environment ABI; authored positions stay outside ambient native-coordinate projection.
fn capture_closure(value: &LiftedClosure) -> Result<internal_models::NativeRosterClosure, String> {
    let LiftedClosure {
        evaluator,
        arity,
        consumes,
        exclusive,
        has_exclusive_capture,
        transfers,
        span: SourceSpan { file, line, column },
    } = value;
    Ok(internal_models::NativeRosterClosure {
        evaluator: evaluator.clone(),
        arity: *arity,
        consumes: *consumes,
        exclusive: *exclusive,
        has_exclusive_capture: *has_exclusive_capture,
        transfers: transfers
            .iter()
            .map(|transfer| match transfer {
                CaptureTransfer::Move => internal_models::NativeRosterTransfer::Move,
                CaptureTransfer::Reborrow => internal_models::NativeRosterTransfer::Reborrow,
                CaptureTransfer::BorrowOwned => internal_models::NativeRosterTransfer::BorrowOwned,
                CaptureTransfer::BorrowSharedOwner => internal_models::NativeRosterTransfer::BorrowSharedOwner,
                CaptureTransfer::Clone => internal_models::NativeRosterTransfer::Clone,
                CaptureTransfer::Copy => internal_models::NativeRosterTransfer::Copy,
            })
            .collect(),
        span: (file.to_string(), *line, *column),
    })
}

/// Restore exact callback transfer modes and authored positions, without inferring capture ownership again.
fn restore_closure(value: internal_models::NativeRosterClosure) -> Result<LiftedClosure, String> {
    Ok(LiftedClosure {
        evaluator: value.evaluator,
        arity: value.arity,
        consumes: value.consumes,
        exclusive: value.exclusive,
        has_exclusive_capture: value.has_exclusive_capture,
        transfers: value
            .transfers
            .into_iter()
            .map(|transfer| match transfer {
                internal_models::NativeRosterTransfer::Move => CaptureTransfer::Move,
                internal_models::NativeRosterTransfer::Reborrow => CaptureTransfer::Reborrow,
                internal_models::NativeRosterTransfer::BorrowOwned => CaptureTransfer::BorrowOwned,
                internal_models::NativeRosterTransfer::BorrowSharedOwner => CaptureTransfer::BorrowSharedOwner,
                internal_models::NativeRosterTransfer::Clone => CaptureTransfer::Clone,
                internal_models::NativeRosterTransfer::Copy => CaptureTransfer::Copy,
            })
            .collect(),
        span: restore_native_source_span(internal_models::NativeSourceSpan {
            file: value.span.0,
            line: value.span.1,
            column: value.span.2,
        })?,
    })
}

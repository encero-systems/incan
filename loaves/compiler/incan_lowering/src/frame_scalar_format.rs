//! Close positioned direct display without transporting the executable operand.

use incan_mir_plan_native::operation_recipe::OperandAccess;
use incan_mir_plan_native::{EnumDeclaration, SourceSpan};
use internal_models_native::namespace_nominal_records::RuntimeCallFacts;
use internal_models_native::namespace_operation_sites::{OperationAddress, OperationFactKind};

use super::{FrameDependencies, FrameSelection, ScalarFormatter};
use crate::frame_runtime::{CLONE_TEXT, CONCAT_TEXT, FrameRuntimeCall};

impl FrameSelection<'_> {
    /// Use the original runtime inventory position to distinguish ordinary effects from a formatted input.
    pub(super) fn declare_positioned_runtime(
        &self,
        position: usize,
        call: &RuntimeCallFacts,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies<'_>,
    ) -> Result<(), String> {
        let address = dependencies
            .operations
            .fact_address(Some((OperationFactKind::Runtime, position)), None);
        if address.is_some() {
            declare_runtime_format(&call.path, address, span, dependencies)
        } else {
            self.declare_recorded_runtime(call, intrinsics, span, &mut dependencies.externals)
        }
    }
}

/// Retain the already selected facade in both its native signature inventory and the operation effect pool.
pub(super) fn declare_runtime_format(
    path: &str,
    address: Option<OperationAddress>,
    span: &SourceSpan,
    dependencies: &mut FrameDependencies<'_>,
) -> Result<(), String> {
    let (declaration, access) = match path {
        CONCAT_TEXT => (FrameRuntimeCall::ConcatText.declare(span), OperandAccess::Copy),
        CLONE_TEXT => (FrameRuntimeCall::CloneText.declare(span), OperandAccess::Shared),
        _ => {
            let formatter = ScalarFormatter::for_path(path).ok_or("checked display has no runtime signature")?;
            (formatter.declare(span), OperandAccess::Materialize)
        }
    };
    if let Some(address) = address {
        dependencies
            .operations
            .runtime_formatter(address, &declaration, access)?;
    }
    dependencies.externals.push(declaration);
    Ok(())
}

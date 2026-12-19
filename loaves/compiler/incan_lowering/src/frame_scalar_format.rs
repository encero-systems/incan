//! Close positioned scalar display without transporting the operand or choosing its formatter again.

use incan_mir_plan_native::{EnumDeclaration, SourceSpan};
use internal_models_native::namespace_nominal_records::RuntimeCallFacts;
use internal_models_native::namespace_operation_sites::{OperationAddress, OperationFactKind};

use super::{FrameDependencies, FrameSelection, ScalarFormatter};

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
            declare_scalar_format(&call.path, address, span, dependencies)
        } else {
            self.declare_recorded_runtime(call, intrinsics, span, &mut dependencies.externals)
        }
    }
}

/// Retain the already selected facade in both its native signature inventory and the operation effect pool.
pub(super) fn declare_scalar_format(
    path: &str,
    address: Option<OperationAddress>,
    span: &SourceSpan,
    dependencies: &mut FrameDependencies<'_>,
) -> Result<(), String> {
    let formatter = ScalarFormatter::for_path(path).ok_or("checked scalar formatting has no runtime signature")?;
    let declaration = formatter.declare(span);
    if let Some(address) = address {
        dependencies.operations.scalar_formatter(address, &declaration)?;
    }
    dependencies.externals.push(declaration);
    Ok(())
}

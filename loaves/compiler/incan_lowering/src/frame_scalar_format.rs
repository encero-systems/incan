//! Close positioned direct display without transporting the executable operand.

use incan_mir_plan_native::operation_recipe::OperandAccess;
use incan_mir_plan_native::{EnumDeclaration, SourceSpan};
use internal_models_native::namespace_nominal_records::RuntimeCallFacts;
use internal_models_native::namespace_operation_sites::{OperationAddress, OperationFactKind};

use super::{FrameDependencies, FrameSelection, ScalarFormatter};
use crate::frame_runtime::{CLONE_TEXT, CLONE_TEXT_SLICE, FrameRuntimeCall};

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
        match (address, call.local) {
            (Some(address), Some(local)) => {
                self.declare_json_writer(&call.path, Some(local), address, intrinsics, span, dependencies)
            }
            (Some(address), None) if crate::json_builtins::is_literal_writer(&call.path) => {
                self.declare_json_writer(&call.path, None, address, intrinsics, span, dependencies)
            }
            (Some(_), None) => declare_positioned_facade(&call.path, address, span, dependencies),
            (None, _) => self.declare_recorded_runtime(call, intrinsics, span, &mut dependencies.externals),
        }
    }

    /// Close the JSON writer a `json_stringify` call names at its primary input: a stored operand's writer from its
    /// closed storage, or a literal's fixed writer, called with the one written operand.
    pub(super) fn declare_json_writer(
        &self,
        path: &str,
        local: Option<usize>,
        address: OperationAddress,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies<'_>,
    ) -> Result<(), String> {
        let declaration = match local {
            Some(local) => crate::frame_typed_runtime::declare(self, path, local, intrinsics, span)?,
            None => crate::json_builtins::literal_json_declaration(path, span),
        }
        .ok_or("checked JSON operand has no native writer")?;
        let access = match declaration.parameters.as_slice() {
            [parameter] if crate::json_builtins::lends_operand(parameter) => OperandAccess::Shared,
            [_] => OperandAccess::Copy,
            _ => return Err("checked JSON writer does not take one operand".into()),
        };
        dependencies.operations.declared_call(address, &declaration, access);
        dependencies.externals.push(declaration);
        Ok(())
    }
}

/// Retain the already selected facade in both its native signature inventory and the operation effect pool. A
/// positioned call facade closes a declared call; a display facade closes its formatter.
pub(super) fn declare_positioned_facade(
    path: &str,
    address: Option<OperationAddress>,
    span: &SourceSpan,
    dependencies: &mut FrameDependencies<'_>,
) -> Result<(), String> {
    if let Some(call) = FrameRuntimeCall::positioned_call(path) {
        let declaration = call.declare(span);
        if let Some(address) = address {
            dependencies
                .operations
                .declared_call(address, &declaration, OperandAccess::Materialize);
        }
        dependencies.externals.push(declaration);
        return Ok(());
    }
    let (declaration, access) = match path {
        CLONE_TEXT_SLICE => (FrameRuntimeCall::CloneTextSlice.declare(span), OperandAccess::Copy),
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

//! Materialize one admitted checked owner when rustc requests its executable.

use std::sync::{Arc, Mutex};

use incan_lowering::{NamespaceBodyDemand, PreparedOrdinaryFrames};
use incan_mir_plan_native::{FunctionSlot, PositionedFunction, fold_native_product};

use super::NativeBodySource;
use crate::native_declarations::DeclarationInputs;

/// Each checked frame keeps its executable unopened until its native definition claims it.
pub(super) struct CheckedBodyProvider {
    pub(super) pending: Mutex<PreparedOrdinaryFrames>,
    pub(super) source_enums: i64,
}

impl CheckedBodyProvider {
    /// Bind the checked frame roster to the enum positions admitted by native declaration preparation.
    pub(super) fn new(pending: PreparedOrdinaryFrames, source_enums: i64) -> Self {
        Self {
            pending: Mutex::new(pending),
            source_enums,
        }
    }
}

impl NativeBodySource for CheckedBodyProvider {
    /// Fingerprint the selected checked authority without opening its executable.
    fn checked_input(&self, position: usize) -> Result<Option<String>, String> {
        self.pending.lock().map_err(|why| why.to_string())?.body_input(position)
    }

    /// Consume the selected owner, release checked storage, and verify its native declaration requirements.
    fn claim(&self, position: usize, declarations: &DeclarationInputs<'_>) -> Result<Arc<PositionedFunction>, String> {
        let (mut function, mut externals, instances, helpers) = self
            .pending
            .lock()
            .map_err(|why| why.to_string())?
            .lower(
                position,
                NamespaceBodyDemand::OrdinaryFrame {
                    page_miss: "native MIR demand",
                },
            )
            .map_err(String::from)?;
        if !instances.is_empty() {
            return Err("checked body selected a native instance outside its declared roster".into());
        }
        if !helpers.is_empty() {
            return Err("checked body produced a helper outside its declared roster".into());
        }
        fold_native_product(&mut function, &mut externals, self.source_enums)?;
        for used in &externals {
            if !declarations.externals_for(&used.path).any(|declared| {
                declared.parameters == used.parameters
                    && declared.return_type == used.return_type
                    && declared.type_arguments == used.type_arguments
            }) {
                return Err(format!(
                    "checked body selected an undeclared native dependency `{}`",
                    used.path
                ));
            }
        }
        Ok(FunctionSlot::from(function).share_body())
    }
}

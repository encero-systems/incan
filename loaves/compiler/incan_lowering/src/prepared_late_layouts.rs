//! Give a unit the layouts that only the instances of a stored closure name.

use std::sync::Arc;

use super::PreparedLowering;
use crate::decls::{LayoutFacts, lower_model_declarations};
use crate::nominal_instances::retain_frame_nominals;
use crate::program_context::retain_nominal_tables;
use crate::type_parameters::{Instance, instantiate_declaration};
use crate::unions::extend_unions;

impl PreparedLowering {
    /// Retain each layout that `request`'s frame names and the unit doesn't hold yet, and say whether it added one.
    ///
    /// A unit closes the layouts its checked frames name before the first of them lowers. Whether a call gives its
    /// closure away is only known once that call is lowered. A Rust adapter in the called frame then holds the closure
    /// as an owned callable, so `std::iter::FlatMap` over it is a type that no checked frame named.
    pub(super) fn retain_late_layouts(&mut self, request: &Instance) -> Result<bool, String> {
        if request.owned_callable_slots.is_empty() {
            return Ok(false);
        }
        let frame = instantiate_declaration(&request.body, &request.arguments, &request.owned_callable_slots)?;
        let added = retain_frame_nominals(
            &self.template_constructors,
            &self.context,
            &self.source_context,
            &frame,
            &mut self.nominal_instances,
        )?;
        if added.is_empty() {
            return Ok(false);
        }
        let context = Arc::make_mut(&mut self.context);
        context.nominal_declarations.extend(added);
        let known = self.unions.len();
        extend_unions(&mut self.unions, context);
        Arc::make_mut(&mut self.program.union_types).extend(self.unions[known..].iter().cloned());
        retain_nominal_tables(&mut self.program, context)?;
        Ok(true)
    }

    /// Whether the unit holds a layout that its models don't declare yet.
    pub(super) fn awaits_models(&self) -> bool {
        self.inventories.models.len() != self.context.nominal_declarations.len()
    }

    /// Declare the models of the layouts that instances added, in the positions their products name.
    pub(super) fn declare_late_models(&mut self, file: &str, kind: &str) -> Result<(), String> {
        if !self.awaits_models() {
            return Ok(());
        }
        let facts = LayoutFacts::from_module(&self.context, &self.program.constructors, &self.unions)?;
        let models = lower_model_declarations(
            &self.program.constructors,
            &self.context,
            file,
            &mut self.intrinsics,
            &self.nominal_instances,
            kind == "library",
            self.inventories.models.len(),
            &facts,
        )?;
        self.inventories.models.extend(models);
        Ok(())
    }
}

#[cfg(test)]
#[path = "tests/late_layouts.rs"]
mod tests;

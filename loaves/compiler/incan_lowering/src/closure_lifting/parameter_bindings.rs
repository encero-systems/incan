//! Bind lifted closure call slots to the recorder's source locals.

use incan_mir_plan_native::{
    Place, PlanType, Projection, RvalueKind, SourceSpan, assign as plan_assign, place as plan_place,
};
use incan_semantics_core::body_ir::{BodyIrModule, CallableParam, CallableParamDefault};
use incan_semantics_core::{IncanCallableParamKind, IncanInputAccess};

use crate::closures::packed_input;
use crate::frame::{Builder, read_place};
use crate::lists::parameter_storage_type;
use crate::partial_callables::{bind_defaulted_parameter, bind_presence_parameter};
use crate::plan_indices::{plan_index, table_position};

use super::bind_closure_input;

/// Bind closure parameters after captures, preserving rest packs and reading supplied flags before defaulted inputs.
/// An inferred scalar parameter copies its value through a shared loan that the checked callable supplies.
pub(super) fn bind_closure_parameters(
    module: &BodyIrModule,
    lifted: &mut Builder,
    parameters: &[CallableParam],
    arguments: &[PlanType],
    start: usize,
    count: i64,
    argument_presence: bool,
    span: &SourceSpan,
) -> Result<(), String> {
    let mut position = start;
    for parameter in parameters {
        let destination = i64::from(parameter.local.0) + 1 + count;
        if let CallableParamDefault::Required = parameter.default {
            let declared = lifted.locals[table_position(destination)].ty.clone();
            // A closure checked against a callable type whose input is `mut` takes that input as the borrow too.
            let mutable = parameter.mutable || parameter_storage_type(&declared, true) == arguments[position];
            let mut storage = parameter_storage_type(&declared, mutable);
            if parameter.kind != IncanCallableParamKind::Normal
                || parameter.native_owned
                || parameter.input_access != IncanInputAccess::Inferred
            {
                storage = packed_input(
                    declared,
                    parameter.kind,
                    parameter.mutable,
                    parameter.native_owned,
                    parameter.input_access,
                )?;
            }
            let argument = plan_index(position) + 1;
            let supplied = &arguments[position];
            if parameter.kind == IncanCallableParamKind::Normal
                && parameter.input_access == IncanInputAccess::Inferred
                && !parameter.mutable
                && parameter.ty.abi_v0_facts().ownership.is_trivially_copy()
                && matches!(supplied, PlanType::ScalarRef(elements) if elements.as_slice() == std::slice::from_ref(&storage))
            {
                let source = Place {
                    local: argument,
                    projection: Projection::Deref(storage),
                    span: span.clone(),
                };
                lifted.emit(plan_assign(
                    plan_place(destination, span),
                    RvalueKind::Use(read_place(source, false, span)),
                    span,
                ));
            } else {
                bind_closure_input(lifted, destination, argument, supplied, &storage, span)?;
            }
            position += 1;
        } else if argument_presence {
            let argument = plan_index(position) + 1;
            bind_presence_parameter(
                module,
                lifted,
                parameter,
                destination,
                argument,
                &arguments[position],
                span,
            )?;
            position += 1;
        } else {
            // The supplied flag comes first, then the value it describes.
            let value_type = arguments[position + 1].clone();
            let flag_slot = plan_index(position) + 1;
            bind_defaulted_parameter(module, lifted, parameter, destination, flag_slot, value_type, span)?;
            position += 2;
        }
    }
    Ok(())
}

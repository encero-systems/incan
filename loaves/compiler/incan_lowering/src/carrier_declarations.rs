//! Native declarations that carrier reads and payloads share.

use incan_mir_plan_native::{
    Carrier, EnumDeclaration, ExternalFunction, PlanType, SourceSpan, carrier_position, is_carrier_index,
};

use crate::plan_indices::table_position;

/// Declare the native unwrap failure for the payload types its message names.
pub(crate) fn unwrap_failure_declaration(
    name: &str,
    type_arguments: Vec<PlanType>,
    span: &SourceSpan,
) -> ExternalFunction {
    ExternalFunction {
        loan_contract: Default::default(),
        path: format!("incan_native_runtime::{name}"),
        parameters: type_arguments.clone(),
        type_arguments,
        return_type: PlanType::Unit,
        span: span.clone(),
    }
}

/// Declare the standard carrier display routine, which takes a shared enum loan.
pub(crate) fn carrier_display_declaration(owner: i64, name: &str, span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        loan_contract: Default::default(),
        path: "incan_native_runtime::format_carrier".into(),
        type_arguments: vec![PlanType::Enum(owner, name.to_owned())],
        parameters: vec![PlanType::EnumRef(owner, name.to_owned())],
        return_type: PlanType::String,
        span: span.clone(),
    }
}

/// Borrow the declared union whose runtime tag owns the materialized member.
pub(crate) fn declared_union<'a>(target: &PlanType, intrinsics: &'a [EnumDeclaration]) -> Option<&'a EnumDeclaration> {
    let owner = match target {
        PlanType::Enum(owner, _) | PlanType::EnumRef(owner, _) if is_carrier_index(*owner) => *owner,
        _ => return None,
    };
    intrinsics
        .get(table_position(carrier_position(owner)))
        .filter(|carrier| carrier.carrier == Carrier::Declared)
}

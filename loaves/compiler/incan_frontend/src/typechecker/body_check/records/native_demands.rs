//! Body-owned demands that module assembly still consumes when an executable frame is selected.

use super::{Fields, NodeBindingError, Positions, Program, Span, TypeChecker, artifact_admission, read_type};
use crate::symbols::ResolvedType;
use crate::typechecker::type_info::{RustCheckedLayout, RustInteropArtifacts};
use incan_lang::interop::RustItemKind;
use internal_models_native::{CheckedNativeCallback, CheckedNativeLayout, NativeLayoutKind};
use std::collections::HashMap;

/// Publish each distinct native owner once in canonical order, beside the record's positional families.
pub(super) fn project(demands: &HashMap<String, NativeLayoutKind>) -> Vec<CheckedNativeLayout> {
    let mut result = demands
        .iter()
        .map(|(owner, &kind)| CheckedNativeLayout {
            owner: owner.clone(),
            kind,
        })
        .collect::<Vec<_>>();
    result.sort_unstable_by(|left, right| left.owner.cmp(&right.owner));
    result
}

/// Publish native callback slots as typed bounded integers, independently of the legacy positional artifact rows.
pub(super) fn project_callbacks(
    values: &HashMap<String, Vec<(usize, usize)>>,
) -> Result<Vec<CheckedNativeCallback>, NodeBindingError> {
    let mut result = values
        .iter()
        .map(|(owner, slots)| {
            let slots = slots
                .iter()
                .map(|&(parameter, argument)| {
                    Ok((
                        u32::try_from(parameter).map_err(|_| NodeBindingError::MissingNode)?,
                        u32::try_from(argument).map_err(|_| NodeBindingError::MissingNode)?,
                    ))
                })
                .collect::<Result<_, NodeBindingError>>()?;
            Ok(CheckedNativeCallback {
                owner: owner.clone(),
                slots,
            })
        })
        .collect::<Result<Vec<_>, NodeBindingError>>()?;
    result.sort_unstable_by(|left, right| left.owner.cmp(&right.owner));
    Ok(result)
}

/// Restore module-level native requirements for a complete checked owner. Both graph and scalar replay use this
/// boundary, so callback ABI slots and native layouts cannot disappear independently of the executable frame.
pub(super) fn restore_artifacts(
    checker: &TypeChecker,
    fields: &Fields,
    rust: &mut RustInteropArtifacts,
) -> Result<(), NodeBindingError> {
    restore_layouts(checker, &fields.native_layouts, rust)?;
    for demand in &fields.native_callbacks {
        let slots = demand
            .slots
            .iter()
            .map(|&(parameter, argument)| {
                Ok((
                    usize::try_from(parameter).map_err(|_| NodeBindingError::MissingNode)?,
                    usize::try_from(argument).map_err(|_| NodeBindingError::MissingNode)?,
                ))
            })
            .collect::<Result<_, NodeBindingError>>()?;
        if rust
            .native_callable_parameters
            .insert(demand.owner.clone(), slots)
            .is_some()
        {
            return Err(NodeBindingError::MissingNode);
        }
    }
    Ok(())
}

/// Recreate only the storage this owner requested, using fresh checking's admitted-metadata projectors. Existing
/// module layouts are shared; a complete struct can upgrade an opaque Copy carrier, and never the reverse.
fn restore_layouts(
    checker: &TypeChecker,
    demands: &[CheckedNativeLayout],
    rust: &mut RustInteropArtifacts,
) -> Result<(), NodeBindingError> {
    for demand in demands {
        let existing = rust
            .checked_layouts
            .get(&demand.owner)
            .or_else(|| checker.type_info.rust.checked_layouts.get(&demand.owner));
        let satisfied = match demand.kind {
            NativeLayoutKind::OpaqueCopy => existing.is_some(),
            NativeLayoutKind::Struct => existing.is_some_and(|layout| !layout.fields.is_empty()),
            NativeLayoutKind::Enum => {
                rust.checked_enums.contains_key(&demand.owner)
                    || checker.type_info.rust.checked_enums.contains_key(&demand.owner)
            }
        };
        if satisfied {
            rust.layout_demands.insert(demand.owner.clone(), demand.kind);
            continue;
        }
        let metadata = checker
            .rust_item_metadata_for_complete_type(&demand.owner)
            .ok_or(NodeBindingError::MissingNode)?;
        let RustItemKind::Type(info) = &metadata.kind else {
            return Err(NodeBindingError::MissingNode);
        };
        match demand.kind {
            NativeLayoutKind::Struct => {
                if !info.variants.is_empty() {
                    return Err(NodeBindingError::MissingNode);
                }
                if let Some(layout) = checker.rust_layout_from_metadata(&demand.owner, info, existing) {
                    rust.checked_layouts.insert(demand.owner.clone(), layout);
                }
            }
            NativeLayoutKind::OpaqueCopy => {
                if !info.variants.is_empty() {
                    return Err(NodeBindingError::MissingNode);
                }
                if existing.is_none() {
                    rust.checked_layouts.insert(
                        demand.owner.clone(),
                        RustCheckedLayout {
                            field_public: Vec::new(),
                            is_copy: true,
                            type_parameters: info.type_params.clone(),
                            fields: Vec::new(),
                            field_identities: Vec::new(),
                        },
                    );
                }
            }
            NativeLayoutKind::Enum => {
                if !checker.type_info.rust.checked_enums.contains_key(&demand.owner) {
                    let layout = checker
                        .checked_rust_enum_layout(&demand.owner, info)
                        .ok_or(NodeBindingError::MissingNode)?;
                    rust.checked_enums.insert(demand.owner.clone(), layout);
                }
            }
        }
        rust.layout_demands.insert(demand.owner.clone(), demand.kind);
    }
    Ok(())
}

/// Restore the module's dependencies of a scalar executable product without rebuilding its expression facts. All
/// selected Rust call sources use the ordinary codecs, including implicit conversions and iteration calls. Decode
/// into owned scratch first so a refused row cannot publish a partial callable or constructor catalog.
pub(super) fn restore(
    checker: &mut TypeChecker,
    program: &Program,
    owner: Span,
    fields: &Fields,
) -> Result<(), NodeBindingError> {
    let mut rust = RustInteropArtifacts::default();
    let mut native = HashMap::new();
    let mut module = HashMap::new();
    let mut expressions = HashMap::new();
    let mut inferred = HashMap::new();
    {
        let mut positions = None;
        for row in &fields.rows {
            let [family, node, selector, values @ ..] = row.as_slice() else {
                continue;
            };
            let rust_call = family == "artifact-rust"
                && matches!(
                    selector.as_str(),
                    "checked_calls"
                        | "argument_adjustments"
                        | "element_adjustments"
                        | "field_adjustments"
                        | "iteration_hooks"
                );
            let constructor = family == "artifact-call"
                && matches!(
                    selector.as_str(),
                    "body_ir_native_constructor_bindings" | "body_ir_module_constructor_bindings"
                );
            let expression = family == "type" && matches!(selector.as_str(), "expr" | "vocabulary-expr");
            let inferred_result = family == "artifact-call" && selector == "inferred_call_result_types";
            if !rust_call && !constructor && !expression && !inferred_result {
                continue;
            }
            let positions = match &positions {
                Some(found) => found,
                None => positions.insert(Positions::new(checker, program, owner, false)?),
            };
            if rust_call {
                super::rust_artifacts_generated::restore(positions, &mut rust, row)?;
                continue;
            }
            let span = positions.span(node)?;
            let mut values = values.iter();
            match selector.as_str() {
                "body_ir_native_constructor_bindings" => {
                    artifact_admission::restore_body_ir_native_constructor_bindings(
                        positions,
                        &mut native,
                        span,
                        &mut values,
                    )?
                }
                "body_ir_module_constructor_bindings" => {
                    artifact_admission::restore_body_ir_module_constructor_bindings(
                        positions,
                        &mut module,
                        span,
                        &mut values,
                    )?
                }
                _ => {
                    let target = if expression { &mut expressions } else { &mut inferred };
                    if target.insert(span, read_type(&mut values)?).is_some() {
                        return Err(NodeBindingError::MissingNode);
                    }
                }
            }
            if values.next().is_some() {
                return Err(NodeBindingError::InvalidField("trailing native demand fields".into()));
            }
        }
    }
    restore_artifacts(checker, fields, &mut rust)?;
    checker.restore_field_metadata_carrier(expressions.values().filter_map(|ty| {
        let ResolvedType::FrozenList(inner) = ty else {
            return None;
        };
        let ResolvedType::Named(name) = inner.as_ref() else {
            return None;
        };
        Some(name.as_str())
    }));
    super::super::append_rust(&mut checker.type_info.rust, rust);
    checker
        .type_info
        .calls
        .body_ir_native_constructor_bindings
        .extend(native);
    checker
        .type_info
        .calls
        .body_ir_module_constructor_bindings
        .extend(module);
    checker.type_info.expressions.expr_types.extend(expressions);
    checker.type_info.calls.inferred_call_result_types.extend(inferred);
    Ok(())
}

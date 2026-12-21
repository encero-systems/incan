//! The copy a guarded field copier takes of one field of a model static, selected once when the copier is declared.
//!
//! Declaration preparation keeps the selection in the copier's header and lends the header to the owning frame, and
//! executable lowering builds the copier's body from that header, so the copy and the native call it makes exist once.

use incan_lang::lang::derives::DeriveId;
use incan_mir_plan_native::{CalleeKind, ExternalFunction, PlanType, SourceSpan};

use crate::collections::{collection_arguments, collection_name, collection_reference};
use crate::decls::has_derive;
use crate::lists::list_element;
use crate::static_guards::{DeclaredFieldCopy, FieldCopy};
use crate::static_storage::snapshot_owns;

/// Test the source enum's Clone capability before selecting its exact native operation.
pub(crate) fn enum_field_clone_supported(
    enums: &[incan_semantics_core::body_ir::EnumDeclaration],
    result: &PlanType,
) -> bool {
    let PlanType::Enum(index, _) = result else { return true };
    !usize::try_from(*index)
        .ok()
        .and_then(|slot| enums.get(slot))
        .is_some_and(|declaration| {
            declaration.native_item.is_empty() && !has_derive(&declaration.derives, DeriveId::Clone)
        })
}

/// Select how a field of type `result` is copied under the guard, and the native declaration the copy calls; None for
/// a carrier this route does not copy. Intrinsic carriers use the native Clone of their concrete payload layout.
pub(crate) fn declare_field_copy(
    result: &PlanType,
    enum_clone_supported: bool,
    span: &SourceSpan,
) -> Result<Option<DeclaredFieldCopy>, String> {
    if !snapshot_owns(result) {
        return Ok(Some(DeclaredFieldCopy {
            copy: FieldCopy::Copy,
            declaration: None,
        }));
    }
    let clone = "core::clone::Clone::clone";
    let (reference, declaration) = match result {
        PlanType::String => (
            PlanType::StringRef,
            external(
                "incan_native_runtime::clone_text",
                Vec::new(),
                PlanType::StringRef,
                result,
                span,
            ),
        ),
        PlanType::Enum(index, name) => {
            if !enum_clone_supported {
                return Ok(None);
            }
            let reference = PlanType::EnumRef(*index, name.clone());
            let declaration = external(clone, vec![result.clone()], reference.clone(), result, span);
            (reference, declaration)
        }
        PlanType::Tuple(elements) => {
            let reference = PlanType::TupleRef(elements.clone());
            let declaration = external(clone, vec![result.clone()], reference.clone(), result, span);
            (reference, declaration)
        }
        PlanType::Model(index, name) => {
            return Ok(Some(DeclaredFieldCopy {
                copy: FieldCopy::Clone {
                    reference: PlanType::ModelRef(*index, name.clone()),
                    callee: CalleeKind::CloneModel(*index, name.clone()),
                },
                declaration: None,
            }));
        }
        PlanType::List(leaf, depth) => {
            let reference = PlanType::ListRef(leaf.clone(), *depth);
            let element = list_element(leaf, *depth);
            let path = "incan_native_runtime::clone_list";
            (
                reference.clone(),
                external(path, vec![element], reference, result, span),
            )
        }
        PlanType::Dict(..) | PlanType::Set(..) => {
            let reference = collection_reference(result, false);
            let path = format!("incan_native_runtime::{}", collection_name(result, "clone")?);
            let declaration = external(&path, collection_arguments(result), reference.clone(), result, span);
            (reference, declaration)
        }
        _ => return Ok(None),
    };
    Ok(Some(DeclaredFieldCopy {
        copy: FieldCopy::Clone {
            reference,
            callee: crate::frame::declared_callee(&declaration),
        },
        declaration: Some(declaration),
    }))
}

/// The one native clone a field copy calls, taking the field's loan.
fn external(
    path: &str,
    type_arguments: Vec<PlanType>,
    reference: PlanType,
    result: &PlanType,
    span: &SourceSpan,
) -> ExternalFunction {
    ExternalFunction {
        path: path.into(),
        type_arguments,
        parameters: vec![reference],
        return_type: result.clone(),
        span: span.clone(),
    }
}

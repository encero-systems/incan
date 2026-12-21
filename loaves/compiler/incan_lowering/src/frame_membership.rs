//! Close membership and any preceding vector view from one admitted receiver.

use incan_mir_plan_native::{ExternalFunction, PlanType, SourceSpan};

use crate::collections::{collection_arguments, collection_declaration, collection_reference, is_collection};
use crate::frame_runtime::FrameRuntimeCall;
use crate::list_methods::list_contains_declaration;
use crate::lists::list_element;
use crate::operand_borrows::list_slice_declaration;
use crate::slice_inputs::{slice_element, viewed_list_shape};

/// One membership target and the optional conversion of a vector loan to its slice.
pub(crate) struct MembershipAbi {
    /// External signature used for the predicate itself.
    pub(crate) contains: ExternalFunction,
    /// Present when the checked receiver needs a vector-to-slice conversion.
    pub(crate) view: Option<ExternalFunction>,
}

/// Resolve one checked container and declare any literal needle preparation at the same address.
pub(crate) fn declare(
    receiver: &PlanType,
    literal: bool,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<Option<MembershipAbi>, String> {
    if is_collection(receiver) {
        let key = collection_arguments(receiver)
            .into_iter()
            .next()
            .ok_or("checked hash membership has no key type")?;
        if literal && key == PlanType::String {
            externals.push(FrameRuntimeCall::CloneTextSlice.declare(span));
        }
        let contains = collection_declaration(
            receiver,
            "contains",
            vec![collection_reference(receiver, false), key],
            PlanType::Bool,
            span,
        )?;
        return Ok(Some(MembershipAbi { contains, view: None }));
    }
    let Some((leaf, depth)) = viewed_list_shape(receiver) else {
        return Ok(None);
    };
    let element = list_element(&leaf, depth);
    if literal && element == PlanType::String {
        externals.push(FrameRuntimeCall::CloneTextSlice.declare(span));
    }
    let view = if slice_element(receiver).is_none() {
        Some(list_slice_declaration(
            PlanType::ListRef(leaf, depth),
            std::slice::from_ref(&element),
            false,
            span,
        )?)
    } else {
        None
    };
    Ok(Some(MembershipAbi {
        contains: list_contains_declaration(element, span)?,
        view,
    }))
}

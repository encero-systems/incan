//! Take a consumed collection input owned (RFC 129 duckborrowing). A plain list, set or dictionary input is owned
//! frame storage in Body IR, like any other non-Copy input: its last read transfers it and scope exit drops it. The
//! settlement lends the input when no path consumes it. An input that some path consumes (stores, returns or moves into
//! an owned slot) keeps its by-value storage, and the native signature then takes the argument owned: a caller that
//! passes a temporary or a value at its last use moves it, and a caller that still needs its value supplies the copy
//! the callee used to make. A frame whose passing is fixed by something other than its own body keeps the caller's
//! collection reference.

use std::collections::HashSet;

use incan_lang::lang::types::collections::CollectionTypeId;
use incan_semantics_core::{IncanCallableParamKind, IncanInputAccess};

use super::closure_reads::FrameClosures;
use super::{Candidate, FieldTypes, FixedFrames, IncanType, Signatures, bir, consumed_reads};

/// Whether `parameter` is a plain collection input a frame may own: an immutable, required, ordinary list, set or
/// dictionary slot whose access is left to inference and that carries no native owned ABI of its own.
pub(in crate::body_ir) fn plain_collection_input(parameter: &bir::CallableParam) -> bool {
    parameter.input_access == IncanInputAccess::Inferred
        && parameter.kind == IncanCallableParamKind::Normal
        && matches!(parameter.default, bir::CallableParamDefault::Required)
        && !parameter.mutable
        && !parameter.native_owned
        && matches!(
            parameter.ty.collection(),
            Some((
                CollectionTypeId::List | CollectionTypeId::Set | CollectionTypeId::Dict,
                _
            ))
        )
}

/// Give every consumed plain collection input that the settlement did not lend an owned native signature. Only frames
/// whose own body decides their passing take part: generic frames do, since their collection inputs keep this ABI in
/// every instantiation, and async frames do, whose future then owns what the frame consumes; generator frames, trait
/// slots and defaults, authored standard comparisons, partial targets, decorated declarations and natively attributed
/// frames do not, and there a transfer of lent storage still copies at that operation. Each participating frame's
/// transfers are collected once.
pub(super) fn retain_owned_inputs(
    modules: &mut [bir::BodyIrModule],
    fixed: &[FixedFrames],
    signatures: &Signatures,
    field_types: &FieldTypes,
    selected: &HashSet<incan_semantics_core::CanonicalSymbolId>,
    restored: &[bool],
    closures: &FrameClosures,
    lent: &HashSet<Candidate>,
) {
    for (module_index, module) in modules.iter_mut().enumerate() {
        if restored.get(module_index) == Some(&true) {
            continue;
        }
        let Some(fixed) = fixed.get(module_index) else {
            continue;
        };
        for (body_index, body) in module.bodies.iter_mut().enumerate() {
            if crate::body_ir::body_is_selected(body, selected) || !fixed.owns_inputs(body) {
                continue;
            }
            let owned = body
                .params
                .iter()
                .enumerate()
                .filter(|&(index, parameter)| {
                    plain_collection_input(parameter)
                        && !lent.contains(&(module_index, body_index, index))
                        && !result_may_borrow(body, parameter)
                })
                .map(|(index, parameter)| (index, parameter.local))
                .collect::<Vec<_>>();
            if owned.is_empty() {
                continue;
            }
            let locals = owned.iter().map(|&(_, local)| local).collect::<Vec<_>>();
            let consumed = consumed_reads::consumed_inputs(
                &body.block.stmts,
                &body.locals,
                signatures,
                field_types,
                lent,
                closures.of(module_index, body_index),
                &locals,
            );
            for (index, local) in owned {
                if consumed.contains(&local) {
                    body.params[index].native_owned = true;
                }
            }
        }
    }
}

/// Whether the frame's result may borrow from `parameter`: a returned view names it, or the result holds a reference,
/// which the native frame ties to its reference inputs. Such an input keeps the caller's collection.
fn result_may_borrow(body: &bir::Body, parameter: &bir::CallableParam) -> bool {
    body.returned_view
        .as_ref()
        .and_then(|view| body.params.get(view.slot))
        .is_some_and(|source| source.local == parameter.local)
        || holds_reference(&body.return_type)
}

/// Whether `ty` holds a shared or exclusive reference, directly or inside a type argument or tuple element.
pub(super) fn holds_reference(ty: &IncanType) -> bool {
    match ty {
        IncanType::Ref(_) | IncanType::RefMut(_) => true,
        IncanType::Generic { args, .. } => args.iter().any(holds_reference),
        IncanType::Tuple(elements) => elements.iter().any(holds_reference),
        _ => false,
    }
}

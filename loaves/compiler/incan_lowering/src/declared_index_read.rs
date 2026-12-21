//! Read a copied scalar through its checked vector or slice index declaration.

use incan_mir_plan_native::operation_recipe::{OperandAccess, OperandSource, OperationRoute};
use incan_mir_plan_native::{ListLeaf, Operand, Place, PlanType, SourceSpan, place};
use incan_semantics_core::body_ir::{OwnershipFact, Place as SourcePlace, PlaceElem};

use crate::checked_values::scalar_operand;
use crate::explicit_arguments::reference_contract;
use crate::frame::{Builder, dereferenced_place, place_type, read_place, temporary, value_type};
use crate::helper_sites::HelperSite;
use crate::list_methods::collection_signature;
use crate::list_values::{list_borrow, owned_slice_element};
use crate::lists::list_shape;

/// Copy the scalar returned directly from a vector or through a shared slice loan.
pub(crate) fn copy(builder: &mut Builder, source: &SourcePlace, span: &SourceSpan) -> Result<Option<Operand>, String> {
    let Some((result, referent)) = selected_index(builder, source, OwnershipFact::Copy, span)? else {
        return Ok(None);
    };
    let result = if let Some(element) = referent {
        let referent = dereferenced_place(&result, element, span)?;
        owned_slice_element(builder, referent, span)?
    } else {
        result
    };
    Ok(Some(read_place(result, false, span)))
}

/// Lend the exact slice element selected for a checked local alias.
pub(crate) fn lend(builder: &mut Builder, source: &SourcePlace, span: &SourceSpan) -> Result<Option<Place>, String> {
    let Some((result, referent)) = selected_index(builder, source, OwnershipFact::Borrow, span)? else {
        return Ok(None);
    };
    let element = referent.ok_or("checked slice index did not return its shared element")?;
    dereferenced_place(&result, element, span).map(Some)
}

/// Require the original indexed value and signed-index ABI before evaluating the key or borrowing its receiver.
fn selected_index(
    builder: &mut Builder,
    source: &SourcePlace,
    access: OwnershipFact,
    span: &SourceSpan,
) -> Result<Option<(Place, Option<PlanType>)>, String> {
    let (Some(local), [PlaceElem::Index(key)]) = (source.local_id(), source.projection.as_slice()) else {
        return Ok(None);
    };
    let Some(input) = builder.index_input(local, access) else {
        return Ok(None);
    };
    let root = place(builder.plan_local(local), span);
    let storage = place_type(&builder.locals, &root);
    if !supported_storage(&storage) || access == OwnershipFact::Borrow && !matches!(storage, PlanType::SliceRef(_)) {
        return Ok(None);
    }
    let claim = builder.require_operation(input)?;
    let OperationRoute::Collection(selection) = &claim.recipe().route else {
        return Err("checked indexed value has an incompatible native recipe".into());
    };
    // A loop item or alias that changes in place holds the declared vector through a loan of it.
    let vector = list_shape(&storage);
    let holds_receiver = selection.receiver == storage || vector.is_some() && list_shape(&selection.receiver) == vector;
    if !holds_receiver || selection.hash_action.is_some() {
        return Err("checked indexed value changed its receiver storage".into());
    }
    let [receiver, input] = claim.recipe().operands.as_slice() else {
        return Err("checked indexed value changed its operand count".into());
    };
    if receiver.source != OperandSource::Receiver
        || receiver.access != OperandAccess::Shared
        || input.source != OperandSource::Written(0)
        || input.access != OperandAccess::Copy
    {
        return Err("checked indexed value changed its receiver loan or key access".into());
    }
    let (lent, declaration) = collection_signature(builder, &claim, 2, span)?;
    let (loan, element) = if lent {
        let (element, _) = reference_contract(&declaration.return_type)?;
        (storage, element)
    } else {
        let (PlanType::List(leaf, depth) | PlanType::ListRef(leaf, depth) | PlanType::ListMutRef(leaf, depth)) =
            storage
        else {
            return Err("checked indexed value is missing its vector carrier".into());
        };
        (PlanType::ListRef(leaf, depth), declaration.return_type.clone())
    };
    if declaration.parameters.as_slice() != [loan, PlanType::Int]
        || !crate::frame_sequence_reads::scalar_index_result(&element)
    {
        return Err("checked indexed value changed its signed-index ABI".into());
    }
    let index = builder.at_helper_site(HelperSite::Input(0), |builder| scalar_operand(builder, key, span))?;
    if value_type(builder, &index)? != PlanType::Int {
        return Err("checked indexed value has a non-integer key".into());
    }
    let receiver = if lent {
        read_place(root, false, span)
    } else {
        list_borrow(builder, root, false, span)?
    };
    let result = temporary(builder, declaration.return_type.clone(), span);
    builder
        .claim_declared(declaration, span)?
        .emit_result(builder, vec![receiver, index], result.clone(), span)?;
    Ok(Some((result, lent.then_some(element))))
}

/// Match the stored carriers for which declaration preparation issues one copied index.
fn supported_storage(storage: &PlanType) -> bool {
    match storage {
        PlanType::SliceRef(elements) => {
            matches!(elements.as_slice(), [element] if crate::frame_sequence_reads::scalar_index_result(element))
        }
        PlanType::List(leaf, 1) | PlanType::ListRef(leaf, 1) | PlanType::ListMutRef(leaf, 1) => {
            matches!(leaf, ListLeaf::Bool | ListLeaf::Float | ListLeaf::Int)
        }
        _ => false,
    }
}

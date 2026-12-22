//! Observe a checker-lent list selection while the original storage remains borrowed.

use incan_mir_plan_native::{PlanType, SourceSpan};
use incan_semantics_core::body_ir::{ArgumentElement, Operand, OwnershipFact, Place, PlaceElem};

use crate::builtins::list_declaration;
use crate::element_borrows::shared_element_place;
use crate::element_places::is_element_place;
use crate::frame::Builder;
use crate::list_iteration::list_root_place;
use crate::list_methods::call_destination;
use crate::list_values::sequence_slice_bounds;
use crate::sequence_builtins::source_operand_type;
use crate::slice_inputs::{require_viewed_list_shape, shared_list_view};
use crate::static_projections;

/// A checked immediate length call may lend a terminal list slice, returning only its scalar length. Bounds are
/// read once outside any static guard; the root storage is lent through the existing guarded projection ABI.
/// A value-producing slice without the Borrow fact retains its ordinary owned materialization.
pub(crate) fn lower_length(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<Place>,
    span: &SourceSpan,
) -> Result<bool, String> {
    let Some(Operand::Place(read)) = arguments.first().and_then(ArgumentElement::as_one) else {
        return Ok(false);
    };
    if read.fact != OwnershipFact::Borrow || !matches!(read.place.projection.last(), Some(PlaceElem::Slice { .. })) {
        return Ok(false);
    }
    let ty = source_operand_type(builder, &Operand::Place(read.clone()), span)?;
    let Ok((leaf, depth)) = require_viewed_list_shape(&ty, "not a list slice") else {
        return Ok(false);
    };
    let mut root = read.place.clone();
    let projection = root.projection.pop().ok_or("missing slice projection")?;
    let bounds = sequence_slice_bounds(builder, &projection, span)?;
    let element = crate::lists::list_element(&leaf, depth);
    let declaration = list_declaration(
        "length_list_slice",
        element.clone(),
        vec![
            PlanType::SliceRef(vec![element]),
            PlanType::Bool,
            PlanType::Int,
            PlanType::Bool,
            PlanType::Int,
            PlanType::Bool,
            PlanType::Int,
        ],
        PlanType::Int,
        span,
    );
    let output = call_destination(builder, destination, PlanType::Int, span)?;
    let inputs = [ArgumentElement::One(Operand::place(
        root.clone(),
        OwnershipFact::Borrow,
        false,
    ))];
    if let Some(list) = static_projections::observed_list(builder, &inputs)? {
        static_projections::observe_list(builder, &list, declaration, bounds, output, span)?;
    } else {
        let place = if is_element_place(builder, &root)? {
            shared_element_place(builder, &root, span)?.ok_or("list slice root has no shared storage")?
        } else {
            list_root_place(builder, &root, span)?
        };
        let (view, _) = shared_list_view(builder, place, span)?;
        let mut operands = vec![view];
        operands.extend(bounds);
        builder
            .claim_declared(declaration, span)?
            .emit_result(builder, operands, output, span)?;
    }
    Ok(true)
}

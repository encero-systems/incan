//! Immediate enumerate, zip and sorted views keep their source guards in the caller's ordinary owner ledger.

use incan_mir_plan_native::{ExternalFunction, Place, PlanType, SourceSpan, TupleElement};
use incan_semantics_core::IncanType;

use crate::frame::{Builder, temporary};
use crate::layout_types::shared_receiver_type;
use crate::lists::{list_element, list_shape};
use crate::slice_inputs::shared_list_view;
use crate::static_loop_loans::{LoopAdapter, LoopSource};
use crate::static_storage::static_carrier;

const ENUMERATED: &str = "incan_native_runtime::EnumeratedListView";
const ZIPPED: &str = "incan_native_runtime::ZippedListView";
const SORTED: &str = "incan_native_runtime::SortedListView";

/// Recognize a view without reconstructing the source operation from a method spelling.
pub(crate) fn is_view(ty: &PlanType) -> bool {
    matches!(ty, PlanType::Applied(path, _) if [ENUMERATED, ZIPPED, SORTED].contains(&path.as_str()))
}

/// Sorted order retains an owned pointer vector; enumeration and zip hold references alone.
pub(crate) fn owns_view(ty: &PlanType) -> bool {
    matches!(ty, PlanType::Applied(path, _) if path == SORTED)
}

/// The native item a view lends. Whole pairs carry references in their fields, rather than a reference to an owned
/// pair.
pub(crate) fn item(ty: &PlanType) -> Result<Option<PlanType>, String> {
    let PlanType::Applied(path, args) = ty else {
        return Ok(None);
    };
    let reference =
        |ty: &PlanType| crate::tuples::tuple_element(&shared_receiver_type(ty.clone())?, &IncanType::Unknown);
    Ok(match (path.as_str(), args.as_slice()) {
        (ENUMERATED, [element]) => Some(PlanType::Tuple(vec![TupleElement::Int, reference(element)?])),
        (ZIPPED, [left, right]) => Some(PlanType::Tuple(vec![reference(left)?, reference(right)?])),
        (SORTED, [element]) => Some(shared_receiver_type(element.clone())?),
        _ => None,
    })
}

/// Settle a read-only whole pair's layout from its admitted adapter before polling its first element.
pub(crate) fn pair_item(builder: &Builder, iterator: i64) -> Result<Option<PlanType>, String> {
    if let Some((leaf, depth)) =
        crate::generators::generator_shape(&builder.locals[crate::plan_indices::table_position(iterator)].ty)
    {
        let item = crate::generators::generator_element(&leaf, depth);
        if matches!(item, PlanType::Tuple(_)) {
            return Ok(Some(item));
        }
    }
    let Some(source) = builder.static_loop_candidates.get(&iterator) else {
        return Ok(None);
    };
    let root = source.place.global().ok_or("static adapter has no source cell")?;
    let left = static_carrier(builder, root)?;
    let element = |ty: &PlanType| {
        list_shape(ty)
            .map(|(leaf, depth)| list_element(&leaf, depth))
            .ok_or("static adapter requires a list")
    };
    let (path, args) = match &source.adapter {
        LoopAdapter::Enumerate => (ENUMERATED, vec![element(&left)?]),
        LoopAdapter::Zip(right) => {
            let right = static_carrier(builder, right.global().ok_or("static zip has no second cell")?)?;
            (ZIPPED, vec![element(&left)?, element(&right)?])
        }
        _ => return Ok(None),
    };
    item(&PlanType::Applied(path.into(), args))
}

/// Construct only an immediate view over the payloads of its already held source guards. Sorted pointers become one
/// owner released before those guards; no source element is copied during construction.
pub(crate) fn select(
    builder: &mut Builder,
    source: &LoopSource,
    left: Place,
    paired: Option<Place>,
    span: &SourceSpan,
) -> Result<Place, String> {
    let (left, element) = shared_list_view(builder, left, span)?;
    let mut args = vec![element.clone()];
    let mut parameters = vec![PlanType::SliceRef(vec![element])];
    let mut operands = vec![left];
    let (path, operation) = match &source.adapter {
        LoopAdapter::Enumerate => (ENUMERATED, "incan_native_runtime::enumerate_list_view"),
        LoopAdapter::Sorted => (SORTED, "incan_native_runtime::sorted_list_view"),
        LoopAdapter::Zip(_) => {
            let root = paired.ok_or("static zip lost its second guard")?;
            let (right, element) = shared_list_view(builder, root, span)?;
            args.push(element.clone());
            parameters.push(PlanType::SliceRef(vec![element]));
            operands.push(right);
            (ZIPPED, "incan_native_runtime::zip_list_view")
        }
        LoopAdapter::Plain | LoopAdapter::Values => {
            return Err("static adapter selection lost its checked operation".into());
        }
    };
    let result = PlanType::Applied(path.into(), args.clone());
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path: operation.into(),
        type_arguments: args,
        parameters,
        return_type: result.clone(),
        span: span.clone(),
    };
    let output = temporary(builder, result.clone(), span);
    builder
        .claim_declared(declaration, span)?
        .emit_unowned(builder, operands, output.clone(), span)?;
    if owns_view(&result) {
        builder.owned.push(output.local);
    }
    Ok(output)
}

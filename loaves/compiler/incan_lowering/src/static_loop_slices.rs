//! Borrow normalized strided selections for the lifetime of an admitted static loop guard.

use incan_mir_plan_native::{ExternalFunction, Operand, Place, PlanType, RvalueKind, SourceSpan, assign};
use incan_semantics_core::body_ir::{Place as SourcePlace, PlaceElem};

use crate::frame::{Builder, drop_owned, place_type, read_place, temporary};
use crate::layout_types::shared_receiver_type;
use crate::list_values::sequence_slice_bounds;
use crate::slice_inputs::shared_list_view;
use crate::static_storage::snapshot_owns;

const VIEW: &str = "incan_native_runtime::ListSlice";

/// Recognize the one lifetime-bearing view that this loop's guard keeps valid.
pub(crate) fn element(ty: &PlanType) -> Result<Option<PlanType>, String> {
    Ok(match ty {
        PlanType::Applied(path, args) if path == VIEW && args.len() == 1 => args.first().cloned(),
        ty if crate::static_loop_adapters::is_view(ty) => crate::static_loop_adapters::item(ty)?,
        _ => None,
    })
}

/// Normalize a terminal list slice once, keeping the already evaluated bounds and original guarded storage.
pub(crate) fn select(
    builder: &mut Builder,
    source: &SourcePlace,
    root: Place,
    span: &SourceSpan,
) -> Result<Place, String> {
    let [projection @ PlaceElem::Slice { .. }] = source.projection.as_slice() else {
        return Err("static loop loan requires a whole cell or terminal list slice".into());
    };
    let bounds = sequence_slice_bounds(builder, projection, span)?;
    let (view, element) = shared_list_view(builder, root, span)?;
    let parameters = std::iter::once(PlanType::SliceRef(vec![element.clone()]))
        .chain([
            PlanType::Bool,
            PlanType::Int,
            PlanType::Bool,
            PlanType::Int,
            PlanType::Bool,
            PlanType::Int,
        ])
        .collect();
    let result = PlanType::Applied(VIEW.into(), vec![element.clone()]);
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path: "incan_native_runtime::borrow_list_slice".into(),
        type_arguments: vec![element],
        parameters,
        return_type: result.clone(),
        span: span.clone(),
    };
    let output = temporary(builder, result, span);
    let inputs = std::iter::once(view).chain(bounds).collect();
    builder
        .claim_declared(declaration, span)?
        .emit_unowned(builder, inputs, output.clone(), span)?;
    Ok(output)
}

/// Lend the selection object itself to its native methods; it owns no payload and needs no drop.
fn receiver(builder: &mut Builder, view: &Place, span: &SourceSpan) -> (Operand, PlanType) {
    let reference = PlanType::ScalarRef(vec![place_type(&builder.locals, view)]);
    let local = temporary(builder, reference.clone(), span);
    builder.emit(assign(local.clone(), RvalueKind::Borrow(view.clone()), span));
    (read_place(local, false, span), reference)
}

/// Read the retained selection's constant-time normalized length without cloning an element.
pub(crate) fn length(builder: &mut Builder, view: &Place, target: Place, span: &SourceSpan) -> Result<(), String> {
    let ty = place_type(&builder.locals, view);
    let PlanType::Applied(path, args) = ty else {
        return Err("static loop lost its view".into());
    };
    let (operand, reference) = receiver(builder, view, span);
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path: format!("{path}::len"),
        type_arguments: args,
        parameters: vec![reference],
        return_type: PlanType::Int,
        span: span.clone(),
    };
    builder
        .claim_declared(declaration, span)?
        .emit_unowned(builder, vec![operand], target, span)
}

/// Lend the selected element when its checked item slot is shared; owning uses still copy only that element.
pub(crate) fn bind(
    builder: &mut Builder,
    view: &Place,
    target: Place,
    position: Operand,
    span: &SourceSpan,
) -> Result<(), String> {
    let ty = place_type(&builder.locals, view);
    let PlanType::Applied(path, args) = &ty else {
        return Err("static loop lost its view".into());
    };
    let result = if path == VIEW {
        shared_receiver_type(args.first().cloned().ok_or("static slice has no element")?)?
    } else {
        crate::static_loop_adapters::item(&ty)?.ok_or("static adapter has no element")?
    };
    let (operand, reference) = receiver(builder, view, span);
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path: format!("{path}::get"),
        type_arguments: args.clone(),
        parameters: vec![reference, PlanType::Int],
        return_type: result.clone(),
        span: span.clone(),
    };
    let selected = temporary(builder, result, span);
    builder.claim_declared(declaration, span)?.emit_unowned(
        builder,
        vec![operand, position],
        selected.clone(),
        span,
    )?;
    drop_owned(builder, target.local, span);
    let expected = place_type(&builder.locals, &target);
    let value =
        crate::carrier_operands::boundary_plan_operand(builder, read_place(selected, false, span), &expected, span)?;
    let owns = if matches!(expected, PlanType::Tuple(_)) {
        crate::tuples::tuple_has_owners(&expected)
    } else {
        crate::explicit_arguments::reference_contract(&expected).is_err() && snapshot_owns(&expected)
    };
    let rvalue = RvalueKind::Use(value);
    crate::frame::track_rvalue_moves(builder, &rvalue);
    builder.emit(assign(target.clone(), rvalue, span));
    if owns {
        builder.owned.push(target.local);
    }
    Ok(())
}

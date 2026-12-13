//! Materialize checked native array-to-slice borrows through the canonical core view traits.

use incan_mir_plan_native::{
    CalleeKind, ExternalFunction, Operand, Place, PlanType, Projection, RvalueKind, SourceSpan, assign as plan_assign,
};
use incan_semantics_core::body_ir::OwnershipFact;

use crate::frame::{Builder, place_type, read_place, temporary, terminate_call};

/// Borrow only an exact checked array element carrier, retaining exclusive authority for mutable views.
pub fn borrow_array_slice(
    builder: &mut Builder,
    source: &Place,
    elements: &[PlanType],
    mutable: bool,
    fact: &OwnershipFact,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    let mut owner = source.clone();
    let mut already_shared = false;
    let (items, count) = match place_type(&builder.locals, source) {
        PlanType::NativeArray(items, count) => (items, count),
        PlanType::NativeArrayRef(items, count) => {
            if mutable {
                return Err("unsupported Body IR mutable slice through a shared array reference".into());
            }
            already_shared = true;
            (items, count)
        }
        PlanType::NativeArrayMutRef(items, count) => {
            owner = Place {
                local: source.local,
                projection: Projection::Deref(PlanType::NativeArray(items.clone(), count)),
                span: span.clone(),
            };
            (items, count)
        }
        _ => return Ok(None),
    };
    if items != elements {
        return Err("unsupported Body IR native array slice element mismatch".into());
    }
    if mutable && *fact != OwnershipFact::MutBorrow {
        return Err("unsupported Body IR native array slice without exclusive authority".into());
    }
    let declaration = array_slice_declaration(&items, count, mutable, span);
    let operation = if mutable {
        RvalueKind::MutBorrow(owner)
    } else {
        RvalueKind::Borrow(owner)
    };
    let mut reference = read_place(source.clone(), false, span);
    if !already_shared {
        let borrowed = temporary(builder, declaration.parameters[0].clone(), span);
        builder.emit(plan_assign(borrowed.clone(), operation, span));
        reference = read_place(borrowed, mutable, span);
    }
    let output = temporary(builder, declaration.return_type.clone(), span);
    let callee = CalleeKind::Instantiated(declaration.path.clone(), declaration.type_arguments.clone());
    builder.externals.push(declaration);
    terminate_call(builder, callee, vec![reference], output.clone(), span);
    Ok(Some(read_place(output, mutable, span)))
}

/// Declare the exact native array view after element layout and exclusive authority have been checked.
pub(crate) fn array_slice_declaration(
    items: &[PlanType],
    count: i64,
    mutable: bool,
    span: &SourceSpan,
) -> ExternalFunction {
    let (path, parameter, result) = if mutable {
        (
            "core::convert::AsMut::as_mut",
            PlanType::NativeArrayMutRef(items.to_vec(), count),
            PlanType::SliceMutRef(items.to_vec()),
        )
    } else {
        (
            "core::convert::AsRef::as_ref",
            PlanType::NativeArrayRef(items.to_vec(), count),
            PlanType::SliceRef(items.to_vec()),
        )
    };
    ExternalFunction {
        path: path.to_owned(),
        type_arguments: vec![
            PlanType::NativeArray(items.to_vec(), count),
            PlanType::NativeSlice(items.to_vec()),
        ],
        parameters: vec![parameter],
        return_type: result,
        span: span.clone(),
    }
}

//! Lower a checked source trait field through the adopter's native storage accessor.

use incan_mir_plan_native::{OpenTraitField, Place, PlanType, Projection, RvalueKind, SourceSpan, assign, place};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{Place as SourcePlace, PlaceElem};

use crate::calls::instantiated_external_call;
use crate::explicit_arguments::reference_contract;
use crate::frame::{Builder, dereferenced_place, read_place, temporary};
use crate::layout_types::{mutable_receiver_type, shared_receiver_type};
use crate::models::field_path;
use crate::open_trait_calls::native_type;
use crate::plan_indices::table_position;

/// Use a required field only when the checked projection reaches a registered slot on the default's Self.
pub(crate) fn project(
    builder: &mut Builder,
    source: &SourcePlace,
    mutable: bool,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    let constructors = builder.constructors();
    if constructors.open_trait_fields.is_empty() {
        return Ok(None);
    }
    let projections = source.projection.as_slice();
    let prefix = usize::from(matches!(projections.first(), Some(PlaceElem::Deref)));
    let Some(PlaceElem::Field {
        canonical: Some(identity),
        ..
    }) = projections.get(prefix)
    else {
        return Ok(None);
    };
    let Some(field) = constructors.open_trait_fields.get(identity).cloned() else {
        return Ok(None);
    };
    let receiver = source.local_id().ok_or("open required field has no local Self")?;
    let index = builder.plan_local(receiver);
    let storage = &builder.locals[table_position(index)].ty;
    let (owner, exclusive) = reference_contract(storage)?;
    if constructors.open_self.as_ref() != Some(&owner) || (mutable && !exclusive) {
        return Err("open required field needs the default's checked Self access".into());
    }
    let arguments = std::iter::once(Ok(owner.clone()))
        .chain(
            field
                .binders
                .iter()
                .map(|name| native_type(builder, &IncanType::TypeVar(name.clone()))),
        )
        .collect::<Result<Vec<_>, _>>()?;
    let ty = native_type(builder, &field.ty)?;
    let reference = if mutable {
        mutable_receiver_type
    } else {
        shared_receiver_type
    };
    let input = reference(owner.clone())?;
    let output = reference(ty.clone())?;
    let source = place(index, span);
    let receiver = if *storage == input && !exclusive {
        read_place(source, false, span)
    } else {
        let referent = dereferenced_place(&source, owner, span)?;
        let loan = temporary(builder, input.clone(), span);
        let value = if mutable {
            RvalueKind::MutBorrow(referent)
        } else {
            RvalueKind::Borrow(referent)
        };
        builder.emit(assign(loan.clone(), value, span));
        read_place(loan, mutable, span)
    };
    let result = temporary(builder, output.clone(), span);
    let accessor = OpenTraitField::accessor(&field.name, mutable);
    let path = format!("{}::{accessor}", field.trait_path);
    instantiated_external_call(
        builder,
        &path,
        arguments,
        vec![input],
        output,
        vec![receiver],
        result.clone(),
        span,
    )?;
    let remaining = &projections[prefix + 1..];
    if remaining.is_empty() {
        return dereferenced_place(&result, ty, span).map(Some);
    }
    let fields = field_path(builder.tables(), ty, remaining, remaining.len())?;
    Ok(Some(Place {
        projection: Projection::DerefFields(fields),
        ..result
    }))
}

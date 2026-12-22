//! Exclusive references for inferred `mut` parameters and the storage that their arguments lend.

use incan_mir_plan_native::{
    Operand, OperandKind, Place, PlanType, Projection, RvalueKind, SourceSpan, assign as plan_assign,
};
use incan_semantics_core::IncanInputAccess;
use incan_semantics_core::body_ir::{Operand as SourceOperand, OwnershipFact};

use crate::carrier_operands::element_operand;
use crate::checked_values::{clone_nominal_operand, scalar_place};
use crate::element_borrows::indexed_reference_operand;
use crate::element_places::is_element_place;
use crate::frame::{Builder, place_type, read_place, retain_invocation_loan, temporary, value_type};
use crate::lists::parameter_storage_type;
use crate::options::clone_tuple_operand;
use crate::plan_indices::table_position;
use crate::text_plan::clone_text;
use crate::tuples::is_tuple_type;

/// Borrow the checked argument as an exclusive reference of type `reference`.
///
/// A checked place is borrowed in place or copied according to its ownership fact. Indexed exclusive loans use the
/// same checked collection accessors as explicit inputs. An indexed value read or literal acquires independent
/// storage of the parameter's referent type through the ordinary checked conversion and lends it for the invocation.
pub fn mutable_argument(
    builder: &mut Builder,
    value: &SourceOperand,
    reference: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let referent = exclusive_referent(reference).ok_or("invalid Body IR mutable parameter reference")?;
    let source = match value {
        SourceOperand::Place(read) if is_element_place(builder, &read.place)? => {
            if read.fact == OwnershipFact::MutBorrow {
                return indexed_reference_operand(builder, read, reference, IncanInputAccess::Exclusive, span);
            }
            temporary_argument(builder, value, referent, span)?
        }
        SourceOperand::Place(read) => argument_source(builder, read, &referent, span)?,
        SourceOperand::Constant(_) => temporary_argument(builder, value, referent, span)?,
    };
    let exclusive = temporary(builder, reference.clone(), span);
    let owner = source.local;
    builder.emit(plan_assign(exclusive.clone(), RvalueKind::MutBorrow(source), span));
    let loan = read_place(exclusive, true, span);
    if matches!(value, SourceOperand::Constant(_)) && builder.owned.contains(&owner) {
        retain_invocation_loan(builder, owner, &loan);
    }
    Ok(loan)
}

/// Give a non-place argument the same coerced storage a binding of the referent type would acquire.
/// An owned carrier already materialized by the conversion lends that slot directly.
fn temporary_argument(
    builder: &mut Builder,
    value: &SourceOperand,
    referent: PlanType,
    span: &SourceSpan,
) -> Result<Place, String> {
    let value = element_operand(builder, value, &referent, span)?;
    if value_type(builder, &value)? != referent {
        return Err("invalid Body IR mutable argument materialization".into());
    }
    if let OperandKind::Move(owner) = value.kind {
        return Ok(owner);
    }
    let storage = temporary(builder, referent, span);
    builder.emit(plan_assign(storage.clone(), RvalueKind::Use(value), span));
    Ok(storage)
}

/// Return the referent of an exclusive reference held by a parameter or an enum payload.
pub fn exclusive_referent(reference: &PlanType) -> Option<PlanType> {
    Some(match reference {
        PlanType::StringMutRef => PlanType::String,
        PlanType::ModelMutRef(owner, name) => PlanType::Model(*owner, name.clone()),
        PlanType::EnumMutRef(owner, name) => PlanType::Enum(*owner, name.clone()),
        PlanType::TupleMutRef(elements) => PlanType::Tuple(elements.clone()),
        PlanType::ListMutRef(leaf, depth) => PlanType::List(leaf.clone(), *depth),
        PlanType::SetMutRef(leaf) => PlanType::Set(leaf.clone()),
        PlanType::DictMutRef(key, value) => PlanType::Dict(key.clone(), value.clone()),
        PlanType::GeneratorMutRef(leaf, depth) => PlanType::Generator(leaf.clone(), *depth),
        PlanType::NativeArrayMutRef(elements, length) => PlanType::NativeArray(elements.clone(), *length),
        PlanType::SliceMutRef(elements) => PlanType::NativeSlice(elements.clone()),
        PlanType::ScalarMutRef(elements) if elements.len() == 1 => elements[0].clone(),
        _ => return None,
    })
}

/// Select the value to borrow: the argument itself when the caller hands it over, otherwise an owned copy.
fn argument_source(
    builder: &mut Builder,
    read: &incan_semantics_core::body_ir::PlaceOperand,
    ty: &PlanType,
    span: &SourceSpan,
) -> Result<Place, String> {
    if read.place.global().is_some() {
        return Err("unsupported Body IR mutable argument from a static".into());
    }
    let place = scalar_place(builder, &read.place, span)?;
    // A `mut` parameter handed on to another one is reborrowed, so the changes still reach its own caller.
    let exclusive = parameter_storage_type(ty, true);
    if place.projection == Projection::Whole && builder.locals[table_position(place.local)].ty == exclusive {
        let handed_on = Place {
            local: place.local,
            projection: Projection::Deref(ty.clone()),
            span: span.clone(),
        };
        return checked_source(builder, handed_on, read.fact, span);
    }
    if place_type(&builder.locals, &place) != *ty {
        return Err("unsupported Body IR mutable argument of another type".into());
    }
    // A loop variable is a copy of its element or a view of it; legacy hands the callee a further copy.
    if builder.borrowed_items.contains(&place.local) || builder.in_place_items.contains(&place.local) {
        return copied_value(builder, place, span);
    }
    checked_source(builder, place, read.fact, span)
}

/// Borrow a value the checker hands over exclusively in place, and copy one it only reads.
fn checked_source(
    builder: &mut Builder,
    place: Place,
    fact: OwnershipFact,
    span: &SourceSpan,
) -> Result<Place, String> {
    if let PlanType::ModelRef(..) = builder.locals[table_position(place.local)].ty {
        let site = format!(
            "{} frame local {} at {}:{}",
            builder.name, place.local, span.file, span.line
        );
        return Err(format!(
            "unsupported Body IR mutable argument through a shared receiver in {site} ({fact:?})"
        ));
    }
    match fact {
        OwnershipFact::MutBorrow | OwnershipFact::Move => Ok(place),
        OwnershipFact::Clone | OwnershipFact::Borrow => copied_value(builder, place, span),
        _ => Err("unsupported Body IR mutable argument ownership".into()),
    }
}

/// Clone text, a tuple, a model or an enum into a new owned temporary.
fn copied_value(builder: &mut Builder, place: Place, span: &SourceSpan) -> Result<Place, String> {
    let ty = place_type(&builder.locals, &place);
    if ty == PlanType::String {
        return clone_text(builder, place, span);
    }
    let copy = if is_tuple_type(&ty) {
        clone_tuple_operand(builder, place, span)?
    } else {
        clone_nominal_operand(builder, place, span)?
    };
    match copy.kind {
        OperandKind::Move(copy) => Ok(copy),
        _ => Err(if is_tuple_type(&ty) {
            "invalid Body IR cloned tuple argument".into()
        } else {
            "invalid Body IR cloned argument".into()
        }),
    }
}

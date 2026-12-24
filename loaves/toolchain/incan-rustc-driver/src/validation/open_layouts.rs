//! Validate generic field paths against the defining native layout and its checked substitution.

use crate::native_declarations::DeclarationInputs;
use crate::plan::{Function, GenericLayoutType, Operand, PlanType};
use incan_lang::interop::metadata::RustCollectionFamily;

use super::{Leaf, Numeric, PlanError, Scalar, enum_declaration, invalid, model, operand, scalar};

/// Authenticate an open constructor against the same defining struct and field substitutions used for projections.
pub(super) fn constructed(
    plan: &DeclarationInputs<'_>,
    function: &Function,
    path: &str,
    elements: &[Operand],
    destination: Scalar,
) -> Result<Scalar, PlanError> {
    let Scalar::Applied(item, arguments) = &destination else {
        return Err(invalid(function, "open construction requires an applied destination"));
    };
    let name = path
        .strip_prefix("crate::")
        .filter(|_| path == item)
        .ok_or_else(|| invalid(function, "open construction requires its defining native layout"))?;
    let layout = plan
        .generic_models
        .iter()
        .find(|layout| layout.name == name)
        .ok_or_else(|| invalid(function, "unknown constructed open model"))?;
    if layout.fields.len() != elements.len() || layout.parameters.len() != arguments.len() {
        return Err(invalid(
            function,
            "open constructor differs from its defining layout's arity",
        ));
    }
    for (field, element) in layout.fields.iter().zip(elements) {
        let ty = operand(plan, function, element)?;
        if !matches_type(plan, &field.ty, &ty, &layout.parameters, arguments) {
            return Err(invalid(
                function,
                &format!(
                    "open constructor field `{path}::{}` expects {:?} at {arguments:?}, received {ty:?}",
                    field.name, field.ty,
                ),
            ));
        }
    }
    Ok(destination)
}

/// Validate a field's physical position and exact substituted native type before constructing MIR.
pub(super) fn projected_field(
    plan: &DeclarationInputs<'_>,
    function: &Function,
    path: &str,
    arguments: &[Scalar],
    slot: i64,
    field_type: &PlanType,
) -> Result<Scalar, PlanError> {
    let name = path
        .strip_prefix("crate::")
        .ok_or_else(|| invalid(function, "an open field requires a defining native layout"))?;
    let layout = plan
        .generic_models
        .iter()
        .find(|layout| layout.name == name)
        .ok_or_else(|| invalid(function, "unknown open model layout"))?;
    let field = usize::try_from(slot)
        .ok()
        .and_then(|slot| layout.fields.get(slot))
        .ok_or_else(|| invalid(function, "unknown open model field"))?;
    let ty = scalar(field_type);
    if arguments.len() != layout.parameters.len() || !matches_type(plan, &field.ty, &ty, &layout.parameters, arguments)
    {
        return Err(invalid(
            function,
            "open field differs from its substituted defining layout",
        ));
    }
    Ok(ty)
}

/// Compare an applied field through the same collection and tuple carriers as the source signature.
fn matches_type(
    plan: &DeclarationInputs<'_>,
    layout: &GenericLayoutType,
    ty: &Scalar,
    names: &[String],
    arguments: &[Scalar],
) -> bool {
    match (layout, ty) {
        (GenericLayoutType::Parameter(name), _) => {
            names
                .iter()
                .position(|binder| binder == name)
                .and_then(|slot| arguments.get(slot))
                == Some(ty)
        }
        (GenericLayoutType::Concrete(concrete), _) => concrete_type(plan, concrete, ty),
        (GenericLayoutType::Applied(path, types), Scalar::Applied(actual, bound)) => {
            path == actual && matches_types(plan, types, bound, names, arguments)
        }
        (GenericLayoutType::Applied(path, types), Scalar::Enum(slot)) => {
            matching_enum(plan, path, types, *slot, names, arguments)
        }
        (GenericLayoutType::Applied(path, types), Scalar::Dict(key, value))
            if path == RustCollectionFamily::HashMap.canonical_path() =>
        {
            let [key_layout, value_layout] = types.as_slice() else {
                return false;
            };
            leaf_type(key).is_some_and(|ty| matches_type(plan, key_layout, &ty, names, arguments))
                && leaf_type(value).is_some_and(|ty| matches_type(plan, value_layout, &ty, names, arguments))
        }
        (GenericLayoutType::Applied(path, types), Scalar::Set(element))
            if path == RustCollectionFamily::HashSet.canonical_path() =>
        {
            let [layout] = types.as_slice() else { return false };
            leaf_type(element).is_some_and(|ty| matches_type(plan, layout, &ty, names, arguments))
        }
        (GenericLayoutType::Applied(path, types), Scalar::List(leaf, depth)) if path == "std::vec::Vec" => {
            let [element] = types.as_slice() else { return false };
            if *depth == 1 {
                leaf_type(leaf).is_some_and(|ty| matches_type(plan, element, &ty, names, arguments))
            } else {
                matches_type(plan, element, &Scalar::List(leaf.clone(), depth - 1), names, arguments)
            }
        }
        (GenericLayoutType::Tuple(types), Scalar::Tuple(elements))
        | (GenericLayoutType::FunctionPointer(types), Scalar::FunctionPointer(elements))
        | (GenericLayoutType::CallableView(types, false), Scalar::Closure(elements))
        | (GenericLayoutType::CallableView(types, true), Scalar::ExclusiveClosure(elements)) => {
            matches_types(plan, types, elements, names, arguments)
        }
        (GenericLayoutType::SharedReference(referent), Scalar::ScalarRef(elements)) => {
            matches!(elements.as_slice(), [ty] if matches_type(plan, referent, ty, names, arguments))
        }
        _ => false,
    }
}

/// A checked Option or Result stores the payload types in its carrier table, in Rust argument order.
fn matching_enum(
    plan: &DeclarationInputs<'_>,
    path: &str,
    types: &[GenericLayoutType],
    slot: i64,
    names: &[String],
    arguments: &[Scalar],
) -> bool {
    let Some(value) = enum_declaration(plan.enums, slot) else {
        return false;
    };
    if value.carrier == crate::plan::Carrier::Declared {
        return value.library_item == path
            && value.library_type_arguments.len() == types.len()
            && types
                .iter()
                .zip(&value.library_type_arguments)
                .all(|(layout, ty)| matches_type(plan, layout, &scalar(ty), names, arguments));
    }
    let (segments, payloads) = crate::declarations::standard_carrier(value);
    path == format!("std::{}", segments.join("::"))
        && payloads.len() == types.len()
        && types
            .iter()
            .zip(&payloads)
            .all(|(layout, ty)| matches_type(plan, layout, &scalar(ty), names, arguments))
}

/// Authenticate nominal fields by their emitted item. The template's slot belonged to its source inventory.
fn concrete_type(plan: &DeclarationInputs<'_>, expected: &PlanType, actual: &Scalar) -> bool {
    match (expected, actual) {
        (PlanType::Model(_, name), Scalar::Model(slot))
        | (PlanType::ModelRef(_, name), Scalar::ModelRef(slot))
        | (PlanType::ModelMutRef(_, name), Scalar::ModelMutRef(slot)) => {
            model(plan, *slot).is_some_and(|item| item.name == *name)
        }
        (PlanType::Enum(_, name), Scalar::Enum(slot))
        | (PlanType::EnumRef(_, name), Scalar::EnumRef(slot))
        | (PlanType::EnumMutRef(_, name), Scalar::EnumMutRef(slot)) => {
            enum_declaration(plan.enums, *slot).is_some_and(|item| item.name == *name)
        }
        _ => scalar(expected) == *actual,
    }
}

/// Check every argument of the physical layout in declaration order.
fn matches_types(
    plan: &DeclarationInputs<'_>,
    types: &[GenericLayoutType],
    values: &[Scalar],
    names: &[String],
    arguments: &[Scalar],
) -> bool {
    types.len() == values.len()
        && types
            .iter()
            .zip(values)
            .all(|(layout, ty)| matches_type(plan, layout, ty, names, arguments))
}

/// Name the type that one collection stores as `leaf`. Only a malformed nested carrier, without its elements, has none.
fn leaf_type(leaf: &Leaf) -> Option<Scalar> {
    Some(match leaf {
        Leaf::Parameter(slot, name) => Scalar::Parameter(*slot, name.clone()),
        Leaf::Applied(path, args) => Scalar::Applied(path.clone(), args.clone()),
        Leaf::Int => Scalar::Int,
        Leaf::Float => Scalar::Float,
        Leaf::Bool => Scalar::Bool,
        Leaf::Str => Scalar::String,
        Leaf::U8 => Scalar::U8,
        Leaf::USize => Scalar::USize,
        Leaf::Numeric(kind) => sized_type(*kind),
        Leaf::Unit => Scalar::Unit,
        Leaf::Never => Scalar::Never,
        Leaf::Decimal => Scalar::Decimal,
        Leaf::Model(owner) => Scalar::Model(*owner),
        Leaf::Enum(owner) => Scalar::Enum(*owner),
        Leaf::Tuple(elements) => Scalar::Tuple(elements.clone()),
        Leaf::FrozenStr => Scalar::FrozenStr,
        Leaf::FrozenBytes => Scalar::FrozenBytes,
        Leaf::FrozenCollection(name, elements) => Scalar::FrozenCollection(name.clone(), elements.clone()),
        Leaf::FunctionPointer(signature) => Scalar::FunctionPointer(signature.clone()),
        Leaf::Closure(signature) => Scalar::Closure(signature.clone()),
        Leaf::ExclusiveClosure(signature) => Scalar::ExclusiveClosure(signature.clone()),
        Leaf::TypeToken(represented) => Scalar::TypeToken(represented.clone()),
        Leaf::Reference(carrier) => carrier.first()?.clone(),
        Leaf::List(element, depth) => Scalar::List(element.first()?.clone(), *depth),
        Leaf::Set(element) => Scalar::Set(element.first()?.clone()),
        Leaf::Dict(entry) => Scalar::Dict(entry.first()?.clone(), entry.get(1)?.clone()),
    })
}

/// The scalar of an exact-width number.
fn sized_type(kind: Numeric) -> Scalar {
    match kind {
        Numeric::I8 => Scalar::I8,
        Numeric::I16 => Scalar::I16,
        Numeric::I32 => Scalar::I32,
        Numeric::I128 => Scalar::I128,
        Numeric::U8 => Scalar::U8,
        Numeric::U16 => Scalar::U16,
        Numeric::U32 => Scalar::U32,
        Numeric::U64 => Scalar::U64,
        Numeric::U128 => Scalar::U128,
        Numeric::F32 => Scalar::F32,
        Numeric::F64 => Scalar::F64,
        Numeric::ISize => Scalar::ISize,
        Numeric::USize => Scalar::USize,
    }
}

#[cfg(test)]
mod tests {
    use super::{Leaf, Scalar, leaf_type, scalar};
    use crate::plan::{ListLeaf, PlanType, SizedNumeric, TupleElement, list_leaf_type};

    /// Every element that a list, set or dictionary field can store names the type that the plan gives it.
    #[test]
    fn a_stored_element_has_the_type_of_its_plan_leaf() {
        let numbers = [
            SizedNumeric::I8,
            SizedNumeric::I16,
            SizedNumeric::I32,
            SizedNumeric::I128,
            SizedNumeric::U8,
            SizedNumeric::U16,
            SizedNumeric::U32,
            SizedNumeric::U64,
            SizedNumeric::U128,
            SizedNumeric::F32,
            SizedNumeric::F64,
            SizedNumeric::ISize,
            SizedNumeric::USize,
        ];
        let signature = || vec![PlanType::Int, PlanType::Unit];
        let elements = numbers.into_iter().map(ListLeaf::Numeric).chain([
            ListLeaf::Int,
            ListLeaf::Float,
            ListLeaf::Bool,
            ListLeaf::Str,
            ListLeaf::U8,
            ListLeaf::USize,
            ListLeaf::Unit,
            ListLeaf::Never,
            ListLeaf::Decimal,
            ListLeaf::FrozenStr,
            ListLeaf::FrozenBytes,
            ListLeaf::FrozenCollection(
                incan_lang::lang::types::collections::as_str(
                    incan_lang::lang::types::collections::CollectionTypeId::FrozenList,
                )
                .into(),
                vec![PlanType::Int],
            ),
            ListLeaf::Parameter(0, "T".into()),
            ListLeaf::Applied("crate::Entry".into(), vec![PlanType::Parameter(0, "T".into())]),
            ListLeaf::Model(1, "Row".into()),
            ListLeaf::Enum(2, "Shape".into()),
            ListLeaf::Tuple(vec![TupleElement::Int, TupleElement::Int]),
            ListLeaf::FunctionPointer(signature()),
            ListLeaf::Closure(signature()),
            ListLeaf::ExclusiveClosure(signature()),
            ListLeaf::TypeToken(vec![PlanType::Int]),
            ListLeaf::Reference(vec![PlanType::StringRef]),
            ListLeaf::List(vec![ListLeaf::Numeric(SizedNumeric::U128)], 1),
            ListLeaf::Set(vec![ListLeaf::Str]),
            ListLeaf::Dict(vec![ListLeaf::Str, ListLeaf::Int]),
        ]);
        for element in elements {
            assert_eq!(
                leaf_type(&Leaf::of(&element)),
                Some(scalar(&list_leaf_type(&element))),
                "{element:?}"
            );
        }
        assert_eq!(leaf_type(&Leaf::List(Vec::new(), 1)), None::<Scalar>);
    }
}

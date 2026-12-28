//! Lower the `sum` and `abs` builtins through one declaration selection per builtin, at the checked carrier.

use incan_mir_plan_native::{
    ExternalFunction, Operand, PlanType, Projection, RvalueKind, SourceSpan, assign as plan_assign, range_field_types,
};
use incan_semantics_core::body_ir::{ArgumentElement, Operand as SourceOperand, Place as SourcePlace};

use crate::collections::leaf_type;
use crate::frame::{Builder, read_place, temporary, value_type};
use crate::list_methods::{argument_place, argument_value, call_destination, shared_receiver_place};
use crate::list_values::{collection_read_storage, list_borrow};
use crate::numerics::{integer_carrier, numeric_carrier};
use crate::plan_indices::plan_index;
use crate::sequence_builtins::argument_type;

/// Lend a collection, consume a generator or range, or read a frozen handle or range value, then call its selected
/// sum entry.
///
/// The source is read once and never copied: a list, set or dictionary is borrowed, a generator is drained.
pub(crate) fn lower_sum(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 1 {
        return Err("unsupported Body IR builtin sum arity".into());
    }
    let source = match argument_type(builder, arguments, 0, span)? {
        PlanType::Generator(..) => read_place(argument_place(builder, arguments, 0, span)?, true, span),
        PlanType::RangeValue => return lower_range_sum(builder, arguments, destination, span),
        PlanType::FrozenCollection(..) | PlanType::FrozenCollectionRef(..) => match arguments[0].as_one() {
            Some(SourceOperand::Place(_)) => {
                let receiver = shared_receiver_place(builder, arguments, 0, span)?;
                read_place(collection_read_storage(builder, receiver, span)?, false, span)
            }
            _ => argument_value(builder, arguments, 0, span)?,
        },
        _ => {
            let receiver = shared_receiver_place(builder, arguments, 0, span)?;
            list_borrow(builder, receiver, false, span)?
        }
    };
    let declaration = sum_declaration(value_type(builder, &source)?, span)?;
    let output = call_destination(builder, destination, declaration.return_type.clone(), span)?;
    builder
        .claim_declared(declaration, span)?
        .emit(builder, vec![source], output, span)
}

/// Pass a range value's `start`, `end`, `step` and `inclusive` fields to the runtime as scalars: the range record is
/// a native tuple, and tuples do not cross a runtime function signature.
fn lower_range_sum(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let value = argument_value(builder, arguments, 0, span)?;
    let range = temporary(builder, PlanType::RangeValue, span);
    builder.emit(plan_assign(range.clone(), RvalueKind::Use(value), span));
    let fields = range_field_types()
        .into_iter()
        .enumerate()
        .map(|(slot, ty)| {
            let mut field = range.clone();
            field.projection = Projection::Field(plan_index(slot), ty);
            read_place(field, false, span)
        })
        .collect();
    let declaration = sum_declaration(PlanType::RangeValue, span)?;
    let output = call_destination(builder, destination, declaration.return_type.clone(), span)?;
    builder
        .claim_declared(declaration, span)?
        .emit(builder, fields, output, span)
}

/// Select the sum entry of the source container, naming its element and the total it accumulates.
///
/// A `bool` element totals as `int`; every numeric element totals at its own carrier. A range value is `int` only.
pub(crate) fn sum_declaration(source: PlanType, span: &SourceSpan) -> Result<ExternalFunction, String> {
    if source == PlanType::RangeValue {
        return Ok(ExternalFunction {
            loan_contract: Default::default(),
            path: "incan_native_runtime::sum_range".into(),
            type_arguments: Vec::new(),
            parameters: range_field_types(),
            return_type: PlanType::Int,
            span: span.clone(),
        });
    }
    let (entry, element, value) = match &source {
        PlanType::ListRef(leaf, 1) => ("sum_list", leaf_type(leaf), None),
        PlanType::SetRef(leaf) => ("sum_set", leaf_type(leaf), None),
        PlanType::DictRef(key, value) => ("sum_dict_keys", leaf_type(key), Some(leaf_type(value))),
        PlanType::Generator(leaf, 0) => ("sum_generator", leaf_type(leaf), None),
        PlanType::FrozenCollection(kind, elements) => match (kind.as_str(), elements.as_slice()) {
            ("FrozenList", [element]) => ("sum_frozen_list", element.clone(), None),
            ("FrozenSet", [element]) => ("sum_frozen_set", element.clone(), None),
            ("FrozenDict", [key, value]) => ("sum_frozen_dict_keys", key.clone(), Some(value.clone())),
            _ => return Err("unsupported Body IR builtin sum frozen collection".into()),
        },
        _ => return Err("unsupported Body IR builtin sum source".into()),
    };
    let total = match element {
        PlanType::Bool => PlanType::Int,
        ref numeric if numeric_carrier(numeric) => numeric.clone(),
        _ => return Err("unsupported Body IR builtin sum element".into()),
    };
    let mut type_arguments = vec![element];
    type_arguments.extend(value);
    type_arguments.push(total.clone());
    Ok(ExternalFunction {
        loan_contract: Default::default(),
        path: format!("incan_native_runtime::{entry}"),
        type_arguments,
        parameters: vec![source],
        return_type: total,
        span: span.clone(),
    })
}

/// Call the absolute value selected for the checked numeric operand, at that operand's carrier.
pub(crate) fn lower_absolute(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 1 {
        return Err("unsupported Body IR builtin abs arity".into());
    }
    let operand: Operand = argument_value(builder, arguments, 0, span)?;
    let ty = value_type(builder, &operand)?;
    if matches!(ty, PlanType::Parameter(..)) {
        return Err("open `abs` requires an explicit conversion or a declared trait for absolute value".into());
    }
    let declaration = absolute_declaration(ty, span)?;
    let output = call_destination(builder, destination, declaration.return_type.clone(), span)?;
    builder
        .claim_declared(declaration, span)?
        .emit(builder, vec![operand], output, span)
}

/// Select the native float member or the runtime's integer absolute value; the result keeps the operand's carrier.
pub(crate) fn absolute_declaration(operand: PlanType, span: &SourceSpan) -> Result<ExternalFunction, String> {
    let (path, type_arguments) = match &operand {
        PlanType::Float | PlanType::F64 => ("f64::abs", Vec::new()),
        PlanType::F32 => ("f32::abs", Vec::new()),
        integer if integer_carrier(integer) => ("incan_native_runtime::absolute_integer", vec![operand.clone()]),
        _ => return Err("unsupported Body IR builtin abs operand".into()),
    };
    Ok(ExternalFunction {
        loan_contract: Default::default(),
        path: path.into(),
        type_arguments,
        parameters: vec![operand.clone()],
        return_type: operand,
        span: span.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::{PlanType, absolute_declaration, range_field_types, sum_declaration};
    use incan_mir_plan_native::{ListLeaf, SizedNumeric};

    /// Every numeric element sums at its own carrier from every container, and `bool` totals as `int`.
    #[test]
    fn sum_selects_one_entry_per_container_at_the_element_carrier() -> Result<(), String> {
        let span = incan_mir_plan_native::source_span("numeric_builtins.incn", 1, 1);
        let leaves = [
            (ListLeaf::Int, PlanType::Int),
            (ListLeaf::Bool, PlanType::Int),
            (ListLeaf::Float, PlanType::Float),
            (ListLeaf::U8, PlanType::U8),
            (ListLeaf::Numeric(SizedNumeric::I16), PlanType::I16),
            (ListLeaf::Numeric(SizedNumeric::F32), PlanType::F32),
        ];
        for (leaf, total) in leaves {
            for (source, entry) in [
                (PlanType::ListRef(leaf.clone(), 1), "sum_list"),
                (PlanType::SetRef(leaf.clone()), "sum_set"),
                (PlanType::Generator(leaf.clone(), 0), "sum_generator"),
                (PlanType::DictRef(leaf.clone(), ListLeaf::Str), "sum_dict_keys"),
            ] {
                let selected = sum_declaration(source.clone(), &span)?;
                assert_eq!(selected.path, format!("incan_native_runtime::{entry}"));
                assert_eq!(selected.parameters, vec![source]);
                assert_eq!(selected.return_type, total);
                assert_eq!(selected.type_arguments.last(), Some(&total));
            }
        }
        assert_eq!(sum_declaration(PlanType::RangeValue, &span)?.return_type, PlanType::Int);
        assert_eq!(
            sum_declaration(PlanType::RangeValue, &span)?.parameters,
            range_field_types()
        );
        let frozen = PlanType::FrozenCollection("FrozenList".into(), vec![PlanType::U16]);
        assert_eq!(sum_declaration(frozen, &span)?.return_type, PlanType::U16);
        assert!(sum_declaration(PlanType::ListRef(ListLeaf::Str, 1), &span).is_err());
        assert!(sum_declaration(PlanType::ListRef(ListLeaf::Decimal, 1), &span).is_err());
        Ok(())
    }

    /// `abs` keeps every numeric operand's carrier: native float members and the runtime's checked integer entry.
    #[test]
    fn absolute_value_keeps_the_operand_carrier() -> Result<(), String> {
        let span = incan_mir_plan_native::source_span("numeric_builtins.incn", 1, 1);
        for (operand, path) in [
            (PlanType::Int, "incan_native_runtime::absolute_integer"),
            (PlanType::I8, "incan_native_runtime::absolute_integer"),
            (PlanType::U64, "incan_native_runtime::absolute_integer"),
            (PlanType::Float, "f64::abs"),
            (PlanType::F32, "f32::abs"),
        ] {
            let selected = absolute_declaration(operand.clone(), &span)?;
            assert_eq!(selected.path, path);
            assert_eq!(selected.return_type, operand);
        }
        assert!(absolute_declaration(PlanType::Bool, &span).is_err());
        assert!(absolute_declaration(PlanType::Decimal, &span).is_err());
        Ok(())
    }
}

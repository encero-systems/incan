//! Scalar operators, comparisons and the checked rvalues an ordinary assignment stores.

use crate::decls::has_derive;
use incan_lang::lang::derives::{self, DeriveId};
use incan_mir_plan_native::{
    BinaryOp, CalleeKind, Carrier, Constant, ExternalFunction, ListLeaf, Operand, OperandKind, Place, PlanType,
    RvalueKind, SourceSpan, UnaryOp, assign as plan_assign, carrier_position,
};
use incan_semantics_core::SemanticSourceTargetKind;
use incan_semantics_core::body_ir::{
    ArgumentElement, BinOp, BodyIrModule, Constant as SourceConstant, MethodTarget, Operand as SourceOperand,
    OwnershipFact, Place as SourcePlace, Rvalue, UnOp,
};

use crate::assignments::lower_assignment;
use crate::bytes_plan::bytes_literal;
use crate::call_arguments::shared_nominal_argument;
use crate::calls::instantiated_external_call;
use crate::carrier_operands::lower_union_isinstance;
use crate::checked_values::scalar_place;
use crate::collections::is_collection;
use crate::decimal_plan::decimal_comparison;
use crate::element_borrows::shared_element_place;
use crate::element_places::is_element_place;
use crate::enum_display::native_enum_declaration;
use crate::enums::{unit_variant, validate_unit_comparison, validate_unit_ordering};
use crate::equality::{emit_collection_equality, equality_shape};
use crate::frame::{
    Builder, dereferenced_place, literal, place_type, read_place, temporary, terminate_call, value_type,
};
use crate::frozen_equality::compare_frozen;
use crate::frozen_list_equality::{frozen_list_equality, supports_frozen_list_equality};
use crate::list_methods::materialized_receiver;
use crate::list_values::{list_borrow, value_operand};
use crate::lists::is_list;
use crate::matches::enum_operand;
use crate::method_calls::is_std_primitives_method;
use crate::model_construction::checked_aggregate;
use crate::models::model_place;
use crate::numerics::{integer_carrier, is_float_constant, numeric_carrier};
use crate::operand_borrows::{borrow_scalar_operand, borrow_text_operand};
use crate::optional_text_equality::optional_text_equality;
use crate::options::carrier_layout;
use crate::plan_indices::{plan_index, table_position};
use crate::result_carriers::retained_reference_value;
use crate::sequence_builtins::source_operand_type;
use crate::slice_inputs::{slice_comparison, slice_view};
use crate::statements::is_text_or_nominal;
use crate::static_observations::{StaticObservation, borrow_observed_place, observed_argument};
use crate::strings::CheckedTextHelper;
use crate::text_ownership::drop_borrowed_text_temporaries;
use crate::value_enums::value_variant;

/// The plan type an operand carries: its local's declared type, or its literal's type.
pub fn operand_type(builder: &Builder, operand: &Operand) -> Result<PlanType, String> {
    crate::frame::value_type(builder, operand)
}

/// Lower a closed standard arithmetic slot on a number through the same operation as a scalar binary expression.
///
/// The checked declaration must own the slot. A source nominal keeps its method dispatch and a numeric slot has
/// the same input and output carrier as a homogeneous primitive operation.
pub fn lower_numeric_operator_slot(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<bool, String> {
    let operator = match target.name.as_str() {
        "__add__" => BinOp::Add,
        "__sub__" => BinOp::Sub,
        "__mul__" => BinOp::Mul,
        _ => return Ok(false),
    };
    if !is_std_primitives_method(target, "traits", "ops", &target.name) {
        return Ok(false);
    }
    let [ArgumentElement::One(left), ArgumentElement::One(right)] = arguments else {
        return Ok(false);
    };
    let ty = source_operand_type(builder, left, span)?;
    if !numeric_carrier(&ty) {
        return Ok(false);
    }
    let Some(place) = destination else {
        return Err("unsupported Body IR discarded numeric operator slot".into());
    };
    if ty != source_operand_type(builder, right, span)? {
        return Err("unsupported Body IR mismatched numeric operator slot operands".into());
    }
    lower_assignment(
        module,
        builder,
        place,
        &Rvalue::BinaryOp(operator, left.clone(), right.clone()),
        span,
    )?;
    Ok(true)
}

/// Translate only native scalar operations; operators with runtime semantics are separate calls.
pub fn binary_operator(operator: BinOp) -> Result<BinaryOp, String> {
    Ok(match operator {
        BinOp::Add => BinaryOp::Add,
        BinOp::Sub => BinaryOp::Subtract,
        BinOp::Mul => BinaryOp::Multiply,
        BinOp::Div => BinaryOp::Divide,
        BinOp::Eq => BinaryOp::Equal,
        BinOp::Ne => BinaryOp::NotEqual,
        BinOp::Lt => BinaryOp::Less,
        BinOp::Le => BinaryOp::LessEqual,
        BinOp::Gt => BinaryOp::Greater,
        BinOp::Ge => BinaryOp::GreaterEqual,
        BinOp::FloorDiv => return Err("Body IR FloorDiv requires its runtime helper".into()),
        BinOp::Mod => return Err("Body IR Mod requires its runtime helper".into()),
        BinOp::Pow => return Err("unsupported Body IR Pow".into()),
        BinOp::BitAnd => BinaryOp::BitAnd,
        BinOp::BitOr => BinaryOp::BitOr,
        BinOp::BitXor => BinaryOp::BitXor,
        BinOp::Shl => BinaryOp::ShiftLeft,
        BinOp::Shr => BinaryOp::ShiftRight,
        BinOp::Is => return Err("unsupported Body IR Is".into()),
        BinOp::IsNot => return Err("unsupported Body IR IsNot".into()),
        BinOp::And => return Err("unsupported Body IR And".into()),
        BinOp::Or => return Err("unsupported Body IR Or".into()),
    })
}

/// Select the integer bit operations legacy emits as Rust infix operators.
fn is_bit_operator(operator: BinOp) -> bool {
    matches!(
        operator,
        BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr
    )
}

/// Admit integer bit operations over one integer type; a shift keeps its left type and counts with any integer.
fn bit_operation(
    operator: BinOp,
    left: Operand,
    left_type: &PlanType,
    right: Operand,
    right_type: &PlanType,
) -> Result<RvalueKind, String> {
    if !integer_carrier(left_type) || !integer_carrier(right_type) {
        return Err("unsupported Body IR non-integer bit operands".into());
    }
    let shift = operator == BinOp::Shl || operator == BinOp::Shr;
    if !shift && left_type != right_type {
        return Err("unsupported Body IR mixed integer bit operands".into());
    }
    Ok(RvalueKind::Binary(binary_operator(operator)?, left, right))
}

/// Materialize indexed scalar operands and refuse collection operators before native validation.
pub fn scalar_operator_operand(
    builder: &mut Builder,
    value: &SourceOperand,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let operand = value_operand(builder, value, span)?;
    let ty = value_type(builder, &operand)?;
    if is_list(&ty) || is_collection(&ty) {
        return Err("unsupported Body IR list scalar operator".into());
    }
    Ok(operand)
}

/// Borrow an owner's place for a destination declared as a reference to it, rather than reading a copy.
fn owner_borrow(
    builder: &mut Builder,
    operand: &SourceOperand,
    expected: &PlanType,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    let SourceOperand::Place(read) = operand else {
        return Ok(None);
    };
    if read.place.global().is_some() || is_element_place(builder, &read.place)? {
        return Ok(None);
    }
    let place = scalar_place(builder, &read.place, span)?;
    let owner = place_type(&builder.locals, &place);
    match (expected, &owner) {
        (PlanType::ModelRef(index, _), PlanType::Model(owner_index, _))
        | (PlanType::EnumRef(index, _), PlanType::Enum(owner_index, _)) => {
            if index != owner_index {
                return Ok(None);
            }
        }
        _ => return Ok(None),
    }
    let reference = temporary(builder, expected.clone(), span);
    builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(place), span));
    Ok(Some(read_place(reference, false, span)))
}

/// Read the checked expression; the retained destination carrier selects a proven constructor's closed layout.
pub fn scalar_rvalue(
    module: &BodyIrModule,
    builder: &mut Builder,
    value: &Rvalue,
    expected: &PlanType,
    span: &SourceSpan,
) -> Result<RvalueKind, String> {
    match value {
        Rvalue::Use(operand) => {
            if let Some(reference) = retained_reference_value(builder, operand, expected, span)? {
                return Ok(RvalueKind::Use(reference));
            }
            match owner_borrow(builder, operand, expected, span)? {
                Some(reference) => Ok(RvalueKind::Use(reference)),
                None => Ok(RvalueKind::Use(value_operand(builder, operand, span)?)),
            }
        }
        Rvalue::UnaryOp(operator, operand) => match operator {
            UnOp::Not => Ok(RvalueKind::Unary(
                UnaryOp::Not,
                scalar_operator_operand(builder, operand, span)?,
            )),
            UnOp::Neg => Ok(RvalueKind::Unary(
                UnaryOp::Negate,
                scalar_operator_operand(builder, operand, span)?,
            )),
            UnOp::Invert => {
                let inverted = scalar_operator_operand(builder, operand, span)?;
                if !integer_carrier(&value_type(builder, &inverted)?) {
                    return Err("unsupported Body IR non-integer unary operator Invert".into());
                }
                Ok(RvalueKind::Unary(UnaryOp::Invert, inverted))
            }
        },
        Rvalue::BinaryOp(operator, left, right) => scalar_binary(builder, *operator, left, right, span),
        Rvalue::IsInstance(payload) => {
            lower_union_isinstance(builder, &payload.value, &payload.value_ty, &payload.target.ty, span)
        }
        Rvalue::Aggregate(kind, elements) => checked_aggregate(module, builder, kind, elements, expected, span),
        Rvalue::Dict(_) => Err("unsupported Body IR Dict".into()),
        Rvalue::ValueEnumVariant(target) => {
            let (owner, variant) = value_variant(builder.enums(), builder.value_enums(), target)?;
            Ok(RvalueKind::Enum(plan_index(owner), plan_index(variant), Vec::new()))
        }
        Rvalue::FieldlessEnumVariant(target) => {
            let (owner, variant) = unit_variant(builder.enums(), target)?;
            Ok(RvalueKind::Enum(plan_index(owner), plan_index(variant), Vec::new()))
        }
        Rvalue::ResultVariant(_) => Err("unsupported Body IR ResultVariant".into()),
        Rvalue::Format(_) => Err("unsupported Body IR Format".into()),
        Rvalue::Closure { .. } => Err("unsupported Body IR Closure".into()),
        Rvalue::Generator { .. } => Err("unsupported Body IR Generator".into()),
        Rvalue::Match { .. } => Err("unsupported Body IR Match".into()),
    }
}

/// Lower a checked binary operation: an Option tested against None, enum comparisons, structural comparisons of
/// frozen values, collections, tuples, newtypes and text, and otherwise one native scalar operation.
fn scalar_binary(
    builder: &mut Builder,
    operator: BinOp,
    left: &SourceOperand,
    right: &SourceOperand,
    span: &SourceSpan,
) -> Result<RvalueKind, String> {
    if !builder.constructors().binders.is_empty()
        && let Some(result) = open_parameter_comparison(builder, operator, left, right, span)?
    {
        return Ok(RvalueKind::Use(result));
    }
    if let Some(result) = optional_none_comparison(builder, operator, left, right, span)? {
        return Ok(result);
    }
    if let Some(result) = compare_static_place(builder, operator, left, right, span)? {
        return Ok(RvalueKind::Use(result));
    }
    if enum_operand(builder, left, span)? || enum_operand(builder, right, span)? {
        return unit_enum_comparison(builder, operator, left, right, span);
    }
    if let Some(result) = structural_comparison(builder, operator, ComparisonInputs::Source(left, right), span)? {
        return Ok(RvalueKind::Use(result));
    }
    native_binary(builder, operator, left, right, span)
}

/// Use Rust comparison predicates on the same checked binder. Arithmetic needs a selected source trait slot.
fn open_parameter_comparison(
    builder: &mut Builder,
    operator: BinOp,
    left: &SourceOperand,
    right: &SourceOperand,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    let ty = comparison_operand_type(builder, left, span)?;
    if !matches!(ty, PlanType::Parameter(..)) {
        return Ok(None);
    }
    let source_trait = match operator {
        BinOp::Add => Some(("+", "Add")),
        BinOp::Sub => Some(("-", "Sub")),
        BinOp::Mul => Some(("*", "Mul")),
        _ => None,
    };
    if let Some((symbol, name)) = source_trait {
        return Err(format!(
            "open operator `{symbol}` requires a declared `{name}[Rhs, Output]` bound"
        ));
    }
    if (!matches!(operator, BinOp::Eq | BinOp::Ne) && !is_ordering(operator))
        || comparison_operand_type(builder, right, span)? != ty
    {
        return Err(format!(
            "open operator {operator:?} requires a declared trait for its operand and result types"
        ));
    }
    let elements = [ty.clone()];
    let operands = vec![
        borrow_scalar_operand(builder, left, &elements, false, span)?,
        borrow_scalar_operand(builder, right, &elements, false, span)?,
    ];
    let reference = PlanType::ScalarRef(elements.into());
    let output = temporary(builder, PlanType::Bool, span);
    instantiated_external_call(
        builder,
        comparison_trait_path(operator),
        vec![ty.clone(), ty],
        vec![reference.clone(), reference],
        PlanType::Bool,
        operands,
        output.clone(),
        span,
    )?;
    Ok(Some(read_place(output, false, span)))
}

/// Compare one guarded place and an already-evaluated operand without taking a snapshot of the guarded field.
pub(crate) fn compare_static_place(
    builder: &mut Builder,
    operator: BinOp,
    left: &SourceOperand,
    right: &SourceOperand,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    if !matches!(operator, BinOp::Eq | BinOp::Ne) && !is_ordering(operator) {
        return Ok(None);
    }
    for (selected, other, reversed) in [(left, right, false), (right, left, true)] {
        let SourceOperand::Place(read) = selected else {
            continue;
        };
        let Some(observation) = StaticObservation::for_place(builder, &read.place, span)? else {
            continue;
        };
        let Some((reference, lent)) = comparison_argument(builder, &observation.selected, other, span)? else {
            continue;
        };
        let ty = observation.selected.clone();
        let referent = crate::explicit_arguments::reference_contract(&reference)?.0;
        let output = observation.emit(
            builder,
            PlanType::Bool,
            vec![(reference, lent)],
            span,
            |frame, source| {
                let argument = observed_argument(span);
                let other = if matches!(referent, PlanType::NativeSlice(_)) {
                    argument
                } else {
                    dereferenced_place(&argument, referent, span)?
                };
                let (left, right) = if reversed { (other, source) } else { (source, other) };
                compare_observed_places(frame, operator, ty, left, right, span)
            },
        )?;
        return Ok(Some(read_place(output, false, span)));
    }
    Ok(None)
}

/// Prepare the matching text, collection, tuple or enum operand before the static's guard is acquired.
fn comparison_argument(
    builder: &mut Builder,
    ty: &PlanType,
    other: &SourceOperand,
    span: &SourceSpan,
) -> Result<Option<(PlanType, Operand)>, String> {
    if matches!(other, SourceOperand::Place(read) if read.place.global().is_some()) {
        return Ok(None);
    }
    if ty == &PlanType::String && text_comparison_operand(builder, other, span)? {
        return Ok(Some((PlanType::StringRef, borrow_text_operand(builder, other, span)?)));
    }
    if !matches!(ty, PlanType::Enum(..) | PlanType::Tuple(_)) && equality_shape(ty).as_ref() != Some(ty) {
        return Ok(None);
    }
    let other_type = comparison_operand_type(builder, other, span)?;
    let Some(reference) = structural_observation_parameter(ty, &other_type)? else {
        return Ok(None);
    };
    let lent = if equality_shape(&other_type).as_ref() == Some(ty) {
        let place = comparison_collection_place(builder, other, span)?;
        if matches!(reference, PlanType::SliceRef(_)) {
            read_place(place, false, span)
        } else {
            list_borrow(builder, place, false, span)?
        }
    } else {
        shared_nominal_argument(builder, other, &reference, span)?
    };
    Ok(Some((reference, lent)))
}

/// Select the common guarded comparison ABI from both closed carriers before either operand is evaluated.
pub(crate) fn structural_observation_parameter(
    selected: &PlanType,
    other: &PlanType,
) -> Result<Option<PlanType>, String> {
    if !matches!(selected, PlanType::Enum(..) | PlanType::Tuple(_))
        && equality_shape(selected).as_ref() != Some(selected)
    {
        return Ok(None);
    }
    let same_collection = equality_shape(other).as_ref() == Some(selected);
    let same_tuple =
        matches!(selected, PlanType::Tuple(_)) && tuple_comparison_layout(other) == tuple_comparison_layout(selected);
    if !same_collection && !same_tuple && other != selected {
        return Ok(None);
    }
    if same_collection && matches!(other, PlanType::SliceRef(_)) {
        return Ok(Some(other.clone()));
    }
    crate::layout_types::shared_receiver_type(selected.clone()).map(Some)
}

/// Keep the same native comparison for the selected type, borrowing both operands through the observation.
fn compare_observed_places(
    builder: &mut Builder,
    operator: BinOp,
    ty: PlanType,
    left: Place,
    right: Place,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if matches!(ty, PlanType::Enum(..)) {
        let result = compare_enum_places(builder, operator, &left, &right, span)?;
        let output = temporary(builder, PlanType::Bool, span);
        builder.emit(plan_assign(output.clone(), result, span));
        return Ok(read_place(output, false, span));
    }
    structural_comparison(builder, operator, ComparisonInputs::Observed(left, right), span)?
        .ok_or_else(|| format!("invalid checked comparison of guarded {ty:?}"))
}

/// Operands either retain their checked source access or have already been placed inside a static guard.
enum ComparisonInputs<'a> {
    Source(&'a SourceOperand, &'a SourceOperand),
    Observed(Place, Place),
}

/// Route structural operands to the comparison contract of their exact retained carrier.
fn structural_comparison(
    builder: &mut Builder,
    operator: BinOp,
    inputs: ComparisonInputs<'_>,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    if !matches!(operator, BinOp::Eq | BinOp::Ne) && !is_ordering(operator) {
        return Ok(None);
    }
    if matches!(operator, BinOp::Eq | BinOp::Ne) {
        if let ComparisonInputs::Source(left, right) = inputs
            && let Some(result) = compare_frozen(builder, &operator, left, right, span)?
        {
            return Ok(Some(result));
        }
        if let Some(result) = tuple_comparison(builder, operator, &inputs, span)? {
            return Ok(Some(result));
        }
        if let ComparisonInputs::Source(left, right) = inputs
            && let Some(result) = newtype_equality(builder, operator, left, right, span)?
        {
            return Ok(Some(result));
        }
    }
    if let Some(result) = collection_comparison(builder, operator, &inputs, span)? {
        return Ok(Some(result));
    }
    if let Some(result) = text_comparison(builder, operator, &inputs, span)? {
        return Ok(Some(result));
    }
    if is_ordering(operator) {
        return tuple_comparison(builder, operator, &inputs, span);
    }
    Ok(None)
}

/// Compare two baked byte handles through the wrapper's actual Rust comparison implementation.
fn frozen_byte_comparison(
    builder: &mut Builder,
    operator: BinOp,
    left: &SourceOperand,
    right: &SourceOperand,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let ty = PlanType::FrozenBytes;
    let elements = [ty.clone()];
    let operands = vec![
        borrow_scalar_operand(builder, left, &elements, false, span)?,
        borrow_scalar_operand(builder, right, &elements, false, span)?,
    ];
    let reference = PlanType::ScalarRef(elements.into());
    let output = temporary(builder, PlanType::Bool, span);
    instantiated_external_call(
        builder,
        comparison_trait_path(operator),
        vec![ty.clone(), ty],
        vec![reference.clone(), reference],
        PlanType::Bool,
        operands,
        output.clone(),
        span,
    )?;
    Ok(read_place(output, false, span))
}

/// A native scalar binary operation over two operands of one numeric, boolean or decimal type.
fn native_binary(
    builder: &mut Builder,
    operator: BinOp,
    left: &SourceOperand,
    right: &SourceOperand,
    span: &SourceSpan,
) -> Result<RvalueKind, String> {
    if operator == BinOp::Div && (!float_operand(builder, left, span)? || !float_operand(builder, right, span)?) {
        return Err("unsupported Body IR non-float true division operands".into());
    }
    let left_operand = scalar_operator_operand(builder, left, span)?;
    let right_operand = scalar_operator_operand(builder, right, span)?;
    let left_type = value_type(builder, &left_operand)?;
    let right_type = value_type(builder, &right_operand)?;
    if let PlanType::FrozenCollection(..) = left_type {
        return Err("unsupported Body IR frozen collection comparison".into());
    }
    if is_bit_operator(operator) {
        return bit_operation(operator, left_operand, &left_type, right_operand, &right_type);
    }
    if left_type != right_type {
        return Err("unsupported Body IR mixed numeric arithmetic without retained coercion".into());
    }
    if operator == BinOp::Is || operator == BinOp::IsNot {
        if left_type != PlanType::Bool {
            return Err("unsupported Body IR scalar identity outside booleans".into());
        }
        let comparison = if operator == BinOp::IsNot {
            BinaryOp::NotEqual
        } else {
            BinaryOp::Equal
        };
        return Ok(RvalueKind::Binary(comparison, left_operand, right_operand));
    }
    if left_type == PlanType::Decimal {
        return Ok(RvalueKind::Use(decimal_comparison(
            builder,
            operator,
            left_operand,
            right_operand,
            span,
        )?));
    }
    // A closed type-parameter instance can reach here with text or a nominal where the checker chose a plain operator
    // for the open parameter; those need a runtime operation the checker never selected.
    if is_text_or_nominal(&left_type) {
        return Err(format!(
            "unsupported Body IR binary operator {operator:?} on text or nominal operands {left_type:?} at {span:?}"
        ));
    }
    Ok(RvalueKind::Binary(
        binary_operator(operator)?,
        left_operand,
        right_operand,
    ))
}

/// Require a retained float representation; integer true-division coercions remain outside this slice.
fn float_operand(builder: &mut Builder, value: &SourceOperand, span: &SourceSpan) -> Result<bool, String> {
    match value {
        SourceOperand::Place(read) => {
            let mut place = model_place(
                builder.tables(),
                &builder.locals,
                &read.place,
                span,
                builder.local_offset,
            )?;
            place.local += builder.local_offset;
            let ty = place_type(&builder.locals, &place);
            Ok(matches!(ty, PlanType::Float | PlanType::F32 | PlanType::F64))
        }
        SourceOperand::Constant(SourceConstant::Float(_)) => Ok(true),
        SourceOperand::Constant(SourceConstant::TypedNumeric(number)) => Ok(is_float_constant(number)),
        SourceOperand::Constant(_) => Ok(false),
    }
}

/// Select the four ordering comparisons.
fn is_ordering(operator: BinOp) -> bool {
    matches!(operator, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge)
}

/// The native trait method an aggregate comparison calls; equality and inequality both call `eq`.
fn ordering_path(operator: BinOp) -> &'static str {
    match operator {
        BinOp::Lt => "core::cmp::PartialOrd::lt",
        BinOp::Le => "core::cmp::PartialOrd::le",
        BinOp::Gt => "core::cmp::PartialOrd::gt",
        BinOp::Ge => "core::cmp::PartialOrd::ge",
        _ => "core::cmp::PartialEq::eq",
    }
}

/// Select the exact native comparison method, including the native implementation of inequality.
pub fn comparison_trait_path(operator: BinOp) -> &'static str {
    if operator == BinOp::Ne {
        "core::cmp::PartialEq::ne"
    } else {
        ordering_path(operator)
    }
}

/// Negate a native equality result for inequality.
fn negated_result(builder: &mut Builder, output: Place, span: &SourceSpan) -> Operand {
    let negated = temporary(builder, PlanType::Bool, span);
    builder.emit(plan_assign(
        negated.clone(),
        RvalueKind::Unary(UnaryOp::Not, read_place(output, false, span)),
        span,
    ));
    read_place(negated, false, span)
}

/// Select native comparison from the enum declaration, including the bridge to a checked authored body.
/// The returned flag preserves a native carrier's own `ne`; source enums otherwise negate equality.
fn external_enum_comparison_kind(
    program: &crate::program_context::ProgramContext,
    intrinsics: &[incan_mir_plan_native::EnumDeclaration],
    owner: i64,
    operator: BinOp,
) -> Result<Option<bool>, String> {
    if owner < 0 {
        return Err("invalid Body IR enum comparison owner".into());
    }
    let equality = operator == BinOp::Eq || operator == BinOp::Ne;
    let Some(declaration) = program.enums.get(table_position(owner)) else {
        let index = carrier_position(owner);
        let Some(intrinsic) = usize::try_from(index).ok().and_then(|slot| intrinsics.get(slot)) else {
            return Err("invalid Body IR intrinsic enum comparison owner".into());
        };
        if intrinsic.carrier != Carrier::Declared && (equality || is_ordering(operator)) {
            return Ok(Some(true));
        }
        return Ok(None);
    };
    if native_enum_declaration(declaration) {
        return Ok(if equality { Some(true) } else { None });
    }
    if equality && program.enum_equality_bridges.contains(&owner) {
        return Ok(Some(false));
    }
    if declaration.variants.iter().all(|variant| variant.fields.is_empty()) {
        return Ok(None);
    }
    if equality {
        if !has_derive(&declaration.derives, DeriveId::PartialEq) {
            return Err("payload enum comparison requires a checked PartialEq implementation".into());
        }
        return Ok(Some(false));
    }
    if is_ordering(operator) {
        if !declaration
            .derives
            .iter()
            .any(|derive| matches!(derives::from_str(derive), Some(DeriveId::PartialOrd | DeriveId::Ord)))
        {
            return Err("payload enum ordering requires a checked PartialOrd implementation".into());
        }
        return Ok(Some(false));
    }
    Ok(None)
}

/// Declare the selected enum comparison and tell the emitter when inequality negates the equality bridge.
pub(crate) fn enum_comparison_declaration(
    program: &crate::program_context::ProgramContext,
    intrinsics: &[incan_mir_plan_native::EnumDeclaration],
    ty: &PlanType,
    operator: BinOp,
    span: &SourceSpan,
) -> Result<Option<(ExternalFunction, bool)>, String> {
    let PlanType::Enum(owner, name) = ty else {
        return Ok(None);
    };
    let Some(native) = external_enum_comparison_kind(program, intrinsics, *owner, operator)? else {
        return Ok(None);
    };
    let reference = PlanType::EnumRef(*owner, name.clone());
    let path = if native {
        comparison_trait_path(operator)
    } else {
        ordering_path(operator)
    };
    Ok(Some((
        ExternalFunction {
            path: path.into(),
            type_arguments: vec![ty.clone(), ty.clone()],
            parameters: vec![reference.clone(), reference],
            return_type: PlanType::Bool,
            span: span.clone(),
        },
        operator == BinOp::Ne && !native,
    )))
}

/// Borrow enums and native carriers for their checked derive or retained authored comparison bridge.
fn native_enum_comparison(
    builder: &mut Builder,
    operator: BinOp,
    left: &Place,
    right: &Place,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    let equality = operator == BinOp::Eq || operator == BinOp::Ne;
    if !equality && !is_ordering(operator) {
        return Ok(None);
    }
    let ty = place_type(&builder.locals, left);
    if ty != place_type(&builder.locals, right) {
        if equality && let Some(result) = optional_text_equality(builder, left, right, operator == BinOp::Ne, span)? {
            return Ok(Some(result));
        }
        return Err("unsupported Body IR mixed enum comparison".into());
    }
    let Some((declaration, negate)) =
        enum_comparison_declaration(&builder.program, &builder.intrinsics, &ty, operator, span)?
    else {
        return Ok(None);
    };
    let mut operands = Vec::with_capacity(2);
    for (source, reference) in [left, right].into_iter().zip(&declaration.parameters) {
        let borrowed = temporary(builder, reference.clone(), span);
        builder.emit(plan_assign(borrowed.clone(), RvalueKind::Borrow(source.clone()), span));
        operands.push(read_place(borrowed, false, span));
    }
    let output = temporary(builder, PlanType::Bool, span);
    crate::calls::emit_instantiated_external(builder, declaration, operands, output.clone())?;
    if negate {
        return Ok(Some(negated_result(builder, output, span)));
    }
    Ok(Some(read_place(output, false, span)))
}

/// Compare payload carriers through their checked structural trait, or fieldless source tags without consuming either
/// receiver.
///
/// Fieldless ordering compares the tags, whose source variant indices define the derived order.
fn unit_enum_comparison(
    builder: &mut Builder,
    operator: BinOp,
    left: &SourceOperand,
    right: &SourceOperand,
    span: &SourceSpan,
) -> Result<RvalueKind, String> {
    if operator != BinOp::Eq && operator != BinOp::Ne && !is_ordering(operator) {
        return Err("unsupported Body IR enum BinaryOp".into());
    }
    let left_place = enum_comparison_place(builder, left, span)?;
    let right_place = enum_comparison_place(builder, right, span)?;
    compare_enum_places(builder, operator, &left_place, &right_place, span)
}

/// Apply the checked enum comparison to any two selected places, including projections held under a guard.
fn compare_enum_places(
    builder: &mut Builder,
    operator: BinOp,
    left_place: &Place,
    right_place: &Place,
    span: &SourceSpan,
) -> Result<RvalueKind, String> {
    if let Some(result) = native_enum_comparison(builder, operator, left_place, right_place, span)? {
        return Ok(RvalueKind::Use(result));
    }
    let left_type = place_type(&builder.locals, left_place);
    let right_type = place_type(&builder.locals, right_place);
    validate_unit_comparison(builder.enums(), &left_type, &right_type)?;
    if is_ordering(operator) {
        validate_unit_ordering(builder.enums(), &left_type)?;
    }
    let left_tag = enum_comparison_tag(builder, left_place, span);
    let right_tag = enum_comparison_tag(builder, right_place, span);
    Ok(RvalueKind::Binary(
        binary_operator(operator)?,
        read_place(left_tag, false, span),
        read_place(right_tag, false, span),
    ))
}

/// Compare a checked Option against None by its tag without copying or equating its payload.
fn optional_none_comparison(
    builder: &mut Builder,
    operator: BinOp,
    left: &SourceOperand,
    right: &SourceOperand,
    span: &SourceSpan,
) -> Result<Option<RvalueKind>, String> {
    if !matches!(operator, BinOp::Eq | BinOp::Ne | BinOp::Is | BinOp::IsNot) {
        return Ok(None);
    }
    let other = if none_constant(right) {
        left
    } else if none_constant(left) {
        right
    } else {
        return Ok(None);
    };
    let equal = operator == BinOp::Eq || operator == BinOp::Is;
    if none_constant(other) {
        return Ok(Some(RvalueKind::Use(literal(Constant::Bool(equal), span))));
    }
    if let SourceOperand::Place(read) = other
        && let Some(observation) = StaticObservation::for_place(builder, &read.place, span)?
    {
        let output = observation.emit(builder, PlanType::Bool, Vec::new(), span, |frame, source| {
            let result = temporary(frame, PlanType::Bool, span);
            let comparison = compare_none_at(frame, &source, equal, span)?;
            frame.emit(plan_assign(result.clone(), comparison, span));
            Ok(read_place(result, false, span))
        })?;
        return Ok(Some(RvalueKind::Use(read_place(output, false, span))));
    }
    let source = enum_comparison_place(builder, other, span)?;
    Ok(Some(compare_none_at(builder, &source, equal, span)?))
}

/// Test only the discriminant of a selected Option; its payload never leaves the borrowed place.
fn compare_none_at(
    builder: &mut Builder,
    source: &Place,
    equal: bool,
    span: &SourceSpan,
) -> Result<RvalueKind, String> {
    let ty = place_type(&builder.locals, source);
    if ty == PlanType::Unit {
        return Ok(RvalueKind::Use(literal(Constant::Bool(equal), span)));
    }
    let (_, declaration) = carrier_layout(builder, &ty)?;
    if declaration.carrier != Carrier::Option {
        return Err("invalid Body IR None comparison carrier".into());
    }
    let tag = enum_comparison_tag(builder, source, span);
    let comparison = if equal { BinaryOp::Equal } else { BinaryOp::NotEqual };
    Ok(RvalueKind::Binary(
        comparison,
        read_place(tag, false, span),
        literal(Constant::Int(0), span),
    ))
}

/// Recognize only the retained None constant; ordinary unit values cannot authorize an Option tag comparison.
fn none_constant(value: &SourceOperand) -> bool {
    matches!(value, SourceOperand::Constant(SourceConstant::None))
}

/// Retain an indexed checked value for a shared discriminant read; structural values keep their place.
fn enum_comparison_place(builder: &mut Builder, operand: &SourceOperand, span: &SourceSpan) -> Result<Place, String> {
    let SourceOperand::Place(read) = operand else {
        return Err("unsupported Body IR nonplace enum comparison".into());
    };
    if is_element_place(builder, &read.place)? {
        if read.fact == OwnershipFact::Borrow
            && let Some(place) = shared_element_place(builder, &read.place, span)?
        {
            return Ok(place);
        }
        return materialized_receiver(builder, &read.place, span);
    }
    scalar_place(builder, &read.place, span)
}

/// Materialize one native discriminant as the integer tag type used by checked match dispatch.
pub fn enum_comparison_tag(builder: &mut Builder, source: &Place, span: &SourceSpan) -> Place {
    let raw = temporary(builder, PlanType::EnumTag, span);
    let tag = temporary(builder, PlanType::Int, span);
    builder.emit(plan_assign(raw.clone(), RvalueKind::Discriminant(source.clone()), span));
    builder.emit(plan_assign(
        tag.clone(),
        RvalueKind::TagToInt(read_place(raw, false, span)),
        span,
    ));
    tag
}

/// Select storage for a checked shared comparison. Local projections can lend existing storage. A global read
/// outside a comparison guard uses its ordinary value read so no loan escapes the static's storage guard.
fn comparison_collection_place(
    builder: &mut Builder,
    value: &SourceOperand,
    span: &SourceSpan,
) -> Result<Place, String> {
    let read = match value {
        SourceOperand::Constant(constant) => return bytes_literal(builder, constant, span),
        SourceOperand::Place(read) => read,
    };
    if read.fact != OwnershipFact::Borrow {
        return Err("unsupported Body IR collection equality without retained shared read".into());
    }
    if read.place.global().is_some() {
        return match value_operand(builder, value, span)?.kind {
            OperandKind::Copy(place) | OperandKind::Move(place) => Ok(place),
            OperandKind::Literal(_) => Err("invalid Body IR collection comparison storage".into()),
        };
    }
    if is_element_place(builder, &read.place)? {
        if let Some(place) = shared_element_place(builder, &read.place, span)? {
            return Ok(place);
        }
        return materialized_receiver(builder, &read.place, span);
    }
    let place = scalar_place(builder, &read.place, span)?;
    let ty = place_type(&builder.locals, &place);
    if !read.place.projection.is_empty() && equality_shape(&ty).as_ref() != Some(&ty) {
        return Err("unsupported Body IR projected collection reference equality".into());
    }
    Ok(place)
}

/// Read a comparison operand's carrier without evaluating it; a byte literal is an owned unsigned byte list.
fn comparison_operand_type(
    builder: &mut Builder,
    value: &SourceOperand,
    span: &SourceSpan,
) -> Result<PlanType, String> {
    match value {
        SourceOperand::Constant(_) => Ok(PlanType::List(ListLeaf::U8, 1)),
        SourceOperand::Place(_) => source_operand_type(builder, value, span),
    }
}

/// Classify both checked layouts before evaluating either operand, then compare their shared collection views.
/// Ordered sequences borrow slices. Unordered sets and dictionaries only reach this route for equality.
fn collection_comparison(
    builder: &mut Builder,
    operator: BinOp,
    inputs: &ComparisonInputs<'_>,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    let (left_type, right_type) = match inputs {
        ComparisonInputs::Source(left, right) => {
            let has_collection_storage = |value: &SourceOperand| {
                matches!(
                    value,
                    SourceOperand::Place(_) | SourceOperand::Constant(SourceConstant::Bytes(_))
                )
            };
            if !has_collection_storage(left) || !has_collection_storage(right) {
                return Ok(None);
            }
            (
                comparison_operand_type(builder, left, span)?,
                comparison_operand_type(builder, right, span)?,
            )
        }
        ComparisonInputs::Observed(left, right) => {
            (place_type(&builder.locals, left), place_type(&builder.locals, right))
        }
    };
    if left_type == PlanType::FrozenBytes
        && right_type == PlanType::FrozenBytes
        && let ComparisonInputs::Source(left, right) = inputs
    {
        return frozen_byte_comparison(builder, operator, left, right, span).map(Some);
    }
    let left_shape = equality_shape(&left_type);
    let right_shape = equality_shape(&right_type);
    let (Some(first), Some(second)) = (left_shape, right_shape) else {
        return Ok(None);
    };
    if is_ordering(operator) && !matches!(&first, PlanType::List(..)) {
        return Ok(None);
    }
    let frozen_list = supports_frozen_list_equality(&first, &second);
    if first != second && !frozen_list {
        return Err("unsupported Body IR collection equality across different layouts".into());
    }
    let (left_place, right_place) = match inputs {
        ComparisonInputs::Source(left, right) => (
            comparison_collection_place(builder, left, span)?,
            comparison_collection_place(builder, right, span)?,
        ),
        ComparisonInputs::Observed(left, right) => (left.clone(), right.clone()),
    };
    let unequal = operator == BinOp::Ne;
    if frozen_list {
        return Ok(Some(frozen_list_equality(
            builder,
            left_place,
            right_place,
            unequal,
            span,
        )?));
    }
    // A lent slice compares its elements in place, and a vector beside it compares through its slice view.
    if is_ordering(operator)
        || slice_view(builder, &left_place, span).is_some()
        || slice_view(builder, &right_place, span).is_some()
    {
        return Ok(Some(slice_comparison(
            builder,
            left_place,
            right_place,
            operator,
            span,
        )?));
    }
    let references = vec![
        list_borrow(builder, left_place, false, span)?,
        list_borrow(builder, right_place, false, span)?,
    ];
    Ok(Some(emit_collection_equality(
        builder, &first, references, unequal, span,
    )?))
}

/// Compare matching structural tuples through their native comparison traits without consuming fields.
///
/// 1. Require the same checked tuple layout on both sides.
/// 2. Borrow each operand once, retaining model-field and parameter storage.
/// 3. Call native equality or ordering and negate equality for inequality.
fn tuple_comparison(
    builder: &mut Builder,
    operator: BinOp,
    inputs: &ComparisonInputs<'_>,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    let (owned, reference, operands) = match inputs {
        ComparisonInputs::Source(left, right) => {
            if !local_comparison_operand(left) || !local_comparison_operand(right) {
                return Ok(None);
            }
            let left_type = source_operand_type(builder, left, span)?;
            let Some((owned, reference)) = tuple_comparison_layout(&left_type) else {
                return Ok(None);
            };
            let right_type = source_operand_type(builder, right, span)?;
            validate_tuple_comparison_layout(&owned, &reference, &right_type)?;
            let operands = vec![
                shared_nominal_argument(builder, left, &reference, span)?,
                shared_nominal_argument(builder, right, &reference, span)?,
            ];
            (owned, reference, operands)
        }
        ComparisonInputs::Observed(left, right) => {
            let left_type = place_type(&builder.locals, left);
            let Some((owned, reference)) = tuple_comparison_layout(&left_type) else {
                return Ok(None);
            };
            validate_tuple_comparison_layout(&owned, &reference, &place_type(&builder.locals, right))?;
            let operands = vec![
                borrow_observed_place(builder, left.clone(), span)?,
                borrow_observed_place(builder, right.clone(), span)?,
            ];
            (owned, reference, operands)
        }
    };
    Ok(Some(emit_tuple_comparison(
        builder, operator, owned, reference, operands, span,
    )?))
}

/// Require the same tuple layout for both source operands and both guarded places.
fn validate_tuple_comparison_layout(owned: &PlanType, reference: &PlanType, right: &PlanType) -> Result<(), String> {
    match tuple_comparison_layout(right) {
        Some((right_owned, right_ref)) if right_owned == *owned && right_ref == *reference => Ok(()),
        _ => Err("unsupported Body IR tuple comparison across different layouts".into()),
    }
}

/// Invoke the native tuple comparison for two loans of the same checked tuple layout.
fn emit_tuple_comparison(
    builder: &mut Builder,
    operator: BinOp,
    owned: PlanType,
    reference: PlanType,
    operands: Vec<Operand>,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let output = temporary(builder, PlanType::Bool, span);
    let declaration = tuple_comparison_declaration(owned, reference, operator, span);
    crate::calls::emit_instantiated_external(builder, declaration, operands, output.clone())?;
    if operator == BinOp::Ne {
        return Ok(negated_result(builder, output, span));
    }
    Ok(read_place(output, false, span))
}

/// Declare the native tuple comparison over two identical checked shared layouts.
pub(crate) fn tuple_comparison_declaration(
    owned: PlanType,
    reference: PlanType,
    operator: BinOp,
    span: &SourceSpan,
) -> ExternalFunction {
    ExternalFunction {
        path: ordering_path(operator).into(),
        type_arguments: vec![owned.clone(), owned],
        parameters: vec![reference.clone(), reference],
        return_type: PlanType::Bool,
        span: span.clone(),
    }
}

/// Normalize tuple storage and its shared view while preserving every structural field carrier.
pub(crate) fn tuple_comparison_layout(ty: &PlanType) -> Option<(PlanType, PlanType)> {
    match ty {
        PlanType::Tuple(fields) | PlanType::TupleRef(fields) | PlanType::TupleMutRef(fields) => {
            Some((PlanType::Tuple(fields.clone()), PlanType::TupleRef(fields.clone())))
        }
        _ => None,
    }
}

/// Recognize checked local and byte-literal comparison operands without collecting borrowed values into owned storage.
fn local_comparison_operand(value: &SourceOperand) -> bool {
    match value {
        SourceOperand::Place(read) => read.place.local_id().is_some(),
        SourceOperand::Constant(SourceConstant::Bytes(_)) => true,
        SourceOperand::Constant(_) => false,
    }
}

/// Compare a source or linked newtype through its retained PartialEq selection, which native metadata verifies.
fn newtype_equality(
    builder: &mut Builder,
    operator: BinOp,
    left: &SourceOperand,
    right: &SourceOperand,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    for value in [left, right] {
        match value {
            SourceOperand::Place(_) | SourceOperand::Constant(SourceConstant::NumericNewtype(_)) => {}
            SourceOperand::Constant(_) => return Ok(None),
        }
    }
    let ty = source_operand_type(builder, left, span)?;
    let PlanType::Model(owner, name) = &ty else {
        return Ok(None);
    };
    let reference = PlanType::ModelRef(*owner, name.clone());
    let Some(declaration) = usize::try_from(*owner)
        .ok()
        .and_then(|slot| builder.nominals().get(slot))
    else {
        return Err("unsupported Body IR equality without retained nominal declaration".into());
    };
    if declaration.canonical.kind != SemanticSourceTargetKind::Newtype {
        return Ok(None);
    }
    if !has_derive(&declaration.derives, DeriveId::PartialEq) {
        return Err("unsupported Body IR newtype equality without retained PartialEq".into());
    }
    if source_operand_type(builder, right, span)? != ty {
        return Err("unsupported Body IR equality between different newtypes".into());
    }
    let operands = vec![
        newtype_comparison_operand(builder, left, &ty, &reference, span)?,
        newtype_comparison_operand(builder, right, &ty, &reference, span)?,
    ];
    let path = "core::cmp::PartialEq::eq";
    builder.externals.push(ExternalFunction {
        path: path.to_owned(),
        type_arguments: vec![ty.clone(), ty.clone()],
        parameters: vec![reference.clone(), reference],
        return_type: PlanType::Bool,
        span: span.clone(),
    });
    let output = temporary(builder, PlanType::Bool, span);
    terminate_call(
        builder,
        CalleeKind::Instantiated(path.to_owned(), vec![ty.clone(), ty]),
        operands,
        output.clone(),
        span,
    );
    if operator == BinOp::Ne {
        return Ok(Some(negated_result(builder, output, span)));
    }
    Ok(Some(read_place(output, false, span)))
}

/// Materialize one checked newtype operand and borrow its retained carrier for equality.
fn newtype_comparison_operand(
    builder: &mut Builder,
    value: &SourceOperand,
    ty: &PlanType,
    reference: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let selected = value_operand(builder, value, span)?;
    let source = match selected.kind {
        OperandKind::Move(place) | OperandKind::Copy(place) => place,
        OperandKind::Literal(_) => return Err("unsupported Body IR newtype equality without an owned place".into()),
    };
    if place_type(&builder.locals, &source) != *ty {
        return Err("unsupported Body IR newtype equality carrier mismatch".into());
    }
    let borrowed = temporary(builder, reference.clone(), span);
    builder.emit(plan_assign(borrowed.clone(), RvalueKind::Borrow(source), span));
    Ok(read_place(borrowed, false, span))
}

/// Classify text from retained storage, including indexed elements, before materializing either comparison value.
fn text_comparison_operand(builder: &mut Builder, value: &SourceOperand, span: &SourceSpan) -> Result<bool, String> {
    Ok(is_text_comparison_type(&source_operand_type(builder, value, span)?))
}

/// Recognize the text carriers handled by the borrowed runtime comparison.
pub(crate) fn is_text_comparison_type(ty: &PlanType) -> bool {
    matches!(
        ty,
        PlanType::String | PlanType::StringRef | PlanType::StrRef | PlanType::FrozenStr
    )
}

/// Bind a checked comparison in a closed text instance to the same borrowed runtime operation as concrete text.
fn text_comparison(
    builder: &mut Builder,
    operator: BinOp,
    inputs: &ComparisonInputs<'_>,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    let Some(helper) = CheckedTextHelper::for_comparison(operator) else {
        return Ok(None);
    };
    let (operands, incoming) = match inputs {
        ComparisonInputs::Source(left, right) => {
            if !text_comparison_operand(builder, left, span)? || !text_comparison_operand(builder, right, span)? {
                return Ok(None);
            }
            let incoming = builder.owned.clone();
            let operands = vec![
                borrow_text_operand(builder, left, span)?,
                borrow_text_operand(builder, right, span)?,
            ];
            (operands, incoming)
        }
        ComparisonInputs::Observed(left, right) => {
            if place_type(&builder.locals, left) != PlanType::String
                || place_type(&builder.locals, right) != PlanType::String
            {
                return Ok(None);
            }
            let operands = vec![
                borrow_observed_place(builder, left.clone(), span)?,
                borrow_observed_place(builder, right.clone(), span)?,
            ];
            (operands, Vec::new())
        }
    };
    let output = temporary(builder, PlanType::Bool, span);
    crate::frame::emit_declared_external(builder, helper.declare(span), operands, output.clone(), span);
    drop_borrowed_text_temporaries(builder, &incoming, output.local, span);
    Ok(Some(read_place(output, false, span)))
}

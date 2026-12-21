//! Lower sequence builtins: sorting, repetition, concatenation, truth, powers, and text splitting and joining.

use incan_lang::lang::derives::DeriveId;
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_mir_plan_native::{
    BinaryOp, Constant, ExternalFunction, ListLeaf, Operand, Place, PlanType, RvalueKind, SourceSpan,
    assign as plan_assign, tuple_element_type,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, Body, BuiltinFnId, Callee, Constant as SourceConstant, HelperOp, Operand as SourceOperand,
    Place as SourcePlace, PlaceElem,
};
use incan_semantics_core::{IncanInputAccess, IncanPrimitiveType, IncanType};

use crate::arithmetic_abi::ArithmeticCall;
use crate::builtin_calls::{coerce_numeric_operand, validate_exact_float};
use crate::builtins::{ScalarBuiltin, emit_list_declaration, emit_power_operator, list_call, list_declaration};
use crate::call_arguments::call_argument_operand;
use crate::calls::instantiated_external_call;
use crate::checked_values::scalar_place;
use crate::collections::{borrow_collection, collection_call, collection_reference, is_collection};
use crate::computed_statics::has_native_static_cell;
use crate::decls::{has_derive, static_slot};
use crate::element_places::{element_place_type, is_element_place};
use crate::frame::{
    Builder, literal, place_type, read_place, temporary, value_type,
};
use crate::layout_types::native_source_type;
use crate::list_iteration::shared_sequence_receiver;
use crate::list_methods::{argument_value, borrowed_list_argument, call_destination, shared_receiver_place};
use crate::list_values::{list_borrow, value_operand};
use crate::lists::{is_list, list_element, require_list_shape};
use crate::models::model_type;
use crate::numerics::{integer_carrier, numeric_carrier};
use crate::operand_borrows::borrow_text_operand;
use crate::operators::{binary_operands, scalar_operator_operand};
use crate::plan_indices::table_position;
use crate::slice_inputs::{require_viewed_list_shape, slice_argument, slice_length, slice_view};
use crate::static_storage::computed_static_type;
use crate::text_ownership::drop_borrowed_text_temporaries;

/// Read an argument's retained carrier before selecting a borrow, avoiding an accidental owned read.
pub fn argument_type(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    index: usize,
    span: &SourceSpan,
) -> Result<PlanType, String> {
    let Some(argument) = arguments.get(index) else {
        return Err("invalid Body IR argument type arity".into());
    };
    match argument.as_one() {
        Some(value) => source_operand_type(builder, value, span),
        None => Err("unsupported Body IR argument type spread".into()),
    }
}

/// Read a retained carrier without materializing its value.
///
/// 1. Select an exact local, field or global carrier, or preserve a constant's ordinary typed conversion.
pub fn source_operand_type(
    builder: &mut Builder,
    value: &SourceOperand,
    span: &SourceSpan,
) -> Result<PlanType, String> {
    // 1. Select the exact place carrier or the constant's ordinary typed conversion.
    match value {
        SourceOperand::Place(read) => {
            if let Some(global) = read.place.global() {
                let slot = static_slot(&builder.program.statics, global)?;
                if has_native_static_cell(&builder.program.statics[slot]) {
                    return computed_static_type(builder, &read.place, global);
                }
                return model_type(builder.constructors(), builder.nominals(), &global.ty, "");
            }
            if is_element_place(builder, &read.place)? {
                return element_place_type(builder, &read.place);
            }
            let place = scalar_place(builder, &read.place, span)?;
            Ok(place_type(&builder.locals, &place))
        }
        SourceOperand::Constant(SourceConstant::Str(_)) => Ok(PlanType::String),
        SourceOperand::Constant(SourceConstant::FrozenStr(_)) => Ok(PlanType::FrozenStr),
        SourceOperand::Constant(SourceConstant::FrozenAggregate(ty, _)) => native_source_type(
            builder.constructors(),
            builder.nominals(),
            builder.enums(),
            &builder.unions,
            ty,
            &builder.intrinsics,
            &builder.file,
        ),
        SourceOperand::Constant(_) => {
            let operand = value_operand(builder, value, span)?;
            value_type(builder, &operand)
        }
    }
}

/// Classify homogeneous list sorting and integer summation without projecting an indexed input as storage.
pub fn lower_sequence_builtin(
    builder: &mut Builder,
    builtin: BuiltinFnId,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 1 {
        return Err("unsupported Body IR sequence builtin arity".into());
    }
    let receiver = shared_sequence_receiver(builder, arguments, span)?;
    let (leaf, depth) = require_list_shape(
        &place_type(&builder.locals, &receiver),
        "unsupported Body IR sequence builtin type",
    )?;
    if builtin == BuiltinFnId::Sorted && (leaf != ListLeaf::Float || depth != 1) {
        require_sort_order(builder, &list_element(&leaf, depth))?;
    }
    let reference = list_borrow(builder, receiver, false, span)?;
    let declaration = sequence_builtin_declaration(builtin, leaf, depth, span)?;
    let output = call_destination(builder, destination, declaration.return_type.clone(), span)?;
    if declaration.type_arguments.is_empty() {
        let local = output.local;
        builder
            .claim_declared(declaration, span)?
            .emit(builder, vec![reference], output, span)?;
        if builtin == BuiltinFnId::Sorted {
            builder.owned.push(local);
        }
    } else {
        emit_list_declaration(builder, declaration, vec![reference], output, span);
    }
    Ok(())
}

/// Select the sequence builtin's exact monomorphic or generic vector ABI.
pub(crate) fn sequence_builtin_declaration(
    builtin: BuiltinFnId,
    leaf: ListLeaf,
    depth: i64,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    if matches!(builtin, BuiltinFnId::Min | BuiltinFnId::Max) {
        return extrema_declaration(builtin, leaf, depth, span);
    }
    let borrowed = PlanType::ListRef(leaf.clone(), depth);
    let result = PlanType::List(leaf.clone(), depth);
    let (path, return_type) = match (builtin, &leaf, depth) {
        (BuiltinFnId::Sum, ListLeaf::Bool, 1) => ("incan_native_runtime::sum_bool", PlanType::Int),
        (BuiltinFnId::Sum, ListLeaf::Int, 1) => ("incan_native_runtime::sum_int", PlanType::Int),
        (BuiltinFnId::Sum, _, 1) => return Err("unsupported Body IR builtin Sum element".into()),
        (BuiltinFnId::Sum, _, _) => return Err("unsupported Body IR nested sequence builtin".into()),
        (BuiltinFnId::Sorted, ListLeaf::Float, 1) => ("incan_native_runtime::sorted_float", result),
        (BuiltinFnId::Sorted, _, _) => {
            return Ok(list_declaration(
                "sorted_list",
                list_element(&leaf, depth),
                vec![borrowed],
                result,
                span,
            ));
        }
        _ => return Err("unsupported Body IR sequence builtin".into()),
    };
    Ok(ExternalFunction {
        path: path.into(),
        type_arguments: Vec::new(),
        parameters: vec![borrowed],
        return_type,
        span: span.clone(),
    })
}

/// Classify a supported scalar sequence and its exact vector borrowing ABI.
fn extrema_declaration(
    builtin: BuiltinFnId,
    leaf: ListLeaf,
    depth: i64,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    if depth != 1 {
        return Err("unsupported Body IR nested extrema list".into());
    }
    let (suffix, return_type) = match leaf {
        ListLeaf::Int => ("int", PlanType::Int),
        ListLeaf::Float => ("float", PlanType::Float),
        ListLeaf::Bool => ("bool", PlanType::Bool),
        ListLeaf::Str => ("text", PlanType::String),
        _ => return Err("unsupported Body IR extrema list element".into()),
    };
    let name = if builtin == BuiltinFnId::Max {
        "maximum"
    } else {
        "minimum"
    };
    Ok(ExternalFunction {
        path: format!("incan_native_runtime::{name}_{suffix}"),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::ListRef(leaf, depth)],
        return_type,
        span: span.clone(),
    })
}

/// Require retained native ordering for new model and compound sorting shapes.
///
/// A model's Rust Ord derive or complete checked comparison body frame supplies executable authority. A source Ord
/// adoption alone does not prove its native dunders. Existing scalar and enum leaves retain their established profile.
/// Floating elements inside a compound value have no Rust Ord implementation, unlike the separately admitted flat
/// floating-list partial-order sort.
fn require_sort_order(builder: &Builder, element: &PlanType) -> Result<(), String> {
    match element {
        PlanType::Model(owner, _) => {
            let owner = table_position(*owner);
            let ordered = owner < builder.nominals().len()
                && (has_derive(&builder.nominals()[owner].derives, DeriveId::Ord)
                    || builder.program.comparison_functions[owner].len() == 5);
            if !ordered {
                return Err("unsupported Body IR Sorted nominal without a retained Ord derive".into());
            }
        }
        PlanType::Tuple(elements) => {
            for item in elements {
                require_sort_order(builder, &tuple_element_type(item))?;
            }
        }
        PlanType::Float => return Err("unsupported Body IR Sorted compound containing float".into()),
        PlanType::List(..) => {
            let (leaf, depth) = require_list_shape(element, "unsupported Body IR Sorted compound list")?;
            require_sort_order(builder, &list_element(&leaf, depth))?;
        }
        _ => {}
    }
    Ok(())
}

/// Clone one owned value `count` times into a new list through legacy's runtime helper.
///
/// The element type is the checked list the call assigns. The value moves into the helper, so a value read from a
/// binding arrives as the copy its ownership fact already made.
pub fn lower_list_repeat(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 2 {
        return Err("unsupported Body IR list_repeat arity".into());
    }
    if destination.is_none() {
        return Err("unsupported Body IR discarded list_repeat".into());
    }
    let output = call_destination(builder, destination, PlanType::Unit, span)?;
    let (leaf, depth) = require_list_shape(
        &place_type(&builder.locals, &output),
        "unsupported Body IR list_repeat type",
    )?;
    let declaration = list_repeat_declaration(leaf, depth, span);
    let types = &declaration.parameters;
    let mut operands = Vec::with_capacity(2);
    for (argument, ty) in arguments.iter().zip(types) {
        match argument.as_one() {
            Some(value) => operands.push(call_argument_operand(
                builder,
                value,
                ty,
                span,
                true,
                IncanInputAccess::Inferred,
            )?),
            None => return Err("unsupported Body IR list_repeat spread".into()),
        }
    }
    crate::builtins::emit_list_declaration(builder, declaration, operands, output, span);
    Ok(())
}

/// Declare the selected owned item and the vector it repeats into.
pub(crate) fn list_repeat_declaration(leaf: ListLeaf, depth: i64, span: &SourceSpan) -> ExternalFunction {
    let element = list_element(&leaf, depth);
    list_declaration(
        "repeat_list",
        element.clone(),
        vec![element, PlanType::Int],
        PlanType::List(leaf, depth),
        span,
    )
}

/// Classify both input carriers without reading them, then borrow each value once for concatenation. A lent slice is
/// read through a copy, since the runtime concatenates vectors.
pub fn lower_list_concat(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 2 {
        return Err("unsupported Body IR list_concat arity".into());
    }
    let source_type = argument_type(builder, arguments, 0, span)?;
    let (leaf, depth) = require_viewed_list_shape(&source_type, "unsupported Body IR list_concat type")?;
    let other_type = argument_type(builder, arguments, 1, span)?;
    let (other_leaf, other_depth) = require_viewed_list_shape(&other_type, "unsupported Body IR list_concat type")?;
    if leaf != other_leaf || depth != other_depth {
        return Err("unsupported Body IR mixed list_concat type".into());
    }
    let operands = vec![
        borrowed_list_argument(builder, arguments, 0, false, span)?,
        borrowed_list_argument(builder, arguments, 1, false, span)?,
    ];
    let declaration = list_concat_declaration(leaf, depth, span);
    let output = call_destination(builder, destination, declaration.return_type.clone(), span)?;
    crate::builtins::emit_list_declaration(builder, declaration, operands, output, span);
    Ok(())
}

/// Declare the vector concatenation ABI shared by the checked operands and native emission.
pub(crate) fn list_concat_declaration(leaf: ListLeaf, depth: i64, span: &SourceSpan) -> ExternalFunction {
    let borrowed = PlanType::ListRef(leaf.clone(), depth);
    crate::builtins::list_declaration(
        "concat_list",
        list_element(&leaf, depth),
        vec![borrowed.clone(), borrowed],
        PlanType::List(leaf, depth),
        span,
    )
}

/// Preserve builtin truthiness for admitted scalars, lists, and hashed collections.
pub fn lower_truth_builtin(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let output = call_destination(builder, destination, PlanType::Bool, span)?;
    if arguments.is_empty() {
        builder.emit(plan_assign(
            output,
            RvalueKind::Use(literal(Constant::Bool(false), span)),
            span,
        ));
        return Ok(());
    }
    if arguments.len() != 1 {
        return Err("unsupported Body IR Bool arity".into());
    }
    let ty = argument_type(builder, arguments, 0, span)?;
    if matches!(ty, PlanType::String | PlanType::StringRef | PlanType::FrozenStr) {
        return text_truth(builder, &arguments[0], output, span);
    }
    if let Some(scalar) = ScalarBuiltin::select(BuiltinFnId::Bool, &ty) {
        let operand = argument_value(builder, arguments, 0, span)?;
        builder
            .claim_declared(scalar.declare(span), span)?
            .emit(builder, vec![operand], output, span)?;
        return Ok(());
    }
    if is_collection(&ty) {
        let receiver = shared_receiver_place(builder, arguments, 0, span)?;
        let reference = borrow_collection(builder, &receiver, false, span)?;
        let length = temporary(builder, PlanType::Int, span);
        collection_call(
            builder,
            &ty,
            "length",
            vec![collection_reference(&ty, false)],
            PlanType::Int,
            vec![reference],
            length.clone(),
            span,
        )?;
        let nonempty = RvalueKind::Binary(
            BinaryOp::NotEqual,
            read_place(length, false, span),
            literal(Constant::Int(0), span),
        );
        builder.emit(plan_assign(output, nonempty, span));
        return Ok(());
    }
    // A lent slice is true when it holds an element, measured in place without a copy.
    if let Some(place) = slice_argument(builder, arguments, 0, span)?
        && let Some((view, element)) = slice_view(builder, &place, span)
    {
        let length = temporary(builder, PlanType::Int, span);
        slice_length(builder, view, &element, length.clone(), span)?;
        let nonempty = RvalueKind::Binary(
            BinaryOp::NotEqual,
            read_place(length, false, span),
            literal(Constant::Int(0), span),
        );
        builder.emit(plan_assign(output, nonempty, span));
        return Ok(());
    }
    if is_list(&ty) {
        let (leaf, depth) = require_list_shape(&ty, "unsupported Body IR Bool list")?;
        let reference = borrowed_list_argument(builder, arguments, 0, false, span)?;
        list_call(
            builder,
            "truth_list",
            list_element(&leaf, depth),
            vec![PlanType::ListRef(leaf, depth)],
            PlanType::Bool,
            vec![reference],
            output,
            span,
        );
        return Ok(());
    }
    Err("unsupported Body IR builtin Bool type".into())
}

/// Test text truthiness through a borrow, releasing any owner materialized only for that borrow.
fn text_truth(
    builder: &mut Builder,
    argument: &ArgumentElement,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let Some(value) = argument.as_one() else {
        return Err("unsupported Body IR Bool spread".into());
    };
    // Legacy's StaticStr constant falls through bool() to true, even for empty text.
    if let SourceOperand::Constant(SourceConstant::FrozenStr(_)) = value {
        builder.emit(plan_assign(
            output,
            RvalueKind::Use(literal(Constant::Bool(true), span)),
            span,
        ));
        return Ok(());
    }
    let incoming = builder.owned.clone();
    let reference = borrow_text_operand(builder, value, span)?;
    let result = output.local;
    let scalar = ScalarBuiltin::select(BuiltinFnId::Bool, &PlanType::StringRef)
        .ok_or("checked text truth has no native operation")?;
    builder
        .claim_declared(scalar.declare(span), span)?
        .emit(builder, vec![reference], output, span)?;
    drop_borrowed_text_temporaries(builder, &incoming, result, span);
    Ok(())
}

/// Bind exponentiation to the checked result carrier, as legacy's `powf` and `pow` do.
pub fn lower_power_operator(
    builder: &mut Builder,
    destination: Place,
    left: &SourceOperand,
    right: &SourceOperand,
    span: &SourceSpan,
) -> Result<(), String> {
    let mut operands = Vec::from(binary_operands(builder, left, right, span, scalar_operator_operand)?);
    let target = place_type(&builder.locals, &destination);
    // A float result is a retained checker fact: legacy converts every numeric operand to that carrier before `powf`,
    // so an `int` exponent and an `f32` base both widen here.
    if matches!(target, PlanType::Float | PlanType::F32 | PlanType::F64) {
        let mut converted = Vec::with_capacity(2);
        for operand in operands {
            let source = value_type(builder, &operand)?;
            if source != target && !numeric_carrier(&source) {
                return Err("unsupported Body IR mixed Pow operands".into());
            }
            converted.push(coerce_numeric_operand(builder, operand, &target, span)?);
        }
        operands = converted;
    } else if target != PlanType::Int && integer_carrier(&target) {
        return lower_exact_integer_power(builder, destination, operands, &target, span);
    }
    emit_power_operator(builder, destination.clone(), operands, span)?;
    validate_exact_float(builder, &destination, span)?;
    Ok(())
}

/// Raise an exact-width integer base through the runtime power for its carrier.
fn lower_exact_integer_power(
    builder: &mut Builder,
    destination: Place,
    operands: Vec<Operand>,
    target: &PlanType,
    span: &SourceSpan,
) -> Result<(), String> {
    // The checked result keeps the base's carrier. Legacy calls that carrier's `pow` with the exponent cast to `u32`;
    // the runtime helper takes an `int` exponent and truncates it the same way.
    let mut operands = operands.into_iter();
    let (Some(base), Some(exponent)) = (operands.next(), operands.next()) else {
        return Err("unsupported Body IR mixed Pow operands".into());
    };
    if value_type(builder, &base)? != *target {
        return Err("unsupported Body IR mixed Pow operands".into());
    }
    let exponent = coerce_numeric_operand(builder, exponent, &PlanType::Int, span)?;
    let declaration = ArithmeticCall::Power
        .declare(target.clone(), span)
        .ok_or("unsupported Body IR sized integer power")?;
    builder
        .claim_declared(declaration, span)?
        .emit(builder, vec![base, exponent], destination, span)?;
    Ok(())
}

/// Borrow one text argument without consuming a caller-owned string.
pub fn text_argument(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    index: usize,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let Some(argument) = arguments.get(index) else {
        return Err("invalid Body IR text argument arity".into());
    };
    match argument.as_one() {
        Some(value) => borrow_text_operand(builder, value, span),
        None => Err("unsupported Body IR text argument spread".into()),
    }
}

/// Select explicit and omitted separators without admitting general Option lowering.
pub fn lower_split_helper(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.is_empty() || arguments.len() > 2 {
        return Err("invalid Body IR str_split arity".into());
    }
    let selected =
        crate::strings::CheckedTextHelper::for_split(arguments).ok_or("unsupported Body IR text argument spread")?;
    let operands = (0..selected.arity())
        .map(|index| text_argument(builder, arguments, index, span))
        .collect::<Result<Vec<_>, _>>()?;
    let output = call_destination(builder, destination, selected.result().clone(), span)?;
    let local = output.local;
    builder
        .claim_declared(selected.declare(span), span)?
        .emit(builder, operands, output, span)?;
    builder.owned.push(local);
    Ok(())
}

/// The two native signatures for joining owned strings, selected by the checked list input's carrier.
#[derive(Clone, Copy)]
pub(crate) enum TextJoinInput {
    /// A synchronous read-only input lends a flat string slice.
    Slice,
    /// An admitted vector is lent intact.
    List,
}

impl TextJoinInput {
    /// Determine the linkage from the checked string list. Only a whole local can lend the native slice.
    pub(crate) fn for_checked_call(
        body: &Body,
        callee: &Callee,
        arguments: &[ArgumentElement],
        generator: impl FnOnce() -> bool,
    ) -> Option<Self> {
        let (Callee::Helper(HelperOp::StrJoin), [separator, values]) = (callee, arguments) else {
            return None;
        };
        separator.as_one()?;
        let SourceOperand::Place(read) = values.as_one()? else {
            return None;
        };
        if !read.place.projection.is_empty() {
            return Some(Self::List);
        }
        let local = read.place.local_id().map(|local| local.index());
        let storage = match read.place.global() {
            Some(global) => &global.ty,
            None => &body.locals.get(local?)?.ty,
        };
        if storage.collection_arguments(CollectionTypeId::List)? != [IncanType::Primitive(IncanPrimitiveType::Str)] {
            return None;
        }
        let Some(parameter) = body
            .params
            .iter()
            .find(|parameter| Some(parameter.local.index()) == local)
        else {
            return Some(Self::List);
        };
        let native = crate::call_arguments::stored_parameter_type_for_frame(
            body,
            parameter,
            PlanType::List(ListLeaf::Str, 1),
            generator(),
        )
        .ok()?;
        match native {
            PlanType::SliceRef(_) => Some(Self::Slice),
            PlanType::List(..) | PlanType::ListRef(..) | PlanType::ListMutRef(..) => Some(Self::List),
            _ => None,
        }
    }

    /// Select the canonical runtime path matching the executable's representation.
    pub(crate) fn path(self) -> &'static str {
        match self {
            Self::Slice => "incan_std_primitives::strings::str_join",
            Self::List => "incan_native_runtime::join_text",
        }
    }

    /// Recover the same concrete contract from an ordered checked runtime row.
    pub(crate) fn for_path(path: &str) -> Option<Self> {
        [Self::Slice, Self::List].into_iter().find(|input| input.path() == path)
    }

    /// Declare the exact vector or instantiated slice call at the checked join site.
    pub(crate) fn declare(self, span: &SourceSpan) -> ExternalFunction {
        let (input, type_arguments) = match self {
            Self::Slice => (PlanType::SliceRef(vec![PlanType::String]), vec![PlanType::StringRef]),
            Self::List => (PlanType::ListRef(ListLeaf::Str, 1), Vec::new()),
        };
        ExternalFunction {
            path: self.path().into(),
            parameters: vec![PlanType::StringRef, input],
            return_type: PlanType::String,
            type_arguments,
            span: span.clone(),
        }
    }
}

/// Join an admitted flat string list, materializing a projected element or slice once before borrowing it. A lent
/// slice of strings is joined in place by the slice join the runtime's vector join calls.
pub fn lower_join_helper(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 2 {
        return Err("invalid Body IR str_join arity".into());
    }
    if let Some(place) = slice_argument(builder, arguments, 1, span)?
        && let Some((view, element)) = slice_view(builder, &place, span)
    {
        if element != PlanType::String {
            return Err("unsupported Body IR str_join element".into());
        }
        let operands = vec![text_argument(builder, arguments, 0, span)?, view];
        let output = call_destination(builder, destination, PlanType::String, span)?;
        let join = TextJoinInput::Slice.declare(span);
        return instantiated_external_call(
            builder,
            &join.path,
            join.type_arguments,
            join.parameters,
            join.return_type,
            operands,
            output,
            span,
        );
    }
    let values = shared_receiver_place(builder, arguments, 1, span)?;
    let (leaf, depth) = require_list_shape(
        &place_type(&builder.locals, &values),
        "unsupported Body IR str_join input",
    )?;
    if leaf != ListLeaf::Str || depth != 1 {
        return Err("unsupported Body IR str_join element".into());
    }
    let operands = vec![
        text_argument(builder, arguments, 0, span)?,
        list_borrow(builder, values, false, span)?,
    ];
    let output = call_destination(builder, destination, PlanType::String, span)?;
    builder
        .claim_declared(TextJoinInput::List.declare(span), span)?
        .emit(builder, operands, output, span)?;
    Ok(())
}

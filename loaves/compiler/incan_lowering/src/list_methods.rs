//! Lower checked list arguments, list methods and builtins, and indexed list mutation.

use incan_lang::lang::surface::iterator_methods::IteratorMethodId;
use incan_lang::lang::surface::list_methods::{ListMethodId, as_str as list_method_name};
use incan_mir_plan_native::{
    CalleeKind, Constant, ExternalFunction, ListLeaf, Operand, OperandKind, Place, PlanType, RvalueKind, SourceSpan,
    UnaryOp, assign as plan_assign,
};
use incan_semantics_core::IncanInputAccess;
use incan_semantics_core::body_ir::{
    ArgumentElement, Constant as SourceConstant, GlobalPlace, Operand as SourceOperand, OwnershipFact,
    Place as SourcePlace, PlaceElem, PlaceOperand, Rvalue,
};

use internal_models_native::namespace_operation_sites::OperationInput;

use crate::builtin_methods::lower_generator_member;
use crate::builtins::{list_call, list_declaration};
use crate::call_arguments::call_argument_operand;
use crate::callable_calls::lower_callable_result;
use crate::calls::emit_instantiated_external;
use crate::carrier_operands::{boundary_operand, element_plan_operand};
use crate::checked_values::{scalar_operand, scalar_place};
use crate::collections::{borrow_collection, is_collection};
use crate::element_borrows::{borrow_element_mut, shared_element_place};
use crate::element_places::is_element_place;
use crate::frame::{
    Builder, drop_owned, external_call, literal, place_type, read_place, temporary, terminate_call, value_type,
};
use crate::frozen_equality::{borrow_frozen_argument, frozen_reference_type};
use crate::frozen_key_probes::frozen_sequence_contains;
use crate::generator_adapters::is_generator_adapter;
use crate::generator_consumers::is_generator_consumer;
use crate::generators::{generator_collect, generator_shape};
use crate::helper_sites::HelperSite;
use crate::layout_types::shared_receiver_type;
use crate::list_iteration::{list_root_place, shared_sequence_receiver};
use crate::list_values::{
    checked_list_argument, element_read, list_base_place, list_borrow, list_index_operand, value_operand,
};
use crate::lists::{list_element, list_shape, require_list_shape};
use crate::model_lists::prefix_place;
use crate::operand_borrows::{borrow_slice_operand, list_slice_declaration, list_slice_view, lower_text_helper};
use crate::options::none_operand;
use crate::plan_indices::table_position;
use crate::sequence_builtins::argument_type;
use crate::slice_inputs::{
    lower_slice_method, slice_argument, slice_element, slice_view, snapshot_slice_place, viewed_list_shape,
};
use crate::static_projections;
use crate::static_storage::{persist_static_value, read_static};

/// A static receiver's identity and the snapshot a method reads or changes before it is committed.
type StaticReceiver = Option<(GlobalPlace, Place)>;

/// Require one retained local receiver before constructing a runtime borrow.
///
/// 1. Check the argument position.
/// 2. Retain its exact local projection, refusing constants and spreads.
/// 3. Read a copy of a lent slice's elements: a construct reaching this vector route has no slice route.
pub fn argument_place(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    index: usize,
    span: &SourceSpan,
) -> Result<Place, String> {
    // 1. Check the argument position.
    let Some(argument) = arguments.get(index) else {
        return Err("invalid Body IR list call arity".into());
    };
    // 2. Retain its exact local projection.
    let place = match argument.as_one() {
        Some(SourceOperand::Place(read)) => list_root_place(builder, &read.place, span)?,
        Some(_) => return Err("unsupported Body IR list receiver constant".into()),
        None => return Err("unsupported Body IR list spread argument".into()),
    };
    // 3. Copy a lent slice for the vector route.
    snapshot_slice_place(builder, place, span)
}

/// Like `argument_place` for a receiver read only through a shared borrow, retaining indexed storage in place.
pub fn shared_receiver_place(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    index: usize,
    span: &SourceSpan,
) -> Result<Place, String> {
    let Some(argument) = arguments.get(index) else {
        return Err("invalid Body IR list call arity".into());
    };
    if let Some(SourceOperand::Place(read)) = argument.as_one()
        && read.fact == OwnershipFact::Borrow
        && is_element_place(builder, &read.place)?
    {
        return match shared_element_place(builder, &read.place, span)? {
            Some(place) => Ok(place),
            None => materialized_receiver(builder, &read.place, span),
        };
    }
    argument_place(builder, arguments, index, span)
}

/// Select the original element storage for a checked exclusive receiver. Whole receivers and temporary owners use
/// the same place selection as other collection arguments.
pub fn exclusive_receiver_place(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    span: &SourceSpan,
) -> Result<Place, String> {
    if let Some(SourceOperand::Place(read)) = arguments.first().and_then(ArgumentElement::as_one)
        && read.fact == OwnershipFact::MutBorrow
        && is_element_place(builder, &read.place)?
    {
        return crate::element_borrows::mutable_element_place(builder, &read.place, span);
    }
    argument_place(builder, arguments, 0, span)
}

/// Read a collection element once into temporary storage, retaining scalar copies and owned receiver values.
pub fn materialized_receiver(builder: &mut Builder, source: &SourcePlace, span: &SourceSpan) -> Result<Place, String> {
    if let Some(item) = element_read(builder, source, span)?
        && let OperandKind::Move(place) | OperandKind::Copy(place) = item.kind
    {
        return Ok(place);
    }
    Err("unsupported Body IR projected non-list receiver".into())
}

/// Materialize exactly one retained argument, refusing a spread before executing it.
pub fn argument_value(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    index: usize,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let Some(argument) = arguments.get(index) else {
        return Err("invalid Body IR list call arity".into());
    };
    match argument.as_one() {
        Some(value) => value_operand(builder, value, span),
        None => Err("unsupported Body IR list spread argument".into()),
    }
}

/// Select the checked destination or a typed temporary for a discarded call.
pub fn call_destination(
    builder: &mut Builder,
    destination: &Option<SourcePlace>,
    ty: PlanType,
    span: &SourceSpan,
) -> Result<Place, String> {
    match destination {
        Some(place) => {
            let root = list_root_place(builder, place, span)?;
            if place_type(&builder.locals, &root) == ty {
                return Ok(root);
            }
            scalar_place(builder, place, span)
        }
        None => Ok(temporary(builder, ty, span)),
    }
}

/// Borrow one checked positional list argument without admitting a spread.
pub fn borrowed_list_argument(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    index: usize,
    mutable: bool,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let Some(argument) = arguments.get(index) else {
        return Err("unsupported Body IR missing list argument".into());
    };
    match argument.as_one() {
        Some(value) => checked_list_argument(builder, value, mutable, span),
        None => Err("unsupported Body IR list argument spread".into()),
    }
}

/// Borrow stored list input or consume owned storage, never copying the complete source.
pub fn lower_list_iter(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 1 {
        return Err("invalid Body IR list iter arguments".into());
    }
    let (leaf, depth) = viewed_list_shape(&argument_type(builder, arguments, 0, span)?)
        .ok_or("unsupported Body IR iter on non-list")?;
    let result = PlanType::Generator(leaf.clone(), depth - 1);
    let output = call_destination(builder, destination, result.clone(), span)?;
    if builder.locals[table_position(output.local)].ty != result {
        return Err("unsupported Body IR list iter destination".into());
    }
    drop_owned(builder, output.local, span);
    let list = PlanType::List(leaf.clone(), depth);
    match arguments[0].as_one() {
        Some(SourceOperand::Place(read)) => {
            let root = list_root_place(builder, &read.place, span)?;
            // A lent slice is already the view the borrowed cursor reads.
            if let Some((view, _)) = slice_view(builder, &root, span) {
                borrowed_list_generator_call(builder, view, &leaf, depth, &output, span)?;
            } else if transfers_list_to_generator(&place_type(&builder.locals, &root), read.fact == OwnershipFact::Move)
            {
                emit_instantiated_external(
                    builder,
                    crate::generator_expressions::list_source_declaration(list, span)?,
                    vec![read_place(root, true, span)],
                    output.clone(),
                )?;
            } else {
                let reference = list_borrow(builder, root, false, span)?;
                borrowed_list_generator_call(builder, reference, &leaf, depth, &output, span)?;
            }
        }
        Some(_) => {
            let owned = argument_value(builder, arguments, 0, span)?;
            emit_instantiated_external(
                builder,
                crate::generator_expressions::list_source_declaration(list, span)?,
                vec![owned],
                output.clone(),
            )?;
        }
        None => return Err("unsupported Body IR list iter spread".into()),
    }
    builder.owned.push(output.local);
    Ok(())
}

/// Whether iterator construction can transfer the vector with no borrow or snapshot.
fn transfers_list_to_generator(source: &PlanType, may_move: bool) -> bool {
    may_move && matches!(source, PlanType::List(..))
}

/// Declare the checked iterator's selected list transfer or exact slice loan.
pub(crate) fn declare_list_generator(
    source: PlanType,
    may_move: bool,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    if transfers_list_to_generator(&source, may_move) {
        externals.push(crate::generator_expressions::list_source_declaration(source, span)?);
        return Ok(());
    }
    let (leaf, depth) = viewed_list_shape(&source).ok_or("checked iterator source has no list shape")?;
    let declaration = borrowed_list_generator_declaration(&leaf, depth, span);
    if slice_element(&source).is_none() {
        let element = list_element(&leaf, depth);
        externals.push(list_slice_declaration(
            PlanType::ListRef(leaf, depth),
            std::slice::from_ref(&element),
            false,
            span,
        )?);
    }
    externals.push(declaration);
    Ok(())
}

/// Convert one checked vector loan to its native slice and construct a lazy cursor without copying the list.
pub fn borrowed_list_generator_call(
    builder: &mut Builder,
    reference: Operand,
    leaf: &ListLeaf,
    depth: i64,
    output: &Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let element = list_element(leaf, depth);
    let slice_reference = list_slice_view(builder, reference, std::slice::from_ref(&element), false, span)?;
    emit_instantiated_external(
        builder,
        borrowed_list_generator_declaration(leaf, depth, span),
        vec![slice_reference],
        output.clone(),
    )
}

/// Use the slice borrower ABI shared by list iteration and lazy expression sources.
fn borrowed_list_generator_declaration(leaf: &ListLeaf, depth: i64, span: &SourceSpan) -> ExternalFunction {
    let element = list_element(leaf, depth);
    ExternalFunction {
        path: "incan_std_primitives::iter::borrowed_list".into(),
        type_arguments: vec![element.clone()],
        parameters: vec![PlanType::SliceRef(vec![element])],
        return_type: PlanType::Generator(leaf.clone(), depth - 1),
        span: span.clone(),
    }
}

/// Lower a checker-selected iterator or generator adapter, consumer, or collection terminal.
pub fn lower_iterator_method(
    builder: &mut Builder,
    method: IteratorMethodId,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let receiver_type = argument_type(builder, arguments, 0, span)?;
    let Some((leaf, depth)) = generator_shape(&receiver_type) else {
        return Err("unsupported Body IR selected iterator Method".into());
    };
    if is_generator_adapter(method) || is_generator_consumer(method) {
        return lower_generator_member(builder, method, arguments, destination, receiver_type, span);
    }
    if method != IteratorMethodId::Collect {
        return Err("unsupported Body IR selected generator Method".into());
    }
    if arguments.len() != 1 {
        return Err("invalid Body IR generator collect arguments".into());
    }
    let receiver = argument_place(builder, arguments, 0, span)?;
    let output = call_destination(builder, destination, PlanType::List(leaf, depth + 1), span)?;
    drop_owned(builder, output.local, span);
    generator_collect(builder, receiver, output.clone(), span)?;
    builder.owned.push(output.local);
    Ok(())
}

/// Borrow the checker-selected runtime bytes receiver as an immutable native byte slice.
pub fn lower_bytes_as_slice(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let receiver_type = argument_type(builder, arguments, 0, span)?;
    let bytes = [
        PlanType::List(ListLeaf::U8, 1),
        PlanType::ListRef(ListLeaf::U8, 1),
        PlanType::ListMutRef(ListLeaf::U8, 1),
    ];
    if arguments.len() != 1 || !bytes.contains(&receiver_type) {
        return Err("invalid Body IR bytes.as_slice receiver or arity".into());
    }
    let Some(value) = arguments[0].as_one() else {
        return Err("invalid Body IR bytes.as_slice spread".into());
    };
    let reference = borrow_slice_operand(builder, value, &[PlanType::U8], false, span)?;
    let output = call_destination(builder, destination, PlanType::SliceRef(vec![PlanType::U8]), span)?;
    builder.emit(plan_assign(output, RvalueKind::Use(reference), span));
    Ok(())
}

/// The runtime helper, receiver exclusivity, result and parameters of one checked list method.
fn list_method_signature(
    method: ListMethodId,
    leaf: &ListLeaf,
    depth: i64,
    arity: usize,
) -> Result<(&'static str, bool, PlanType, Vec<PlanType>), String> {
    let element = list_element(leaf, depth);
    Ok(match method {
        ListMethodId::Clear => ("clear_list", true, PlanType::Unit, Vec::new()),
        ListMethodId::Append => ("append_list", true, PlanType::Unit, vec![element]),
        ListMethodId::Extend => (
            "extend_list",
            true,
            PlanType::Unit,
            vec![PlanType::ListRef(leaf.clone(), depth)],
        ),
        ListMethodId::Pop => ("pop_list", true, element, Vec::new()),
        ListMethodId::Remove => ("remove_list", true, PlanType::Unit, vec![PlanType::Int]),
        ListMethodId::Swap => ("swap_list", true, PlanType::Unit, vec![PlanType::Int, PlanType::Int]),
        ListMethodId::Clone => ("clone_list", false, PlanType::List(leaf.clone(), depth), Vec::new()),
        ListMethodId::Count if arity == 1 => ("length_list", false, PlanType::Int, Vec::new()),
        ListMethodId::Count => ("count_list", false, PlanType::Int, vec![element]),
        ListMethodId::Index => ("index_list", false, PlanType::Int, vec![element]),
        ListMethodId::Contains | ListMethodId::Reserve | ListMethodId::ReserveExact => {
            return Err("unsupported Body IR duplicate typed list dispatch".into());
        }
    })
}

/// Declare the selected vector method's exact ABI and receiver loan.
pub(crate) fn declare_list_method(
    method: ListMethodId,
    leaf: &ListLeaf,
    depth: i64,
    arity: usize,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    if matches!(method, ListMethodId::Reserve | ListMethodId::ReserveExact) && arity == 2 {
        return Ok(ExternalFunction {
            path: format!("alloc::vec::Vec::{}", list_method_name(method)),
            type_arguments: vec![list_element(leaf, depth)],
            parameters: vec![PlanType::ListMutRef(leaf.clone(), depth), PlanType::USize],
            return_type: PlanType::Unit,
            span: span.clone(),
        });
    }
    let (path, mutable, result, inputs) = list_method_signature(method, leaf, depth, arity)?;
    if arity != inputs.len() + 1 {
        return Err(format!("unsupported Body IR list Method arity {method:?}"));
    }
    let receiver = if mutable {
        PlanType::ListMutRef(leaf.clone(), depth)
    } else {
        PlanType::ListRef(leaf.clone(), depth)
    };
    let parameters = std::iter::once(receiver).chain(inputs).collect();
    Ok(crate::builtins::list_declaration(
        path,
        list_element(leaf, depth),
        parameters,
        result,
        span,
    ))
}

/// Move the selected child out of an owned list at its final read. The checked index keeps ordinary list bounds and
/// negative-index behavior. No remaining observer can see the order of the unselected children.
pub fn take_ended_list_item(
    builder: &mut Builder,
    storage: Place,
    index: Operand,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let PlanType::List(leaf, depth) = place_type(&builder.locals, &storage) else {
        return Err("invalid Body IR ownership of final list selection".into());
    };
    let element = list_element(&leaf, depth);
    let reference = PlanType::ListMutRef(leaf.clone(), depth);
    let (swap, _, unit, mut swap_types) = list_method_signature(ListMethodId::Swap, &leaf, depth, 3)?;
    swap_types.insert(0, reference.clone());
    let swapped = temporary(builder, unit.clone(), span);
    let loan = list_borrow(builder, storage.clone(), true, span)?;
    list_call(
        builder,
        swap,
        element.clone(),
        swap_types,
        unit,
        vec![loan, index, literal(Constant::Int(-1), span)],
        swapped,
        span,
    );
    let (pop, _, result, _) = list_method_signature(ListMethodId::Pop, &leaf, depth, 1)?;
    let selected = temporary(builder, result.clone(), span);
    let loan = list_borrow(builder, storage, true, span)?;
    list_call(
        builder,
        pop,
        element,
        vec![reference],
        result,
        vec![loan],
        selected.clone(),
        span,
    );
    Ok(read_place(selected, true, span))
}

/// Lower one checker-selected list operation without interpreting its source or canonical spelling. A lent slice
/// receiver reads through its slice route (`lower_slice_method`).
pub fn lower_list_method(
    builder: &mut Builder,
    method: ListMethodId,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if method == ListMethodId::Clone
        && let [receiver] = arguments
        && let Some(SourceOperand::Place(read)) = receiver.as_one()
        && let Some(global) = read.place.global()
    {
        let value = read_static(builder, &read.place, global, OwnershipFact::Clone, span)?;
        let ty = value_type(builder, &value)?;
        let output = call_destination(builder, destination, ty, span)?;
        builder.emit(plan_assign(output, RvalueKind::Use(value), span));
        return Ok(());
    }
    if method == ListMethodId::Contains {
        return lower_list_helper(builder, false, arguments, destination, span);
    }
    let local = matches!(arguments.first().and_then(ArgumentElement::as_one),
        Some(SourceOperand::Place(read)) if read.place.local_id().is_some());
    let closed = if local {
        Some(checked_list_call(
            builder,
            OperationInput::Primary,
            arguments.len(),
            span,
        )?)
    } else {
        None
    };
    if matches!(method, ListMethodId::Reserve | ListMethodId::ReserveExact) {
        let declaration = if let Some((_, declaration)) = closed {
            declaration
        } else {
            let ty = argument_type(builder, arguments, 0, span)?;
            let (leaf, depth) = require_list_shape(&ty, "invalid Body IR list reservation receiver")?;
            declare_list_method(method, &leaf, depth, arguments.len(), span)?
        };
        return lower_list_reservation(builder, declaration, arguments, destination, span);
    }
    let declaration = if let Some((lent, declaration)) = closed {
        if lent {
            let receiver = slice_argument(builder, arguments, 0, span)?
                .ok_or("checked list recipe expects a lent slice receiver")?;
            return crate::slice_inputs::lower_declared_slice_method(
                builder,
                method,
                receiver,
                arguments,
                destination,
                span,
                declaration,
            );
        }
        declaration
    } else {
        if let Some(receiver) = slice_argument(builder, arguments, 0, span)? {
            return lower_slice_method(builder, method, receiver, arguments, destination, span);
        }
        let receiver_type = argument_type(builder, arguments, 0, span)?;
        let description = format!(
            "unsupported Body IR list Method {method:?} on non-list in {} at {}:{}:{}",
            builder.name, span.file, span.line, span.column,
        );
        let (leaf, depth) = require_list_shape(&receiver_type, &description)?;
        declare_list_method(method, &leaf, depth, arguments.len(), span)?
    };
    let [receiver, parameters @ ..] = declaration.parameters.as_slice() else {
        return Err("unsupported Body IR list method receiver".into());
    };
    let mutable = matches!(receiver, PlanType::ListMutRef(..));
    let mut operands = Vec::with_capacity(parameters.len());
    for (index, parameter) in parameters.iter().enumerate() {
        if method == ListMethodId::Extend {
            operands.push(borrowed_list_argument(builder, arguments, index + 1, false, span)?);
        } else {
            match arguments[index + 1].as_one() {
                Some(value) => {
                    let argument = builder.at_helper_site(HelperSite::Input(index + 1), |builder| {
                        if crate::frame_collection_methods::stores_arguments(
                            internal_models_native::namespace_nominal_records::CheckedCollectionMethod::List(method),
                        ) {
                            return builder.at_helper_site(HelperSite::mutation(span, index), |builder| {
                                boundary_operand(builder, value, parameter, span)
                            });
                        }
                        boundary_operand(builder, value, parameter, span)
                    })?;
                    operands.push(argument);
                }
                None => return Err("unsupported Body IR list method spread argument".into()),
            }
        }
    }
    let output = call_destination(builder, destination, declaration.return_type.clone(), span)?;
    if mutable && let Some(source) = static_projections::mutable_receiver(arguments)? {
        return static_projections::mutate_collection(
            builder,
            source,
            operands,
            output,
            span,
            |frame, receiver, mut operands, output| {
                let reference = list_borrow(frame, receiver, true, span)?;
                operands.insert(0, reference);
                crate::builtins::emit_list_declaration(frame, declaration, operands, output, span);
                Ok(())
            },
        );
    }
    let (reference, cell) = list_method_receiver(builder, arguments, mutable, span)?;
    let mut all_operands = vec![reference];
    all_operands.extend(operands);
    crate::builtins::emit_list_declaration(builder, declaration, all_operands, output, span);
    if mutable && let Some((global, receiver)) = cell {
        persist_static_value(builder, &global, receiver, span)?;
    }
    Ok(())
}

/// Lend the chosen vector ABI before opening its receiver or evaluating any written operand.
fn checked_list_call(
    builder: &Builder,
    input: OperationInput,
    arity: usize,
    span: &SourceSpan,
) -> Result<(bool, ExternalFunction), String> {
    let claim = builder.require_operation(input)?;
    collection_signature(builder, &claim, arity, span)
}

/// Recover a checked collection ABI from the exact selected effect and ordered instructions.
pub(crate) fn collection_signature(
    builder: &Builder,
    claim: &crate::operation_cursor::OperationClaim,
    arity: usize,
    span: &SourceSpan,
) -> Result<(bool, ExternalFunction), String> {
    use incan_mir_plan_native::operation_recipe::{OperationEffect, OperationResult, OperationRoute};

    let recipe = claim.recipe();
    let (receiver, effect) = match &recipe.route {
        OperationRoute::Collection(selection) => (&selection.receiver, selection.effect),
        OperationRoute::Membership(selection) => (&selection.receiver, Some(selection.predicate)),
        _ => {
            return Err(format!(
                "invalid Body IR checked vector method receiver in {} at {}:{}:{}",
                builder.name, span.file, span.line, span.column
            ));
        }
    };
    let OperationResult::Temporary(result) = &recipe.result else {
        return Err("checked vector recipe has no result carrier".into());
    };
    let Some(OperationEffect::Target { callee, .. }) = effect.and_then(|effect| claim.effects().get(effect)) else {
        return Err("checked vector recipe has no native target".into());
    };
    if recipe.operands.len() != arity {
        return Err("checked vector recipe changed the method arity".into());
    }
    let parameters = recipe
        .operands
        .iter()
        .map(|operand| {
            operand
                .ty
                .as_ref()
                .cloned()
                .ok_or("checked vector recipe has no operand carrier".to_owned())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let (path, type_arguments) = match &callee.kind {
        CalleeKind::External(path) => (path.clone(), Vec::new()),
        CalleeKind::Instantiated(path, types) => (path.clone(), types.clone()),
        _ => return Err("checked vector method lost its native signature".into()),
    };
    let lent = matches!(receiver, PlanType::SliceRef(_));
    Ok((
        lent,
        ExternalFunction {
            path,
            type_arguments,
            parameters,
            return_type: result.clone(),
            span: callee.span.clone(),
        },
    ))
}

/// Reserve additional capacity on the actual checked list receiver, preserving the existing int-to-usize contract.
fn lower_list_reservation(
    builder: &mut Builder,
    declaration: ExternalFunction,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 2 {
        return Err("invalid Body IR list reservation arity".into());
    }
    let count = argument_value(builder, arguments, 1, span)?;
    if value_type(builder, &count)? != PlanType::Int {
        return Err("invalid Body IR list reservation count".into());
    }
    let additional = temporary(builder, PlanType::USize, span);
    builder.emit(plan_assign(
        additional.clone(),
        RvalueKind::NumericCast(count, PlanType::Int, PlanType::USize),
        span,
    ));
    let output = call_destination(builder, destination, PlanType::Unit, span)?;
    if let Some(source) = static_projections::mutable_receiver(arguments)? {
        let operands = vec![read_place(additional, false, span)];
        return static_projections::mutate_collection(
            builder,
            source,
            operands,
            output,
            span,
            |frame, receiver, mut operands, output| {
                let reference = list_borrow(frame, receiver, true, span)?;
                operands.insert(0, reference);
                emit_instantiated_external(frame, declaration, operands, output)
            },
        );
    }
    let (reference, cell) = list_method_receiver(builder, arguments, true, span)?;
    emit_instantiated_external(
        builder,
        declaration,
        vec![reference, read_place(additional, false, span)],
        output,
    )?;
    if let Some((global, receiver)) = cell {
        persist_static_value(builder, &global, receiver, span)?;
    }
    Ok(())
}

/// Borrow ordinary receiver storage or a retained static snapshot after argument evaluation.
fn list_method_receiver(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    mutable: bool,
    span: &SourceSpan,
) -> Result<(Operand, StaticReceiver), String> {
    let cell = static_collection_receiver(builder, arguments, mutable, span)?;
    let reference = match &cell {
        Some((_, receiver)) => list_borrow(builder, receiver.clone(), mutable, span)?,
        None => borrowed_list_argument(builder, arguments, 0, mutable, span)?,
    };
    Ok((reference, cell))
}

/// Read static storage after method arguments, retaining exclusive-access authority for a subsequent commit.
pub fn static_collection_receiver(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    mutable: bool,
    span: &SourceSpan,
) -> Result<StaticReceiver, String> {
    let Some(first) = arguments.first() else {
        return Err("invalid Body IR static method arity".into());
    };
    match first.as_one() {
        Some(SourceOperand::Place(read)) => static_place_receiver(builder, read, mutable, span),
        _ => Ok(None),
    }
}

/// Materialize a checked global receiver while retaining its identity for the mutation's commit.
fn static_place_receiver(
    builder: &mut Builder,
    read: &PlaceOperand,
    mutable: bool,
    span: &SourceSpan,
) -> Result<StaticReceiver, String> {
    if read.place.global().is_none() {
        return Ok(None);
    }
    if mutable && read.fact != OwnershipFact::MutBorrow {
        return Err("unsupported Body IR static collection method without mutable borrow fact".into());
    }
    let Some(global) = read.place.global() else {
        return Ok(None);
    };
    let operand = read_static(builder, &read.place, global, read.fact, span)?;
    match operand.kind {
        OperandKind::Move(place) => Ok(Some((global.clone(), place))),
        _ => Err("unsupported Body IR noncollection static method receiver".into()),
    }
}

/// Ask the runtime for one frozen collection's length through a shared reference to it.
#[allow(clippy::too_many_arguments)] // The Incan helper's seven parts of one frozen length read.
pub(crate) fn frozen_length(
    builder: &mut Builder,
    name: &str,
    elements: Vec<PlanType>,
    reference: PlanType,
    value: Operand,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let declaration = frozen_collection_length_declaration(name, elements, reference, span);
    crate::calls::emit_instantiated_external(builder, declaration, vec![value], output)
}

/// The length ABI uses the immutable collection's element types and its exact shared storage.
fn frozen_collection_length_declaration(
    name: &str,
    elements: Vec<PlanType>,
    reference: PlanType,
    span: &SourceSpan,
) -> ExternalFunction {
    let path = match name {
        "FrozenSet" => "incan_native_runtime::frozen_set_length_ref",
        "FrozenDict" => "incan_native_runtime::frozen_dict_length_ref",
        _ => "incan_native_runtime::frozen_list_length_ref",
    };
    ExternalFunction {
        path: path.into(),
        type_arguments: elements,
        parameters: vec![reference],
        return_type: PlanType::Int,
        span: span.clone(),
    }
}

/// Read string, list, and hashed-collection lengths through the legacy runtime contracts, and a lent slice's through
/// the native slice length.
pub fn lower_list_builtin(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 1 {
        return Err("unsupported Body IR len arity".into());
    }
    // A lent slice is measured in place.
    if let Some(place) = slice_argument(builder, arguments, 0, span)? {
        let length = if builder.operation_cursor.is_some() {
            let (lent, declaration) = checked_list_call(builder, OperationInput::Receiver, 1, span)?;
            if !lent
                || declaration.parameters.as_slice() != [place_type(&builder.locals, &place)]
                || declaration.return_type != PlanType::USize
            {
                return Err("checked slice length recipe disagrees with its carrier".into());
            }
            declaration
        } else {
            let element = crate::slice_inputs::slice_element(&place_type(&builder.locals, &place))
                .ok_or("synthetic slice length lost its carrier")?;
            crate::slice_inputs::slice_length_declaration(&element, span)
        };
        let output = call_destination(builder, destination, PlanType::Int, span)?;
        return crate::slice_inputs::emit_slice_length(builder, read_place(place, false, span), length, output, span);
    }
    if let Some(claim) = builder
        .operation_cursor
        .as_ref()
        .and_then(|cursor| cursor.claim(OperationInput::Receiver))
    {
        let (_, declaration) = collection_signature(builder, &claim, 1, span)?;
        return lower_declared_collection_length(builder, arguments, destination, declaration, span);
    }
    // An indexed nested list, such as `len(rows[1])`, is measured through the copy a shared list argument reads.
    if indexes_nested_list(builder, arguments) {
        let element = borrowed_list_argument(builder, arguments, 0, false, span)?;
        return list_length(builder, element, destination, span);
    }
    let ty = argument_type(builder, arguments, 0, span)?;
    if builder.operation_cursor.is_some() && is_positioned_collection_length(&arguments[0], &ty) {
        builder.require_operation(OperationInput::Receiver)?;
        return Err("checked collection length has no usable declaration".into());
    }
    match &ty {
        PlanType::NativeArray(_, count) => {
            let output = call_destination(builder, destination, PlanType::Int, span)?;
            builder.emit(plan_assign(
                output,
                RvalueKind::Use(literal(Constant::Int(*count), span)),
                span,
            ));
            return Ok(());
        }
        PlanType::FrozenCollection(name, elements) => {
            let value = borrow_frozen_argument(builder, &arguments[0], span)?;
            let reference = frozen_reference_type(&ty)?;
            let output = call_destination(builder, destination, PlanType::Int, span)?;
            return frozen_length(builder, name, elements.clone(), reference, value, output, span);
        }
        PlanType::FrozenCollectionRef(name, elements) => {
            // A lent frozen parameter is already the reference the runtime reads.
            let Some(SourceOperand::Place(read)) = arguments[0].as_one() else {
                return Err("unsupported Body IR frozen reference length".into());
            };
            let value = read_place(scalar_place(builder, &read.place, span)?, false, span);
            let output = call_destination(builder, destination, PlanType::Int, span)?;
            return frozen_length(builder, name, elements.clone(), ty.clone(), value, output, span);
        }
        _ => {}
    }
    if ty == PlanType::FrozenBytes {
        return frozen_bytes_length(builder, arguments, destination, span);
    }
    if matches!(ty, PlanType::String | PlanType::StringRef | PlanType::FrozenStr) {
        let helper = crate::strings::CheckedTextHelper::for_operation(incan_semantics_core::body_ir::HelperOp::StrLen)
            .ok_or("checked text length has no native declaration")?;
        return lower_text_helper(builder, helper, arguments, destination, span);
    }
    let receiver = shared_receiver_place(builder, arguments, 0, span)?;
    let storage = place_type(&builder.locals, &receiver);
    let declaration = collection_length_declaration(&storage, span)?.ok_or("unsupported Body IR len on non-list")?;
    let reference = length_receiver(builder, receiver, &declaration, span)?;
    emit_collection_length(builder, declaration, reference, destination, span)
}

/// Match a checked local collection position represented by the native length declaration walk.
fn is_positioned_collection_length(argument: &ArgumentElement, carrier: &PlanType) -> bool {
    let Some(SourceOperand::Place(read)) = argument.as_one() else {
        return false;
    };
    let vector = matches!(
        carrier,
        PlanType::List(..) | PlanType::ListRef(..) | PlanType::ListMutRef(..)
    );
    let hash_table = matches!(
        carrier,
        PlanType::Set(_)
            | PlanType::SetRef(_)
            | PlanType::SetMutRef(_)
            | PlanType::Dict(..)
            | PlanType::DictRef(..)
            | PlanType::DictMutRef(..)
    );
    read.place.local_id().is_some()
        && (vector || hash_table)
        && (read.place.projection.iter().all(|step| {
            matches!(
                step,
                PlaceElem::Field {
                    canonical: Some(_),
                    structural: false,
                    ..
                }
            )
        }) || vector && matches!(read.place.projection.as_slice(), [PlaceElem::Deref]))
}

/// Prepare the checked receiver according to its declared length signature and issue that exact target.
fn lower_declared_collection_length(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    declaration: ExternalFunction,
    span: &SourceSpan,
) -> Result<(), String> {
    if declaration.return_type != PlanType::Int {
        return Err("checked collection length has a mismatched native result".into());
    }
    let receiver = shared_receiver_place(builder, arguments, 0, span)?;
    let reference = length_receiver(builder, receiver, &declaration, span)?;
    if declaration.parameters.as_slice() != [value_type(builder, &reference)?] {
        return Err("checked collection length has a mismatched native receiver".into());
    }
    emit_collection_length(builder, declaration, reference, destination, span)
}

/// Lend the receiver according to the already declared vector or hash table parameter.
fn length_receiver(
    builder: &mut Builder,
    receiver: Place,
    declaration: &ExternalFunction,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if matches!(declaration.parameters.as_slice(), [PlanType::ListRef(..)]) {
        list_borrow(builder, receiver, false, span)
    } else {
        borrow_collection(builder, &receiver, false, span)
    }
}

/// Choose the mutable collection length ABI from the selected value's native storage.
pub(crate) fn collection_length_declaration(
    storage: &PlanType,
    span: &SourceSpan,
) -> Result<Option<ExternalFunction>, String> {
    if let Some((leaf, depth)) = list_shape(storage) {
        Ok(Some(list_length_declaration(leaf, depth, span)))
    } else if matches!(
        storage,
        PlanType::Dict(..)
            | PlanType::DictRef(..)
            | PlanType::DictMutRef(..)
            | PlanType::Set(_)
            | PlanType::SetRef(_)
            | PlanType::SetMutRef(_)
    ) {
        crate::hashed_collections::collection_length_declaration(storage, span).map(Some)
    } else {
        Ok(None)
    }
}

/// Measure a frozen byte string through the runtime's frozen-bytes length helper.
fn frozen_bytes_length(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let Some(value) = arguments[0].as_one() else {
        return Err("unsupported Body IR spread FrozenBytes length".into());
    };
    let operand = scalar_operand(builder, value, span)?;
    let mut output = temporary(builder, PlanType::Int, span);
    if let Some(place) = destination {
        output = scalar_place(builder, place, span)?;
    }
    crate::frame::emit_declared_external(
        builder,
        frozen_bytes_length_declaration(span),
        vec![operand],
        output,
        span,
    );
    Ok(())
}

/// Measure an immutable byte constant without allocating a vector.
fn frozen_bytes_length_declaration(span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        path: "incan_native_runtime::length_frozen_bytes".into(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::FrozenBytes],
        return_type: PlanType::Int,
        span: span.clone(),
    }
}

/// Close the already checked immutable carrier against its native length observation.
pub(crate) fn frozen_length_declaration(ty: &PlanType, span: &SourceSpan) -> Result<Option<ExternalFunction>, String> {
    match ty {
        PlanType::FrozenBytes => Ok(Some(frozen_bytes_length_declaration(span))),
        PlanType::FrozenCollection(name, elements) => Ok(Some(frozen_collection_length_declaration(
            name,
            elements.clone(),
            frozen_reference_type(ty)?,
            span,
        ))),
        PlanType::FrozenCollectionRef(name, elements) => Ok(Some(frozen_collection_length_declaration(
            name,
            elements.clone(),
            ty.clone(),
            span,
        ))),
        _ => Ok(None),
    }
}

/// Recognize one index into a local list of lists, such as `rows[1]`.
fn indexes_nested_list(builder: &Builder, arguments: &[ArgumentElement]) -> bool {
    let Some(SourceOperand::Place(read)) = arguments[0].as_one() else {
        return false;
    };
    if read.place.projection.len() != 1 || !matches!(read.place.projection[0], PlaceElem::Index(_)) {
        return false;
    }
    let Some(local) = read.place.local_id() else {
        return false;
    };
    let slot = table_position(builder.plan_local(local));
    matches!(list_shape(&builder.locals[slot].ty), Some((_, depth)) if depth > 1)
}

/// Read a borrowed list's length through the runtime.
fn list_length(
    builder: &mut Builder,
    reference: Operand,
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let (leaf, depth) = require_list_shape(&value_type(builder, &reference)?, "unsupported Body IR len on non-list")?;
    emit_collection_length(
        builder,
        list_length_declaration(leaf, depth, span),
        reference,
        destination,
        span,
    )
}

/// Emit the previously selected collection length at the caller's result place.
fn emit_collection_length(
    builder: &mut Builder,
    declaration: ExternalFunction,
    reference: Operand,
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let output = call_destination(builder, destination, PlanType::Int, span)?;
    let callee = crate::collections::register_collection_declaration(builder, declaration);
    terminate_call(builder, callee, vec![reference], output, span);
    Ok(())
}

/// Select the length ABI from the exact list element representation and its shared input.
pub(crate) fn list_length_declaration(leaf: ListLeaf, depth: i64, span: &SourceSpan) -> ExternalFunction {
    list_declaration(
        "length_list",
        list_element(&leaf, depth),
        vec![PlanType::ListRef(leaf, depth)],
        PlanType::Int,
        span,
    )
}

/// Borrow both operands for native PartialEq, retaining haystack-first order and explicit negation.
///
/// `x in xs`, `x not in xs` and `xs.contains(x)` all lower here with the same native element equality as list count.
pub fn lower_list_helper(
    builder: &mut Builder,
    negated: bool,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 2 {
        return Err("unsupported Body IR list membership arity".into());
    }
    if crate::declared_membership::lower(builder, negated, arguments, destination, span)? {
        return Ok(());
    }
    if frozen_sequence_contains(builder, negated, arguments, destination, span)? {
        return Ok(());
    }
    // A lent slice is probed in place.
    let receiver = match slice_argument(builder, arguments, 0, span)? {
        Some(place) => place,
        None => shared_sequence_receiver(builder, arguments, span)?,
    };
    let (leaf, depth) = viewed_list_shape(&place_type(&builder.locals, &receiver))
        .ok_or("unsupported Body IR membership on non-list")?;
    let element = list_element(&leaf, depth);
    let declaration = list_contains_declaration(element.clone(), span).map_err(|reason| {
        format!(
            "{reason} in {} membership needle at {}:{}",
            builder.name, span.file, span.line
        )
    })?;
    let needle_type = &declaration.parameters[1];
    let Some(value) = arguments[1].as_one() else {
        return Err("unsupported Body IR list membership needle spread".into());
    };
    let argument = call_argument_operand(builder, value, needle_type, span, false, IncanInputAccess::Inferred)?;
    let slice_reference = match slice_view(builder, &receiver, span) {
        Some((view, _)) => view,
        None => {
            let reference = list_borrow(builder, receiver, false, span)?;
            list_slice_view(builder, reference, std::slice::from_ref(&element), false, span)?
        }
    };
    let output = call_destination(builder, destination, PlanType::Bool, span)?;
    let callee = CalleeKind::Instantiated(declaration.path.clone(), declaration.type_arguments.clone());
    builder.externals.push(declaration);
    lower_callable_result(
        builder,
        callee,
        vec![slice_reference, argument],
        output.clone(),
        PlanType::Bool,
        span,
    )?;
    if negated {
        let value = read_place(output.clone(), false, span);
        builder.emit(plan_assign(output, RvalueKind::Unary(UnaryOp::Not, value), span));
    }
    Ok(())
}

/// Declare the native comparison of one shared needle against a slice of the same element type.
pub(crate) fn list_contains_declaration(element: PlanType, span: &SourceSpan) -> Result<ExternalFunction, String> {
    let needle = shared_receiver_type(element.clone())?;
    let slice = PlanType::SliceRef(vec![element.clone()]);
    Ok(ExternalFunction {
        path: "incan_std_primitives::collections::list_contains".to_owned(),
        type_arguments: vec![element],
        parameters: vec![slice, needle],
        return_type: PlanType::Bool,
        span: span.clone(),
    })
}

/// Write one checked list element through the legacy mutable indexing helper.
pub fn indexed_assignment(
    builder: &mut Builder,
    destination: &SourcePlace,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    indexed_assignment_at(builder, destination, 0, value, span)
}

/// Write one checked list element whose list is reached after `start` structural steps (zero for a bare list).
pub fn indexed_assignment_at(
    builder: &mut Builder,
    destination: &SourcePlace,
    start: usize,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    if destination.projection.len() <= start {
        return Err("unsupported Body IR list assignment without index".into());
    }
    // Materialize the replacement before borrowing storage that its value might itself read.
    let assigned = assignment_value(builder, value, span)?;
    let mut receiver = list_base_place(builder, destination, span)?;
    if start > 0 {
        receiver = prefix_place(builder, destination, start, span)?;
    }
    for slot in start..destination.projection.len() - 1 {
        let index = list_index_operand(builder, destination, slot, span)?;
        receiver = borrow_element_mut(builder, receiver, index, span)?;
    }
    let (leaf, depth) = require_list_shape(
        &place_type(&builder.locals, &receiver),
        "unsupported Body IR indexed assignment on non-list",
    )?;
    let element = list_element(&leaf, depth);
    let argument = match value {
        Rvalue::Use(SourceOperand::Constant(SourceConstant::None)) => none_operand(builder, &element, span)?,
        _ => element_plan_operand(builder, assigned, &element, span)?,
    };
    let subscript = list_index_operand(builder, destination, destination.projection.len() - 1, span)?;
    set_list_element(builder, receiver, subscript, argument, span)
}

/// Replace one evaluated element through the shared native list mutation operation.
pub fn set_list_element(
    builder: &mut Builder,
    receiver: Place,
    subscript: Operand,
    argument: Operand,
    span: &SourceSpan,
) -> Result<(), String> {
    let (leaf, depth) = require_list_shape(
        &place_type(&builder.locals, &receiver),
        "unsupported Body IR indexed assignment on non-list",
    )?;
    let reference = list_borrow(builder, receiver, true, span)?;
    let unit = temporary(builder, PlanType::Unit, span);
    crate::builtins::emit_list_declaration(
        builder,
        set_list_declaration(leaf, depth, span),
        vec![reference, subscript, argument],
        unit,
        span,
    );
    Ok(())
}

/// Declare the existing list replacement runtime for the selected element layout.
pub(crate) fn set_list_declaration(
    leaf: incan_mir_plan_native::ListLeaf,
    depth: i64,
    span: &SourceSpan,
) -> ExternalFunction {
    let element = list_element(&leaf, depth);
    list_declaration(
        "set_list",
        element.clone(),
        vec![PlanType::ListMutRef(leaf, depth), PlanType::Int, element],
        PlanType::Unit,
        span,
    )
}

/// Materialize the checked single value before borrowing its indexing destination mutably.
fn assignment_value(builder: &mut Builder, value: &Rvalue, span: &SourceSpan) -> Result<Operand, String> {
    match value {
        Rvalue::Use(operand) => value_operand(builder, operand, span),
        _ => Err("unsupported Body IR indexed assignment rvalue".into()),
    }
}

//! Lower checked list arguments, list methods and builtins, and indexed list mutation.

use incan_lang::lang::surface::iterator_methods::IteratorMethodId;
use incan_lang::lang::surface::list_methods::{ListMethodId, as_str as list_method_name};
use incan_mir_plan_native::{
    BinaryOp, Constant, ExternalFunction, ListLeaf, Operand, OperandKind, Place, PlanType, RvalueKind, SourceSpan,
    UnaryOp, assign as plan_assign,
};
use incan_semantics_core::IncanInputAccess;
use incan_semantics_core::body_ir::{
    ArgumentElement, Constant as SourceConstant, Operand as SourceOperand, OwnershipFact, Place as SourcePlace,
    PlaceElem, Rvalue,
};

use crate::builtin_methods::lower_generator_member;
use crate::builtins::{list_call, list_declaration};
use crate::call_arguments::call_argument_operand;
use crate::carrier_operands::{boundary_operand, element_plan_operand};
use crate::checked_values::{scalar_operand, scalar_place};
use crate::collections::borrow_collection;
use crate::element_borrows::{borrow_element_mut, shared_element_place};
use crate::element_places::is_element_place;
use crate::frame::{Builder, drop_owned, literal, place_type, read_place, temporary, value_type};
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
use crate::operand_borrows::{borrow_slice_operand, list_slice_view, lower_text_helper};
use crate::options::none_operand;
use crate::plan_indices::table_position;
use crate::sequence_builtins::argument_type;
use crate::slice_inputs::{
    declare_slice_method, lower_slice_method, slice_argument, slice_view, snapshot_slice_place, viewed_list_shape,
};
use crate::static_guards::{guarded_collection, guarded_collection_call};
use crate::static_projections::{self, ObservedList};
use crate::static_storage::read_static;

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
    if let Some(source) = arguments[0].as_one()
        && crate::static_generator_loans::assign_lent(builder, &output, span, |builder| {
            crate::static_generator_loans::source(builder, source, output.local, span)
        })?
    {
        return Ok(());
    }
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
                builder
                    .claim_declared(crate::generator_expressions::list_source_declaration(list, span)?, span)?
                    .emit_result(builder, vec![read_place(root, true, span)], output.clone(), span)?;
            } else {
                let reference = list_borrow(builder, root, false, span)?;
                borrowed_list_generator_call(builder, reference, &leaf, depth, &output, span)?;
            }
        }
        Some(_) => {
            let owned = argument_value(builder, arguments, 0, span)?;
            builder
                .claim_declared(crate::generator_expressions::list_source_declaration(list, span)?, span)?
                .emit_result(builder, vec![owned], output.clone(), span)?;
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
    builder
        .claim_declared(borrowed_list_generator_declaration(leaf, depth, span), span)?
        .emit_result(builder, vec![slice_reference], output.clone(), span)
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
    // ---- An owned snapshot cursor keeps its existing remaining elements ----
    let receiver_type = argument_type(builder, arguments, 0, span)?;
    let (receiver, receiver_type) = if matches!(receiver_type, PlanType::ZipIterator(..)) {
        let source = argument_value(builder, arguments, 0, span)?;
        let declaration = crate::generator_expressions::zip_source_declaration(receiver_type, span)?;
        let ty = declaration.return_type.clone();
        let cursor = temporary(builder, ty.clone(), span);
        builder
            .claim_declared(declaration, span)?
            .emit_result(builder, vec![source], cursor.clone(), span)?;
        builder.owned.push(cursor.local);
        (cursor, ty)
    } else {
        (argument_place(builder, arguments, 0, span)?, receiver_type)
    };
    let Some((leaf, depth)) = generator_shape(&receiver_type) else {
        return Err("unsupported Body IR selected iterator Method".into());
    };

    // ---- Adapters and terminals share one owned cursor ABI ----
    if is_generator_adapter(method) || is_generator_consumer(method) {
        return lower_generator_member(builder, method, arguments, destination, receiver, span);
    }
    if method == IteratorMethodId::Iter {
        if arguments.len() != 1 {
            return Err("invalid Body IR generator iter arguments".into());
        }
        let output = call_destination(builder, destination, receiver_type, span)?;
        if output != receiver {
            drop_owned(builder, output.local, span);
            builder.emit(plan_assign(
                output.clone(),
                RvalueKind::Use(read_place(receiver, true, span)),
                span,
            ));
            builder.owned.push(output.local);
        }
        return Ok(());
    }
    if method != IteratorMethodId::Collect {
        return Err("unsupported Body IR selected generator Method".into());
    }
    if arguments.len() != 1 {
        return Err("invalid Body IR generator collect arguments".into());
    }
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
        ListMethodId::Count
        | ListMethodId::Index
        | ListMethodId::Contains
        | ListMethodId::Reserve
        | ListMethodId::ReserveExact => {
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
    )?;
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
    )?;
    Ok(read_place(selected, true, span))
}

/// Measure a static's list in its storage.
fn observe_list_length(
    builder: &mut Builder,
    list: &ObservedList<'_>,
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let declaration = list_length_declaration(list.leaf.clone(), list.depth, span);
    let output = call_destination(builder, destination, PlanType::Int, span)?;
    static_projections::observe_list(builder, list, declaration, Vec::new(), output, span)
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
    if matches!(method, ListMethodId::Reserve | ListMethodId::ReserveExact) {
        let ty = argument_type(builder, arguments, 0, span)?;
        let (leaf, depth) = require_list_shape(&ty, "invalid Body IR list reservation receiver")?;
        let declaration = declare_list_method(method, &leaf, depth, arguments.len(), span)?;
        return lower_list_reservation(builder, declaration, arguments, destination, span);
    }
    if let Some(receiver) = slice_argument(builder, arguments, 0, span)? {
        return lower_slice_method(builder, method, receiver, arguments, destination, span);
    }
    if method == ListMethodId::Count
        && arguments.len() == 1
        && let Some(list) = static_projections::observed_list(builder, arguments)?
    {
        return observe_list_length(builder, &list, destination, span);
    }
    if matches!(
        (method, arguments.len()),
        (ListMethodId::Count | ListMethodId::Index, 2)
    ) && let Some(list) = static_projections::searched_list(builder, arguments)?
        && let Some(declaration) = declare_slice_method(method, arguments.len(), &list.element(), span)?
        && let Some(value) = arguments[1].as_one()
    {
        let needle = &declaration.parameters[1];
        let needle = call_argument_operand(builder, value, needle, span, false, IncanInputAccess::Inferred)?;
        let output = call_destination(builder, destination, declaration.return_type.clone(), span)?;
        return static_projections::observe_list(builder, &list, declaration, vec![needle], output, span);
    }
    // A search only reads its value, so it borrows the value and reads the list through a slice.
    if method == ListMethodId::Index || method == ListMethodId::Count && arguments.len() == 2 {
        let receiver = shared_sequence_receiver(builder, arguments, span)?;
        let (leaf, depth) = require_list_shape(
            &place_type(&builder.locals, &receiver),
            "unsupported Body IR list search on non-list",
        )?;
        let reference = list_borrow(builder, receiver, false, span)?;
        let view = list_slice_view(builder, reference, &[list_element(&leaf, depth)], false, span)?;
        let (OperandKind::Copy(view) | OperandKind::Move(view)) = view.kind else {
            return Err("invalid Body IR list search view".into());
        };
        return lower_slice_method(builder, method, view, arguments, destination, span);
    }
    let receiver_type = argument_type(builder, arguments, 0, span)?;
    let description = format!(
        "unsupported Body IR list Method {method:?} on non-list in {} at {}:{}:{}",
        builder.name, span.file, span.line, span.column,
    );
    let (leaf, depth) = require_list_shape(&receiver_type, &description)?;
    let declaration = declare_list_method(method, &leaf, depth, arguments.len(), span)?;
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
                        if method == ListMethodId::Append {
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
                crate::builtins::emit_list_declaration(frame, declaration, operands, output, span)?;
                Ok(())
            },
        );
    }
    let mut all_operands = vec![list_method_receiver(builder, arguments, mutable, span)?];
    all_operands.extend(operands);
    crate::builtins::emit_list_declaration(builder, declaration, all_operands, output, span)?;
    Ok(())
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
                frame
                    .claim_declared(declaration, span)?
                    .emit_result(frame, operands, output, span)
            },
        );
    }
    let reference = list_method_receiver(builder, arguments, true, span)?;
    builder.claim_declared(declaration, span)?.emit_result(
        builder,
        vec![reference, read_place(additional, false, span)],
        output,
        span,
    )
}

/// Borrow ordinary receiver storage, or the copy of a static that a read-only method takes, after argument evaluation.
fn list_method_receiver(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    mutable: bool,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if let Some(SourceOperand::Place(read)) = arguments.first().and_then(ArgumentElement::as_one)
        && let Some(global) = read.place.global()
    {
        let operand = read_static(builder, &read.place, global, read.fact, span)?;
        let OperandKind::Move(place) = operand.kind else {
            return Err("unsupported Body IR noncollection static method receiver".into());
        };
        return list_borrow(builder, place, mutable, span);
    }
    borrowed_list_argument(builder, arguments, 0, mutable, span)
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
    builder
        .claim_declared(declaration, span)?
        .emit_result(builder, vec![value], output, span)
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
/// the native slice length. A checker-lent terminal list selection observes its bounds and length without copying
/// elements, including when its root lives behind a static guard.
pub fn lower_list_builtin(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 1 {
        return Err("unsupported Body IR len arity".into());
    }
    if crate::slice_observations::lower_length(builder, arguments, destination, span)? {
        return Ok(());
    }
    // A lent slice is measured in place.
    if let Some(place) = slice_argument(builder, arguments, 0, span)? {
        let element = crate::slice_inputs::slice_element(&place_type(&builder.locals, &place))
            .ok_or("a lent slice has no element carrier")?;
        let length = crate::slice_inputs::slice_length_declaration(&element, span);
        let output = call_destination(builder, destination, PlanType::Int, span)?;
        return crate::slice_inputs::emit_slice_length(builder, read_place(place, false, span), length, output, span);
    }
    if let Some(list) = static_projections::observed_list(builder, arguments)? {
        return observe_list_length(builder, &list, destination, span);
    }
    if let Some(guarded) = guarded_collection(builder, arguments)? {
        let declaration = crate::hashed_collections::collection_length_declaration(&guarded.collection, span)?;
        let output = call_destination(builder, destination, PlanType::Int, span)?;
        return guarded_collection_call(builder, &guarded, declaration, Vec::new(), output, span);
    }
    // An indexed nested list, such as `len(rows[1])`, is measured through the copy a shared list argument reads.
    if indexes_nested_list(builder, arguments) {
        let element = borrowed_list_argument(builder, arguments, 0, false, span)?;
        return list_length(builder, element, destination, span);
    }
    let ty = argument_type(builder, arguments, 0, span)?;
    // A native array or a tuple has its length in its type; the argument was already evaluated into its place.
    let fixed = match &ty {
        PlanType::NativeArray(_, count) => Some(*count),
        PlanType::Tuple(elements) | PlanType::TupleRef(elements) | PlanType::TupleMutRef(elements) => {
            Some(i64::try_from(elements.len()).map_err(|_| "tuple arity exceeds int")?)
        }
        _ => None,
    };
    if let Some(count) = fixed {
        let output = call_destination(builder, destination, PlanType::Int, span)?;
        builder.emit(plan_assign(
            output,
            RvalueKind::Use(literal(Constant::Int(count), span)),
            span,
        ));
        return Ok(());
    }
    if matches!(
        ty,
        PlanType::FrozenBytes | PlanType::FrozenCollection(..) | PlanType::FrozenCollectionRef(..)
    ) {
        let output = call_destination(builder, destination, PlanType::Int, span)?;
        return frozen_value_length(builder, arguments, &ty, output, span);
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

/// Measure the exact frozen receiver without copying its payload, shared by len and is_empty.
fn frozen_value_length(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    ty: &PlanType,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    match ty {
        PlanType::FrozenCollection(name, elements) => {
            let value = borrow_frozen_argument(builder, &arguments[0], span)?;
            let reference = frozen_reference_type(ty)?;
            frozen_length(builder, name, elements.clone(), reference, value, output, span)
        }
        PlanType::FrozenCollectionRef(name, elements) => {
            let Some(SourceOperand::Place(read)) = arguments[0].as_one() else {
                return Err("unsupported Body IR frozen reference length".into());
            };
            let value = read_place(scalar_place(builder, &read.place, span)?, false, span);
            frozen_length(builder, name, elements.clone(), ty.clone(), value, output, span)
        }
        PlanType::FrozenBytes => {
            let Some(value) = arguments[0].as_one() else {
                return Err("unsupported Body IR spread FrozenBytes length".into());
            };
            let operand = scalar_operand(builder, value, span)?;
            builder
                .claim_declared(frozen_bytes_length_declaration(span), span)?
                .emit(builder, vec![operand], output, span)
        }
        _ => Err("invalid Body IR frozen length receiver".into()),
    }
}

/// Test a frozen collection's length in place, using the same single observation as len.
pub(crate) fn lower_frozen_empty(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 1 {
        return Err("invalid Body IR frozen emptiness arity".into());
    }
    let ty = argument_type(builder, arguments, 0, span)?;
    let length = temporary(builder, PlanType::Int, span);
    frozen_value_length(builder, arguments, &ty, length.clone(), span)?;
    let output = call_destination(builder, destination, PlanType::Bool, span)?;
    let empty = RvalueKind::Binary(
        BinaryOp::Equal,
        read_place(length, false, span),
        literal(Constant::Int(0), span),
    );
    builder.emit(plan_assign(output, empty, span));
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
    builder
        .claim_declared(declaration, span)?
        .emit_unowned(builder, vec![reference], output, span)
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
    if frozen_sequence_contains(builder, negated, arguments, destination, span)? {
        return Ok(());
    }
    if let Some(list) = static_projections::searched_list(builder, arguments)? {
        let (declaration, needle) = membership_needle(builder, list.element(), &arguments[1], span)?;
        let output = call_destination(builder, destination, PlanType::Bool, span)?;
        static_projections::observe_list(builder, &list, declaration, vec![needle], output.clone(), span)?;
        negate_membership(builder, negated, output, span);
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
    let (declaration, needle) = membership_needle(builder, element.clone(), &arguments[1], span)?;
    let slice_reference = match slice_view(builder, &receiver, span) {
        Some((view, _)) => view,
        None => {
            let reference = list_borrow(builder, receiver, false, span)?;
            list_slice_view(builder, reference, std::slice::from_ref(&element), false, span)?
        }
    };
    let output = call_destination(builder, destination, PlanType::Bool, span)?;
    builder.claim_declared(declaration, span)?.emit_result(
        builder,
        vec![slice_reference, needle],
        output.clone(),
        span,
    )?;
    negate_membership(builder, negated, output, span);
    Ok(())
}

/// Declare the membership test for lists of `element` and lend it the value it looks for.
fn membership_needle(
    builder: &mut Builder,
    element: PlanType,
    argument: &ArgumentElement,
    span: &SourceSpan,
) -> Result<(ExternalFunction, Operand), String> {
    let declaration = list_contains_declaration(element, span).map_err(|reason| {
        format!(
            "{reason} in {} membership needle at {}:{}",
            builder.name, span.file, span.line
        )
    })?;
    let Some(value) = argument.as_one() else {
        return Err("unsupported Body IR list membership needle spread".into());
    };
    let needle = &declaration.parameters[1];
    let needle = call_argument_operand(builder, value, needle, span, false, IncanInputAccess::Inferred)?;
    Ok((declaration, needle))
}

/// Turn the answer of a membership test around for `not in`.
fn negate_membership(builder: &mut Builder, negated: bool, output: Place, span: &SourceSpan) {
    if negated {
        let value = read_place(output.clone(), false, span);
        builder.emit(plan_assign(output, RvalueKind::Unary(UnaryOp::Not, value), span));
    }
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
    )?;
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

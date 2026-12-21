//! Read, assign, and call methods on sets and dictionaries.

use incan_lang::lang::surface::dict_methods::DictMethodId;
use incan_lang::lang::surface::methods::CLEAR;
use incan_lang::lang::surface::set_methods::SetMethodId;
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::{
    Carrier, Constant, ExternalFunction, Operand, Place, PlanType, Projection, RvalueKind, SourceSpan, UnaryOp,
    assign as plan_assign,
};
use incan_semantics_core::body_ir::{
    AggregateKind, ArgumentElement, DictEntry, Operand as SourceOperand, OwnershipFact, Place as SourcePlace,
    PlaceElem, PlaceOperand, Rvalue,
};

use crate::builtins::{list_call, list_declaration};
use crate::carrier_operands::{element_operand, element_plan_operand};
use crate::collections::{
    begin_collection, borrow_collection, collection_arguments, collection_call, collection_declaration,
    collection_owned, collection_reference, dictionary_method_signature, extend_collection, finish_collection,
    insert_collection, is_collection, is_owned_collection, require_mutable_receiver, transfer_collection,
};
use crate::frame::{Builder, drop_owned, literal, place_type, read_place, temporary};
use crate::list_iteration::{frozen_dictionary_contains, list_root_place, set_constructor_source};
use crate::list_methods::{
    argument_value, call_destination, exclusive_receiver_place, lower_list_helper, shared_receiver_place,
    static_collection_receiver,
};
use crate::list_values::{list_base_place, projected_element_read, value_operand};
use crate::lists::{is_owned_list, list_element, require_list_shape};
use crate::options::carrier_layout;
use crate::options::replace_owned_destination;
use crate::plan_indices::{plan_index, table_position};
use crate::sequence_builtins::argument_type;
use crate::statements::is_nominal_type;
use crate::static_guards::{
    GuardedCollection, GuardedHashMutation, GuardedOperation, guarded_collection, guarded_collection_call,
    guarded_hashed_receiver,
};
use crate::static_projections;
use crate::static_storage::persist_static_value;

/// Materialize a checked collection read while preserving caller-owned bindings.
///
/// Moving a value parameter that uses a shared collection ABI copies its stored value, just as a list parameter does;
/// the caller still owns the borrowed storage.
pub fn collection_value(builder: &mut Builder, read: &PlaceOperand, span: &SourceSpan) -> Result<Operand, String> {
    if !read.place.projection.is_empty() {
        return dictionary_index_read(builder, &read.place, span);
    }
    let place = list_root_place(builder, &read.place, span)?;
    collection_place_value(builder, place, read.fact, span)
}

/// Materialize whole or structurally projected dictionary/set storage using the same checked read policy; projected
/// moves gain no authority over their containing owner.
pub fn collection_place_value(
    builder: &mut Builder,
    place: Place,
    fact: OwnershipFact,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let ty = place_type(&builder.locals, &place);
    let owned = collection_owned(&ty);
    if fact == OwnershipFact::Move && ty == owned {
        return Ok(read_place(place, true, span));
    }
    let shared_move = fact == OwnershipFact::Move && ty != owned;
    if fact != OwnershipFact::Clone && fact != OwnershipFact::Borrow && !shared_move {
        let reason = format!("unsupported Body IR collection value ownership {fact:?} for {ty:?}");
        return Err(format!("{reason} in {} at {}:{}", builder.name, span.line, span.column));
    }
    cloned_collection(builder, place, span)
}

/// Copy a set or dictionary into a new owned temporary that drops when its scope ends.
///
/// A whole local is borrowed, or reborrowed when it is a parameter view; a projected one, such as an enum payload, is
/// owned where it lives and is borrowed in place.
pub fn cloned_collection(builder: &mut Builder, place: Place, span: &SourceSpan) -> Result<Operand, String> {
    let ty = place_type(&builder.locals, &place);
    let owned = collection_owned(&ty);
    let reference = if place.projection == Projection::Whole {
        borrow_collection(builder, &place, false, span)?
    } else {
        if ty != owned {
            return Err("unsupported Body IR projected collection view".into());
        }
        let view = temporary(builder, collection_reference(&ty, false), span);
        builder.emit(plan_assign(view.clone(), RvalueKind::Borrow(place), span));
        read_place(view, false, span)
    };
    let output = temporary(builder, owned.clone(), span);
    collection_call(
        builder,
        &ty,
        "clone",
        vec![collection_reference(&ty, false)],
        owned,
        vec![reference],
        output.clone(),
        span,
    )?;
    Ok(read_place(output, true, span))
}

/// Read checked literal operands and materialize an owned copy when the checker selected Clone.
pub fn collection_assignment(
    builder: &mut Builder,
    destination: Place,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    let local = table_position(destination.local - builder.local_offset - 1);
    collection_assignment_at(builder, destination, local, value, span)
}

/// Keep the checked literal's local while preparing the replacement for a projected destination.
fn collection_assignment_at(
    builder: &mut Builder,
    destination: Place,
    local: usize,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    if destination.projection != Projection::Whole {
        let replacement = temporary(builder, place_type(&builder.locals, &destination), span);
        collection_assignment_at(builder, replacement.clone(), local, value, span)?;
        let operation = RvalueKind::Use(read_place(replacement, true, span));
        replace_owned_destination(builder, destination, operation, span);
        return Ok(());
    }
    match value {
        Rvalue::Use(value) => {
            let argument = assigned_collection_value(builder, &destination, value, span)?;
            transfer_collection(builder, &destination, argument, span)
        }
        Rvalue::Aggregate(kind, elements) => {
            if *kind != AggregateKind::Set {
                return Err("unsupported Body IR non-set collection Aggregate".into());
            }
            let output = begin_collection(builder, &destination, span)?;
            let types = collection_arguments(&builder.locals[table_position(output.local)].ty);
            for (entry, element) in elements.iter().enumerate() {
                match element.as_one() {
                    Some(value) => {
                        let argument = builder.at_helper_site(
                            crate::helper_sites::HelperSite::CollectionElement { local, entry, input: 0 },
                            |builder| element_operand(builder, value, &types[0], span),
                        )?;
                        insert_collection(builder, &output, vec![argument], span)?;
                    }
                    None => {
                        let ArgumentElement::Spread(spread) = element else {
                            return Err("unsupported Body IR set spread".into());
                        };
                        let source = set_constructor_source(builder, &spread.source, span)?;
                        extend_collection(builder, &output, &source, span)?;
                    }
                }
            }
            finish_collection(builder, &destination, output, span);
            Ok(())
        }
        Rvalue::Dict(entries) => {
            let output = begin_collection(builder, &destination, span)?;
            let types = collection_arguments(&builder.locals[table_position(output.local)].ty);
            for (entry, item) in entries.iter().enumerate() {
                match item {
                    DictEntry::Pair(key, value) => {
                        let key_operand = builder.at_helper_site(
                            crate::helper_sites::HelperSite::CollectionElement { local, entry, input: 0 },
                            |builder| element_operand(builder, key, &types[0], span),
                        )?;
                        let item_operand = builder.at_helper_site(
                            crate::helper_sites::HelperSite::CollectionElement { local, entry, input: 1 },
                            |builder| element_operand(builder, value, &types[1], span),
                        )?;
                        insert_collection(builder, &output, vec![key_operand, item_operand], span)?;
                    }
                    DictEntry::Spread(spread) => {
                        let source = value_operand(builder, &spread.source, span)?;
                        extend_collection(builder, &output, &source, span)?;
                    }
                }
            }
            finish_collection(builder, &destination, output, span);
            Ok(())
        }
        _ => Err("unsupported Body IR collection assignment rvalue".into()),
    }
}

/// Read the referent for a checked Clone into an owning slot, preserving reference copies in other contexts.
fn assigned_collection_value(
    builder: &mut Builder,
    destination: &Place,
    value: &SourceOperand,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if let SourceOperand::Place(read) = value
        && read.fact == OwnershipFact::Clone
        && read.place.projection.is_empty()
        && read.place.local_id().is_some()
    {
        let source = list_base_place(builder, &read.place, span)?;
        let source_type = place_type(&builder.locals, &source);
        let destination_type = place_type(&builder.locals, destination);
        if source_type != destination_type && collection_owned(&source_type) == destination_type {
            return collection_place_value(builder, source, read.fact, span);
        }
    }
    value_operand(builder, value, span)
}

/// Declare a shared length read using the exact checked set or dictionary carrier.
pub(crate) fn collection_length_declaration(
    ty: &PlanType,
    span: &SourceSpan,
) -> Result<incan_mir_plan_native::ExternalFunction, String> {
    crate::collections::collection_declaration(ty, "length", vec![collection_reference(ty, false)], PlanType::Int, span)
}

/// Preserve haystack-first membership, copying an indexed collection receiver before its shared read.
pub fn collection_contains(
    builder: &mut Builder,
    negated: bool,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 2 {
        return Err("unsupported Body IR collection membership arity".into());
    }
    if crate::declared_membership::lower(builder, negated, arguments, destination, span)? {
        return Ok(());
    }
    if let PlanType::FrozenCollection(name, _) | PlanType::FrozenCollectionRef(name, _) =
        argument_type(builder, arguments, 0, span)?
    {
        if collections::from_str(&name) == Some(CollectionTypeId::FrozenDict) {
            return frozen_dictionary_contains(builder, arguments, destination, negated, span);
        }
        return lower_list_helper(builder, negated, arguments, destination, span);
    }
    if let Some(guarded) = guarded_collection(builder, arguments)? {
        return guarded_contains(builder, &guarded, negated, arguments, destination, span);
    }
    let receiver = shared_receiver_place(builder, arguments, 0, span)?;
    let ty = place_type(&builder.locals, &receiver);
    let types = collection_arguments(&ty);
    if types.is_empty() {
        return Err("unsupported Body IR collection membership on noncollection".into());
    }
    let argument = argument_value(builder, arguments, 1, span)?;
    let reference = borrow_collection(builder, &receiver, false, span)?;
    let output = call_destination(builder, destination, PlanType::Bool, span)?;
    collection_call(
        builder,
        &ty,
        "contains",
        vec![collection_reference(&ty, false), types[0].clone()],
        PlanType::Bool,
        vec![reference, argument],
        output.clone(),
        span,
    )?;
    if negated {
        negate(builder, output, span);
    }
    Ok(())
}

/// Answer membership in a static's set or dictionary under its guard, after evaluating the needle.
fn guarded_contains(
    builder: &mut Builder,
    guarded: &GuardedCollection,
    negated: bool,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let types = collection_arguments(&guarded.collection);
    if types.is_empty() {
        return Err("unsupported Body IR collection membership on noncollection".into());
    }
    let argument = argument_value(builder, arguments, 1, span)?;
    let output = call_destination(builder, destination, PlanType::Bool, span)?;
    let request = GuardedOperation {
        operation: "contains",
        parameters: vec![types[0].clone()],
        result: PlanType::Bool,
        operands: vec![argument],
    };
    guarded_collection_call(builder, guarded, request, output.clone(), span)?;
    if negated {
        negate(builder, output, span);
    }
    Ok(())
}

/// Replace a boolean answer with its negation.
fn negate(builder: &mut Builder, output: Place, span: &SourceSpan) {
    let value = read_place(output.clone(), false, span);
    builder.emit(plan_assign(output, RvalueKind::Unary(UnaryOp::Not, value), span));
}

/// Clone a checked dictionary element through legacy indexing and error behavior, then read what follows from it.
pub fn dictionary_index_read(
    builder: &mut Builder,
    source: &SourcePlace,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if source.projection.is_empty() {
        return Err("unsupported Body IR dictionary read without key".into());
    }
    let receiver = list_base_place(builder, source, span)?;
    dictionary_value_read(builder, source, receiver, span)
}

/// Look up the place's first key in an already selected dictionary, such as a static's snapshot, then read on.
pub fn dictionary_value_read(
    builder: &mut Builder,
    source: &SourcePlace,
    receiver: Place,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let output = read_dictionary_element(builder, receiver, source, 0, span)?;
    projected_element_read(builder, source, output, 1, span)
}

/// Clone the value the key at projection `slot` selects, through legacy indexing and its missing-key error.
pub fn read_dictionary_element(
    builder: &mut Builder,
    receiver: Place,
    source: &SourcePlace,
    slot: usize,
    span: &SourceSpan,
) -> Result<Place, String> {
    let ty = place_type(&builder.locals, &receiver);
    let types = collection_arguments(&ty);
    if types.len() != 2 {
        return Err("unsupported Body IR set indexing".into());
    }
    let PlaceElem::Index(index) = &source.projection[slot] else {
        return Err("unsupported Body IR dictionary slice or field projection".into());
    };
    let key = value_operand(builder, index, span)?;
    let reference = borrow_collection(builder, &receiver, false, span)?;
    let output = temporary(builder, types[1].clone(), span);
    collection_call(
        builder,
        &ty,
        "get",
        vec![collection_reference(&ty, false), types[0].clone()],
        types[1].clone(),
        vec![reference, key],
        output.clone(),
        span,
    )?;
    // A cloned value that owns storage is a new owner, like a cloned list element; the final read moves it out.
    if is_nominal_type(&types[1])
        || is_owned_list(&types[1])
        || is_owned_collection(&types[1])
        || matches!(types[1], PlanType::Closure(_))
    {
        builder.owned.push(output.local);
    }
    Ok(output)
}

/// Replace dictionary entries after evaluating the source value and retained key.
pub fn dictionary_index_assignment(
    builder: &mut Builder,
    destination: &SourcePlace,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    let receiver = list_base_place(builder, destination, span)?;
    dictionary_entry_assignment(builder, destination, receiver, 0, value, span)
}

/// Insert an evaluated entry into its retained dictionary, including a dictionary reached through a structural field.
pub fn dictionary_entry_assignment(
    builder: &mut Builder,
    destination: &SourcePlace,
    receiver: Place,
    start: usize,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    if destination.projection.len() != start + 1 {
        return Err("unsupported Body IR nested dictionary mutation".into());
    }
    let types = collection_arguments(&place_type(&builder.locals, &receiver));
    if types.len() != 2 {
        return Err("unsupported Body IR set indexing assignment".into());
    }
    let Rvalue::Use(value) = value else {
        return Err("unsupported Body IR dictionary indexed rvalue".into());
    };
    let argument = element_operand(builder, value, &types[1], span)?;
    let PlaceElem::Index(index) = &destination.projection[start] else {
        return Err("unsupported Body IR dictionary mutation projection".into());
    };
    let key = element_operand(builder, index, &types[0], span)?;
    insert_collection(builder, &receiver, vec![key, argument], span)
}

#[path = "declared_hash_method.rs"]
mod declared_method;

/// Lower one checker-selected set operation without interpreting canonical text.
pub fn set_method(
    builder: &mut Builder,
    method: SetMethodId,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if declared_method::lower(builder, arguments, destination, span)? {
        return Ok(());
    }
    match method {
        SetMethodId::Clear => clear_collection(builder, arguments, destination, span),
        SetMethodId::Contains => collection_contains(builder, false, arguments, destination, span),
        SetMethodId::Add => collection_insert_method(builder, "Set.add", arguments, destination, span),
    }
}

/// Lower one checker-selected dictionary operation without interpreting canonical text.
pub fn dictionary_method(
    builder: &mut Builder,
    method: DictMethodId,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if declared_method::lower(builder, arguments, destination, span)? {
        return Ok(());
    }
    if method == DictMethodId::Clear {
        return clear_collection(builder, arguments, destination, span);
    }
    if method == DictMethodId::ContainsKey {
        return collection_contains(builder, false, arguments, destination, span);
    }
    if method == DictMethodId::Insert {
        return collection_insert_method(builder, "Dict.insert", arguments, destination, span);
    }
    // A static's dictionary is read under its guard, so the call copies neither the static nor the dictionary.
    if let Some(guarded) = guarded_collection(builder, arguments)? {
        return guarded_dictionary_method(builder, &guarded, method, arguments, destination, span);
    }
    let receiver = shared_receiver_place(builder, arguments, 0, span)?;
    let ty = place_type(&builder.locals, &receiver);
    if method == DictMethodId::Get && arguments.len() == 2 {
        return optional_dictionary_get(builder, receiver, arguments, destination, span);
    }
    let (operation, parameters, result) = dictionary_method_signature(&ty, method, plan_index(arguments.len()))?;
    let mut operands = Vec::with_capacity(parameters.len());
    for slot in 0..parameters.len() {
        operands.push(argument_value(builder, arguments, slot + 1, span)?);
    }
    let reference = borrow_collection(builder, &receiver, false, span)?;
    let output = call_destination(builder, destination, result.clone(), span)?;
    let mut all_parameters = vec![collection_reference(&ty, false)];
    all_parameters.extend(parameters);
    let mut all_operands = vec![reference];
    all_operands.extend(operands);
    collection_call(
        builder,
        &ty,
        &operation,
        all_parameters,
        result,
        all_operands,
        output,
        span,
    )
}

/// Lower one read-only dictionary operation on a static's dictionary under its guard, after evaluating the operands.
fn guarded_dictionary_method(
    builder: &mut Builder,
    guarded: &GuardedCollection,
    method: DictMethodId,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let types = collection_arguments(&guarded.collection);
    if method == DictMethodId::Get && arguments.len() == 2 {
        let Some(place) = destination else {
            return Err("unsupported Body IR discarded optional dictionary get".into());
        };
        let output = list_root_place(builder, place, span)?;
        let result = optional_get_result(builder, &types, &output)?;
        let key = argument_value(builder, arguments, 1, span)?;
        let found = temporary(builder, result.clone(), span);
        let request = GuardedOperation {
            operation: "optional",
            parameters: vec![types[0].clone()],
            result,
            operands: vec![key],
        };
        guarded_collection_call(builder, guarded, request, found.clone(), span)?;
        replace_optional(builder, output, found, span);
        return Ok(());
    }
    let (operation, parameters, result) =
        dictionary_method_signature(&guarded.collection, method, plan_index(arguments.len()))?;
    let mut operands = Vec::with_capacity(parameters.len());
    for slot in 0..parameters.len() {
        operands.push(argument_value(builder, arguments, slot + 1, span)?);
    }
    let output = call_destination(builder, destination, result.clone(), span)?;
    let request = GuardedOperation {
        operation: &operation,
        parameters,
        result,
        operands,
    };
    guarded_collection_call(builder, guarded, request, output, span)
}

/// Empty the checked hash collection through its existing exclusive receiver.
fn clear_collection(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 1 {
        return Err("unsupported Body IR collection clear arity".into());
    }
    require_mutable_receiver(arguments)?;
    let output = call_destination(builder, destination, PlanType::Unit, span)?;
    if let Some(source) = static_projections::mutable_receiver(arguments)? {
        return static_projections::mutate_collection(
            builder,
            source,
            Vec::new(),
            output,
            span,
            |frame, receiver, _, output| {
                let ty = place_type(&frame.locals, &receiver);
                let reference = borrow_collection(frame, &receiver, true, span)?;
                collection_call(
                    frame,
                    &ty,
                    CLEAR,
                    vec![collection_reference(&ty, true)],
                    PlanType::Unit,
                    vec![reference],
                    output,
                    span,
                )
            },
        );
    }
    if let Some((slot, ty)) = guarded_hashed_receiver(builder, arguments)? {
        GuardedHashMutation::Clear.emit(builder, slot, &ty, Vec::new(), span)?;
        builder.emit(plan_assign(
            output,
            RvalueKind::Use(literal(Constant::Unit, span)),
            span,
        ));
        return Ok(());
    }
    let cell = static_collection_receiver(builder, arguments, true, span)?;
    let receiver = match &cell {
        Some((_, receiver)) => receiver.clone(),
        None => exclusive_receiver_place(builder, arguments, span)?,
    };
    let ty = place_type(&builder.locals, &receiver);
    let reference = borrow_collection(builder, &receiver, true, span)?;
    collection_call(
        builder,
        &ty,
        CLEAR,
        vec![collection_reference(&ty, true)],
        PlanType::Unit,
        vec![reference],
        output,
        span,
    )?;
    if let Some((global, receiver)) = cell {
        persist_static_value(builder, &global, receiver, span)?;
    }
    Ok(())
}

/// Insert the evaluated arguments into a set or dictionary receiver.
///
/// A guarded static is mutated after evaluating the arguments. A legacy static's snapshot is read after the arguments
/// and committed after insertion. A call retained as an expression initializes its checked Unit destination after the
/// mutation; an argument that propagated an error has already returned before this call is lowered.
fn collection_insert_method(
    builder: &mut Builder,
    member: &str,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let types = collection_arguments(&argument_type(builder, arguments, 0, span)?);
    if arguments.len() != types.len() + 1 {
        return Err(format!("unsupported Body IR collection method arity {member}"));
    }
    // Use the shared argument check before creating the short mutable runtime borrow.
    require_mutable_receiver(arguments)?;
    let mut operands = Vec::with_capacity(types.len());
    for (slot, ty) in types.iter().enumerate() {
        operands.push(
            builder.at_helper_site(crate::helper_sites::HelperSite::mutation(span, slot), |builder| {
                let argument = argument_value(builder, arguments, slot + 1, span)?;
                element_plan_operand(builder, argument, ty, span)
            })?,
        );
    }
    let output = call_destination(builder, destination, PlanType::Unit, span)?;
    if let Some(source) = static_projections::mutable_receiver(arguments)? {
        return static_projections::mutate_collection(
            builder,
            source,
            operands,
            output,
            span,
            |frame, receiver, operands, output| {
                insert_collection(frame, &receiver, operands, span)?;
                frame.emit(plan_assign(
                    output,
                    RvalueKind::Use(literal(Constant::Unit, span)),
                    span,
                ));
                Ok(())
            },
        );
    }
    if let Some((slot, ty)) = guarded_hashed_receiver(builder, arguments)? {
        GuardedHashMutation::Insert.emit(builder, slot, &ty, operands, span)?;
        builder.emit(plan_assign(
            output,
            RvalueKind::Use(literal(Constant::Unit, span)),
            span,
        ));
        return Ok(());
    }
    match static_collection_receiver(builder, arguments, true, span)? {
        Some((global, receiver)) => {
            insert_collection(builder, &receiver, operands, span)?;
            persist_static_value(builder, &global, receiver, span)?;
        }
        None => {
            let receiver = exclusive_receiver_place(builder, arguments, span)?;
            insert_collection(builder, &receiver, operands, span)?;
        }
    }
    builder.emit(plan_assign(
        output,
        RvalueKind::Use(literal(Constant::Unit, span)),
        span,
    ));
    Ok(())
}

/// The two operations a positioned collection cursor performs on each poll.
pub(crate) enum CollectionPoll {
    /// Compare the cursor with the checked collection length.
    Length,
    /// Copy the item at the cursor into its checked carrier.
    Item(PlanType),
}

impl CollectionPoll {
    /// Select the runtime operation and complete ABI for the receiver the cursor lends.
    fn signature(self, ty: &PlanType) -> Result<(&'static str, Vec<PlanType>, PlanType), String> {
        let hashed = is_collection(ty);
        let (operation, tail, result) = match self {
            Self::Length => (if hashed { "length" } else { "length_list" }, None, PlanType::Int),
            Self::Item(element) => (if hashed { "nth" } else { "get_list" }, Some(PlanType::Int), element),
        };
        let receiver = if hashed {
            collection_reference(ty, false)
        } else {
            let (leaf, depth) = require_list_shape(ty, "unsupported Body IR nonlist cursor")?;
            PlanType::ListRef(leaf, depth)
        };
        Ok((operation, std::iter::once(receiver).chain(tail).collect(), result))
    }

    /// Contribute the exact checked cursor ABI without opening its executable.
    pub(crate) fn declare(self, ty: &PlanType, span: &SourceSpan) -> Result<ExternalFunction, String> {
        let (operation, parameters, result) = self.signature(ty)?;
        if is_collection(ty) {
            return collection_declaration(ty, operation, parameters, result, span);
        }
        let (leaf, depth) = require_list_shape(ty, "unsupported Body IR nonlist cursor")?;
        Ok(list_declaration(
            operation,
            list_element(&leaf, depth),
            parameters,
            result,
            span,
        ))
    }
}

/// Poll through the runtime ABI already selected by the checked collection's storage.
pub(crate) fn iterable_call(
    builder: &mut Builder,
    ty: &PlanType,
    operation: CollectionPoll,
    operands: Vec<Operand>,
    destination: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let (operation, parameters, result) = operation.signature(ty)?;
    if is_collection(ty) {
        return collection_call(builder, ty, operation, parameters, result, operands, destination, span);
    }
    let (leaf, depth) = require_list_shape(ty, "unsupported Body IR nonlist cursor")?;
    list_call(
        builder,
        operation,
        list_element(&leaf, depth),
        parameters,
        result,
        operands,
        destination,
        span,
    )?;
    Ok(())
}

/// Copy a present value into the checked Option destination, replacing that destination's earlier value.
fn optional_dictionary_get(
    builder: &mut Builder,
    receiver: Place,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let Some(place) = destination else {
        return Err("unsupported Body IR discarded optional dictionary get".into());
    };
    let output = list_root_place(builder, place, span)?;
    let ty = place_type(&builder.locals, &receiver);
    let types = collection_arguments(&ty);
    let result = optional_get_result(builder, &types, &output)?;
    let key = argument_value(builder, arguments, 1, span)?;
    let reference = borrow_collection(builder, &receiver, false, span)?;
    let found = temporary(builder, result.clone(), span);
    collection_call(
        builder,
        &ty,
        "optional",
        vec![collection_reference(&ty, false), types[0].clone()],
        result,
        vec![reference, key],
        found.clone(),
        span,
    )?;
    replace_optional(builder, output, found, span);
    Ok(())
}

/// The checked Option destination's carrier, required to hold exactly the dictionary's value type.
fn optional_get_result(builder: &Builder, types: &[PlanType], output: &Place) -> Result<PlanType, String> {
    let result = builder.locals[table_position(output.local)].ty.clone();
    let (_, declaration) = carrier_layout(builder, &result)?;
    let carrier = "unsupported Body IR optional dictionary get carrier";
    let Some(value_type) = types.get(1) else {
        return Err(carrier.into());
    };
    if declaration.carrier != Carrier::Option || declaration.variants[1].fields != [value_type.clone()] {
        return Err(carrier.into());
    }
    Ok(result)
}

/// Move the found Option into its destination, dropping the destination's earlier value first.
fn replace_optional(builder: &mut Builder, output: Place, found: Place, span: &SourceSpan) {
    drop_owned(builder, output.local, span);
    let local = output.local;
    builder.emit(plan_assign(
        output,
        RvalueKind::Use(read_place(found, true, span)),
        span,
    ));
    builder.owned.push(local);
}

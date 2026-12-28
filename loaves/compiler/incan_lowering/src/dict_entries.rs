//! Set and dictionary writes that search once where the runtime allows it: `set.add` with its answer, `dict.pop` with
//! or without a default, and `dict.setdefault` with the loan of the stored value.
//!
//! Each operation evaluates its arguments first, then takes the receiver's exclusive loan for exactly one runtime call,
//! or changes a static's collection in its storage under the static's guard.
//!
//! `setdefault` chooses how it passes its key from the checked key operand, never at run time. A key at its last use,
//! a constant or a computed key moves into the entry, and a key whose copy is a scalar read is copied in; either way
//! the call searches once. A key the body uses again is lent: the call searches with it and returns the hit, or
//! searches again to insert a copy of the key on a miss, so a hit searches once and a miss copies the key only because
//! it inserts it.

use incan_lang::lang::surface::dict_methods::DictMethodId;
use incan_mir_plan_native::{Carrier, ExternalFunction, Operand, Place, PlanType, RvalueKind, SourceSpan};
use incan_semantics_core::body_ir::{ArgumentElement, Operand as SourceOperand, OwnershipFact, Place as SourcePlace};

use crate::carrier_operands::element_plan_operand;
use crate::collections::{
    borrow_collection, collection_arguments, collection_reference, emit_collection_declaration,
    require_mutable_receiver,
};
use crate::frame::{Builder, drop_owned, read_place, temporary};
use crate::hashed_lookups::KeyProbe;
use crate::list_iteration::list_root_place;
use crate::list_methods::{argument_value, call_destination, exclusive_receiver_place};
use crate::options::carrier_layout;
use crate::plan_indices::table_position;
use crate::sequence_builtins::argument_type;
use crate::static_projections;

/// Insert the set element `set.add(x)` passes and answer whether it was new.
pub(crate) fn set_add(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let set = argument_type(builder, arguments, 0, span)?;
    let [element] = collection_arguments(&set)
        .try_into()
        .map_err(|_| "unsupported Body IR set add on a nonset")?;
    if arguments.len() != 2 {
        return Err("unsupported Body IR set add arity".into());
    }
    require_mutable_receiver(arguments)?;
    let value = builder.at_helper_site(crate::helper_sites::HelperSite::mutation(span, 0), |builder| {
        let argument = argument_value(builder, arguments, 1, span)?;
        element_plan_operand(builder, argument, &element, span)
    })?;
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path: "incan_native_runtime::add_set".into(),
        type_arguments: vec![element.clone()],
        parameters: vec![collection_reference(&set, true), element],
        return_type: PlanType::Bool,
        span: span.clone(),
    };
    let output = call_destination(builder, destination, PlanType::Bool, span)?;
    change_collection(builder, arguments, declaration, vec![value], output, span)
}

/// Lower `pop` or `setdefault`, the dictionary writes that select one entry by its key.
pub(crate) fn dictionary_entry(
    builder: &mut Builder,
    method: DictMethodId,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if method == DictMethodId::SetDefault {
        return dictionary_setdefault(builder, arguments, destination, span);
    }
    dictionary_pop(builder, arguments, destination, span)
}

/// Insert the default `d.setdefault(key, default)` passes when the key is absent, and hand back the exclusive loan of
/// the stored value. The default is evaluated before the call whether or not it is inserted.
fn dictionary_setdefault(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let dictionary = argument_type(builder, arguments, 0, span)?;
    let [key, value] = collection_arguments(&dictionary)
        .try_into()
        .map_err(|_| "unsupported Body IR setdefault on a nondictionary")?;
    require_mutable_receiver(arguments)?;
    if static_projections::mutable_receiver(arguments)?.is_some() {
        return Err(
            "unsupported Body IR setdefault on a static's dict: its loan would outlive the static's guard".into(),
        );
    }
    let (Some(lookup), 3) = (arguments.get(1).and_then(ArgumentElement::as_one), arguments.len()) else {
        return Err("unsupported Body IR setdefault without one key and one default".into());
    };
    let Some(place) = destination else {
        return Err("unsupported Body IR setdefault without its stored value loan".into());
    };
    let output = list_root_place(builder, place, span)?;
    let loan = builder.locals[table_position(output.local)].ty.clone();
    let receiver = collection_reference(&dictionary, true);
    let held = argument_type(builder, arguments, 1, span)? != key;
    let (path, type_arguments, key_parameter, key_operand) = match lent_key(lookup, held, key == PlanType::String) {
        Some(lent) => {
            let probe = KeyProbe::for_key(&key)?;
            let operand = probe.lend(builder, &lent, span)?;
            let type_arguments = vec![key, value.clone(), probe.ty.clone()];
            (
                "incan_native_runtime::setdefault_dict_probed",
                type_arguments,
                probe.reference,
                operand,
            )
        }
        None => {
            let operand = argument_value(builder, arguments, 1, span)?;
            let type_arguments = vec![key.clone(), value.clone()];
            ("incan_native_runtime::setdefault_dict", type_arguments, key, operand)
        }
    };
    let default = argument_value(builder, arguments, 2, span)?;
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path: path.into(),
        type_arguments,
        parameters: vec![receiver, key_parameter, value],
        return_type: loan,
        span: span.clone(),
    };
    change_collection(
        builder,
        arguments,
        declaration,
        vec![key_operand, default],
        output,
        span,
    )
}

/// The key read to lend instead of passing: a key the body reads again, which a pass would copy, or a key the frame
/// only holds as a reference (`held`), such as a text parameter or a key Body IR lent to the call, which a pass would
/// also copy. A text key read as a copy (`text`) would be copied too. An owned key at its last use moves, and a scalar
/// key copies for the cost of a read, so neither is lent.
fn lent_key(key: &SourceOperand, held: bool, text: bool) -> Option<SourceOperand> {
    let SourceOperand::Place(read) = key else {
        return None;
    };
    let lent = held
        || match read.fact {
            OwnershipFact::Clone => true,
            OwnershipFact::Copy => text,
            _ => false,
        };
    if !lent {
        return None;
    }
    let mut lent = read.clone();
    lent.fact = OwnershipFact::Borrow;
    lent.last_use = false;
    Some(SourceOperand::Place(lent))
}

/// Remove the entry `d.pop(key)` or `d.pop(key, default)` selects and hand its value back, moved out of the dict.
fn dictionary_pop(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let dictionary = argument_type(builder, arguments, 0, span)?;
    let [key, value] = collection_arguments(&dictionary)
        .try_into()
        .map_err(|_| "unsupported Body IR dictionary pop on a nondictionary")?;
    require_mutable_receiver(arguments)?;
    let probe = KeyProbe::for_key(&key)?;
    let Some(lookup) = arguments.get(1).and_then(ArgumentElement::as_one) else {
        return Err("unsupported Body IR dictionary pop without one key".into());
    };
    let lent = probe.lend(builder, lookup, span)?;
    let receiver = collection_reference(&dictionary, true);
    let type_arguments = vec![key, value.clone(), probe.ty.clone()];
    match arguments.len() {
        2 => {
            let Some(place) = destination else {
                return Err("unsupported Body IR discarded dictionary pop".into());
            };
            let output = list_root_place(builder, place, span)?;
            let option = optional_value_carrier(builder, &output, &value)?;
            let declaration = ExternalFunction {
                loan_contract: Default::default(),
                path: "incan_native_runtime::pop_dict".into(),
                type_arguments,
                parameters: vec![receiver, probe.reference.clone()],
                return_type: option.clone(),
                span: span.clone(),
            };
            let found = temporary(builder, option, span);
            change_collection(builder, arguments, declaration, vec![lent], found.clone(), span)?;
            replace_owned(builder, output, found, span);
            Ok(())
        }
        3 => {
            let default = argument_value(builder, arguments, 2, span)?;
            let declaration = ExternalFunction {
                loan_contract: Default::default(),
                path: "incan_native_runtime::pop_dict_or".into(),
                type_arguments,
                parameters: vec![receiver, probe.reference.clone(), value.clone()],
                return_type: value.clone(),
                span: span.clone(),
            };
            let output = call_destination(builder, destination, value, span)?;
            change_collection(builder, arguments, declaration, vec![lent, default], output, span)
        }
        _ => Err("unsupported Body IR dictionary pop arity".into()),
    }
}

/// Call one declared runtime write with the receiver's exclusive loan before the evaluated operands: on a local's
/// collection directly, or on a static's collection in its storage under the static's guard.
pub(crate) fn change_collection(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    declaration: ExternalFunction,
    operands: Vec<Operand>,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    if let Some(source) = static_projections::mutable_receiver(arguments)? {
        return static_projections::mutate_collection(
            builder,
            source,
            operands,
            output,
            span,
            |frame, receiver, operands, output| {
                let reference = borrow_collection(frame, &receiver, true, span)?;
                let operands = std::iter::once(reference).chain(operands).collect();
                emit_collection_declaration(frame, declaration, operands, output, span)
            },
        );
    }
    let receiver = exclusive_receiver_place(builder, arguments, span)?;
    let reference = borrow_collection(builder, &receiver, true, span)?;
    let operands = std::iter::once(reference).chain(operands).collect();
    emit_collection_declaration(builder, declaration, operands, output, span)
}

/// The checked `Option` destination's carrier, required to hold exactly the dictionary's value type.
fn optional_value_carrier(builder: &Builder, output: &Place, value: &PlanType) -> Result<PlanType, String> {
    let result = builder.locals[table_position(output.local)].ty.clone();
    let (_, declaration) = carrier_layout(builder, &result)?;
    if declaration.carrier != Carrier::Option || declaration.variants[1].fields != [value.clone()] {
        return Err("unsupported Body IR dictionary pop carrier".into());
    }
    Ok(result)
}

/// Move the produced value into its destination, dropping the destination's earlier value first.
fn replace_owned(builder: &mut Builder, output: Place, produced: Place, span: &SourceSpan) {
    drop_owned(builder, output.local, span);
    let local = output.local;
    builder.emit(incan_mir_plan_native::assign(
        output,
        RvalueKind::Use(read_place(produced, true, span)),
        span,
    ));
    builder.owned.push(local);
}

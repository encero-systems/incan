//! Lazy iterator adapters chained onto an owned generator through the runtime's own Incan iterator surface.

use incan_lang::lang::surface::iterator_methods::IteratorMethodId;
use incan_mir_plan_native::{
    ExternalFunction, ListLeaf, Operand, OperandKind, Place, PlanType, RvalueKind, SourceSpan, TupleElement,
    assign as plan_assign,
};

use crate::frame::{Builder, read_place, temporary, value_type};
use crate::generators::{generator_element, generator_shape};
use crate::plan_indices::table_position;

/// Report whether a checker-selected iterator operation chains a lazy adapter.
pub fn is_generator_adapter(method: IteratorMethodId) -> bool {
    matches!(
        method,
        IteratorMethodId::Take
            | IteratorMethodId::Skip
            | IteratorMethodId::Batch
            | IteratorMethodId::Map
            | IteratorMethodId::Filter
            | IteratorMethodId::TakeWhile
            | IteratorMethodId::SkipWhile
            | IteratorMethodId::FlatMap
            | IteratorMethodId::Chain
            | IteratorMethodId::Enumerate
            | IteratorMethodId::Zip
    )
}

/// Chain a selected lazy adapter without polling its input.
pub fn generator_adapter(
    builder: &mut Builder,
    method: IteratorMethodId,
    source: Operand,
    mut arguments: Vec<Operand>,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let source_type = value_type(builder, &source)?;
    crate::static_generator_loans::retain_result(builder, &source, &output);
    let result = builder.locals[table_position(output.local)].ty.clone();
    let callback_result = match method {
        IteratorMethodId::Map => Some(source_element(&crate::pair_generators::pair_generator_type(
            result.clone(),
        ))?),
        IteratorMethodId::Filter | IteratorMethodId::TakeWhile | IteratorMethodId::SkipWhile => Some(PlanType::Bool),
        IteratorMethodId::FlatMap => {
            let [value] = arguments.as_slice() else {
                return Err("invalid Body IR flat-map callback count".into());
            };
            let signature = crate::closures::callable_signature(&value_type(builder, value)?)?;
            Some(
                signature
                    .last()
                    .ok_or("checked flat-map callback lost its result")?
                    .clone(),
            )
        }
        _ => None,
    };
    if let Some(returned) = callback_result {
        if arguments.len() != 1 {
            return Err("invalid Body IR iterator callback count".into());
        }
        let value = arguments.remove(0);
        let element = source_element(&source_type)?;
        let input = if returned == PlanType::Bool {
            predicate_input(builder, &value, &element)?
        } else {
            element
        };
        arguments.push(crate::generator_callback_inputs::normalize(
            builder,
            value,
            &[input, returned],
            span,
        )?);
    }
    let argument_type = match method {
        IteratorMethodId::Zip
        | IteratorMethodId::Map
        | IteratorMethodId::Filter
        | IteratorMethodId::TakeWhile
        | IteratorMethodId::SkipWhile
        | IteratorMethodId::FlatMap => {
            let [argument] = arguments.as_slice() else {
                return Err("invalid Body IR generator adapter arguments".into());
            };
            let ty = if method == IteratorMethodId::Zip {
                owned_generator(builder, argument)?
            } else {
                value_type(builder, argument)?
            };
            Some(ty)
        }
        _ => None,
    };
    let result =
        crate::static_generator_loans::adapter_result(builder, method, &source_type, argument_type.as_ref(), &output)?;
    let declaration = adapter_declaration(method, source_type, argument_type.as_ref(), result, span)?;
    let frozen_expansion = method == IteratorMethodId::FlatMap && declaration.parameters.len() == 3;
    if declaration.parameters.len() != arguments.len() + 1 + usize::from(frozen_expansion) {
        return Err("invalid Body IR generator adapter arguments".into());
    }
    let mut operands = vec![source];
    for (argument, parameter) in arguments.into_iter().zip(&declaration.parameters[1..]) {
        let value = match parameter {
            PlanType::FunctionPointer(signature) => adapter_callable(builder, argument, signature.clone(), span)?,
            _ if value_type(builder, &argument)? == *parameter => argument,
            _ => return Err("unsupported Body IR generator adapter operand".into()),
        };
        operands.push(value);
    }
    if frozen_expansion {
        operands.push(crate::generator_frozen_reads::reader(
            builder,
            &declaration.parameters[2],
            span,
        )?);
    }
    builder
        .claim_declared(declaration, span)?
        .emit_result(builder, operands, output, span)
}

/// Select the precise adapter ABI from checked storage and the registry method.
pub(crate) fn adapter_declaration(
    method: IteratorMethodId,
    source: PlanType,
    argument: Option<&PlanType>,
    result: PlanType,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    use IteratorMethodId::{Batch, Chain, Enumerate, Filter, FlatMap, Map, Skip, SkipWhile, Take, TakeWhile, Zip};

    if method == FlatMap {
        return flat_map_declaration(source, argument, result, span);
    }
    if method == Map {
        let element = source_element(&source)?;
        let mapped = source_element(&result)?;
        let callback = callback_type(argument, &[element.clone(), mapped.clone()])?;
        return Ok(ExternalFunction {
            loan_contract: Default::default(),
            path: format!("{}::iter::Generator::map", incan_lang::lang::stdlib::facets::PRIMITIVES),
            type_arguments: vec![element, mapped, callback.clone()],
            parameters: vec![source, callback],
            return_type: result,
            span: span.clone(),
        });
    }
    let (leaf, depth) = require_generator(&source)?;
    let element = generator_element(&leaf, depth);
    let unchanged = result == source;
    let mut parameters = vec![source.clone()];
    let mut types = Vec::new();
    let path = match method {
        Take | Skip | Batch => {
            if !(method == Batch && result == PlanType::Generator(leaf, depth + 1) || method != Batch && unchanged) {
                return Err("unsupported Body IR generator count-adapter types".into());
            }
            parameters.push(PlanType::Int);
            types.push(element);
            match method {
                Take => "take_generator",
                Skip => "skip_generator",
                _ => "batch_generator",
            }
            .to_owned()
        }
        Chain if unchanged => {
            parameters.push(source);
            types.push(element);
            "chain_generators".to_owned()
        }
        Zip => {
            let argument = argument.ok_or("checked generator zip lost its second cursor")?;
            return zip_declaration(source, argument.clone(), result, span);
        }
        Enumerate => {
            require_pair_result(&result, TupleElement::Int, pair_component(&element)?)?;
            types.push(element);
            "enumerate_generator".to_owned()
        }
        Filter | TakeWhile | SkipWhile if unchanged => {
            let (callable, form) = predicate_callback(argument, &element)?;
            types.extend([element, callable.clone()]);
            parameters.push(callable);
            format!(
                "{}_{form}_generator",
                incan_lang::lang::surface::iterator_methods::as_str(method)
            )
        }
        _ => return Err("unsupported Body IR generator adapter result or method".into()),
    };
    Ok(ExternalFunction {
        loan_contract: Default::default(),
        path: format!("incan_native_runtime::{path}"),
        type_arguments: types,
        parameters,
        return_type: result,
        span: span.clone(),
    })
}

/// Select the iterator carrier returned by the callback without materializing its expansion.
fn flat_map_declaration(
    source: PlanType,
    argument: Option<&PlanType>,
    result: PlanType,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let element = source_element(&source)?;
    let mapped = source_element(&result)?;
    let signature = crate::closures::callable_signature(argument.ok_or("checked adapter lost its callback")?)?;
    let [_, returned] = signature.as_slice() else {
        return Err("unsupported Body IR generator adapter callable signature".into());
    };
    let callback = callback_type(argument, &[element.clone(), returned.clone()])?;
    let (path, type_arguments, parameters) = if let PlanType::FrozenCollection(name, fields) = returned {
        use incan_lang::lang::types::collections::{CollectionTypeId, from_str};
        let path = match (from_str(name), fields.as_slice()) {
            (Some(CollectionTypeId::FrozenList), [_]) => "flat_map_frozen_list_value_generator",
            (Some(CollectionTypeId::FrozenSet), [_]) => "flat_map_frozen_set_value_generator",
            _ => return Err("invalid Body IR frozen iterable expansion".into()),
        };
        let stored = fields[0].clone();
        if crate::frozen_plan::frozen_read_type(&stored) != mapped {
            return Err("invalid Body IR frozen expansion item type".into());
        }
        let read = PlanType::FunctionPointer(vec![stored.clone(), mapped.clone()]);
        (
            path,
            vec![element, stored, mapped, callback.clone(), read.clone()],
            vec![source, callback, read],
        )
    } else {
        (
            "flat_map_value_generator",
            vec![element, mapped, returned.clone(), callback.clone()],
            vec![source, callback],
        )
    };
    Ok(ExternalFunction {
        loan_contract: Default::default(),
        path: format!("incan_native_runtime::{path}"),
        type_arguments,
        parameters,
        return_type: result,
        span: span.clone(),
    })
}

/// Retain a checked callback's concrete environment representation; only a named item needs pointer reification.
pub(crate) fn callback_type(argument: Option<&PlanType>, expected: &[PlanType]) -> Result<PlanType, String> {
    let argument = argument.ok_or("checked iterator adapter lost its callback")?;
    if crate::closures::callable_signature(argument)? != expected {
        return Err("unsupported Body IR generator adapter callable signature".into());
    }
    Ok(match argument {
        PlanType::FunctionItem(_, signature) => PlanType::FunctionPointer(signature.clone()),
        _ => argument.clone(),
    })
}

/// The input a predicate over this element takes: the element's shared loan when the callback was lent its item
/// (`static_generator_loans::lend_callback`), otherwise the element itself.
pub(crate) fn predicate_input(builder: &Builder, value: &Operand, element: &PlanType) -> Result<PlanType, String> {
    let actual = crate::closures::callable_signature(&value_type(builder, value)?)?;
    Ok(match crate::static_generator_loans::lent_input(element) {
        Some(lent) if actual.first() == Some(&lent) => lent,
        _ => element.clone(),
    })
}

/// Select a predicate's runtime form from its callback: `lent` for one that is lent each item, `value` for one that
/// takes its own copy, as a parameter that keeps its input does.
pub(crate) fn predicate_callback(
    argument: Option<&PlanType>,
    element: &PlanType,
) -> Result<(PlanType, &'static str), String> {
    if let Some(lent) = crate::static_generator_loans::lent_input(element)
        && lent != *element
        && let Some(argument) = argument
        && crate::closures::callable_signature(argument)?.first() == Some(&lent)
    {
        return Ok((callback_type(Some(argument), &[lent, PlanType::Bool])?, "lent"));
    }
    Ok((callback_type(argument, &[element.clone(), PlanType::Bool])?, "value"))
}

/// Pair two owned cursors without advancing either during construction.
pub fn zip_generators(
    builder: &mut Builder,
    first: Operand,
    second: Operand,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let first_type = owned_generator(builder, &first)?;
    let second_type = owned_generator(builder, &second)?;
    let result = builder.locals[table_position(output.local)].ty.clone();
    let declaration = zip_declaration(first_type, second_type, result, span)?;
    builder
        .claim_declared(declaration, span)?
        .emit_result(builder, vec![first, second], output, span)
}

/// Declare the same lazy pair ABI for the selected builtin and iterator method.
pub(crate) fn zip_declaration(
    first: PlanType,
    second: PlanType,
    result: PlanType,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let left = source_element(&first)?;
    let right = source_element(&second)?;
    require_pair_result(&result, pair_component(&left)?, pair_component(&right)?)?;
    Ok(ExternalFunction {
        loan_contract: Default::default(),
        path: "incan_native_runtime::zip_generators".into(),
        type_arguments: vec![left, right],
        parameters: vec![first, second],
        return_type: result,
        span: span.clone(),
    })
}

/// Require the checked adapter output to retain both selected pair components.
fn require_pair_result(result: &PlanType, left: TupleElement, right: TupleElement) -> Result<(), String> {
    if *result != PlanType::Generator(ListLeaf::Tuple(vec![left, right]), 0) {
        return Err("unsupported Body IR generator pair destination".into());
    }
    Ok(())
}

/// Retain the same canonical tuple component layout as source tuples and builtin enumeration.
fn pair_component(element: &PlanType) -> Result<TupleElement, String> {
    crate::tuple_iterators::enumerated_element(element)
}

/// Require a moved, owned generator argument; a borrowed one would be read twice.
fn owned_generator(builder: &Builder, value: &Operand) -> Result<PlanType, String> {
    let ty = value_type(builder, value)?;
    match value.kind {
        OperandKind::Move(_) => {
            source_element(&ty)?;
            Ok(ty)
        }
        _ => Err("unsupported Body IR generator argument without a move".into()),
    }
}

/// Read an owned generator's item layout.
fn require_generator(ty: &PlanType) -> Result<(ListLeaf, i64), String> {
    let Some((leaf, depth)) = generator_shape(ty) else {
        return Err("unsupported Body IR generator adapter result outside generators".into());
    };
    if *ty != PlanType::Generator(leaf.clone(), depth) {
        return Err("unsupported Body IR borrowed generator adapter value".into());
    }
    Ok((leaf, depth))
}

/// Read the element an owned generator yields.
fn source_element(ty: &PlanType) -> Result<PlanType, String> {
    let (leaf, depth) = require_generator(ty)?;
    Ok(generator_element(&leaf, depth))
}

/// Pass a function value as the pointer legacy's adapter calls; a capturing closure keeps its named refusal.
pub fn adapter_callable(
    builder: &mut Builder,
    value: Operand,
    signature: Vec<PlanType>,
    span: &SourceSpan,
) -> Result<Operand, String> {
    match value_type(builder, &value)? {
        PlanType::FunctionPointer(found) => {
            if found != signature {
                return Err(format!(
                    "unsupported Body IR generator adapter callable signature: found {found:?}, expected {signature:?}"
                ));
            }
            Ok(value)
        }
        PlanType::FunctionItem(_, found) => {
            if found != signature {
                return Err(format!(
                    "unsupported Body IR generator adapter callable signature: found {found:?}, expected {signature:?}"
                ));
            }
            let pointer = temporary(builder, PlanType::FunctionPointer(signature), span);
            builder.emit(plan_assign(pointer.clone(), RvalueKind::ReifyFunction(value), span));
            Ok(read_place(pointer, false, span))
        }
        _ => Err("unsupported Body IR generator adapter callable outside function values".into()),
    }
}

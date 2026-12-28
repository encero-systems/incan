//! Generator consumers: `count`, `sum`, `fold`, `reduce`, `any`, `all`, `find` and `for_each` drain an owned
//! generator.

use incan_lang::lang::surface::iterator_methods::IteratorMethodId;
use incan_mir_plan_native::{Carrier, ExternalFunction, ListLeaf, Operand, Place, PlanType, SourceSpan};

use crate::frame::{Builder, value_type};
use crate::generator_adapters::{adapter_callable, callback_type, predicate_callback};
use crate::generators::generator_element;
use crate::options::carrier_layout;
use crate::plan_indices::{plan_index, table_position};

/// Report whether a checker-selected iterator operation drains its receiver into one value.
pub fn is_generator_consumer(method: IteratorMethodId) -> bool {
    matches!(
        method,
        IteratorMethodId::Count
            | IteratorMethodId::Sum
            | IteratorMethodId::Fold
            | IteratorMethodId::Reduce
            | IteratorMethodId::Any
            | IteratorMethodId::All
            | IteratorMethodId::Find
            | IteratorMethodId::ForEach
    )
}

/// Retain the discarded terminal's real accumulator or optional-item layout rather than an integer placeholder.
pub fn consumer_result(
    builder: &Builder,
    method: IteratorMethodId,
    source: &PlanType,
    arguments: &[Operand],
) -> Result<PlanType, String> {
    match method {
        IteratorMethodId::Any | IteratorMethodId::All => Ok(PlanType::Bool),
        IteratorMethodId::ForEach => Ok(PlanType::Unit),
        IteratorMethodId::Fold | IteratorMethodId::Reduce => {
            value_type(builder, arguments.first().ok_or("checked fold lost its accumulator")?)
        }
        IteratorMethodId::Find => {
            let PlanType::Generator(leaf, depth) = source else {
                return Err("invalid Body IR find source".into());
            };
            let (item, _) = found_item(&generator_element(leaf, *depth))?;
            builder
                .intrinsics
                .iter()
                .enumerate()
                .find_map(|(index, declaration)| {
                    (declaration.carrier == Carrier::Option
                        && declaration.variants[1].fields.as_slice() == std::slice::from_ref(&item))
                    .then(|| {
                        PlanType::Enum(
                            incan_mir_plan_native::carrier_index(plan_index(index)),
                            declaration.name.clone(),
                        )
                    })
                })
                .ok_or_else(|| "invalid Body IR find without its checked optional carrier".into())
        }
        IteratorMethodId::Sum if *source == PlanType::Generator(ListLeaf::Float, 0) => Ok(PlanType::Float),
        _ => Ok(PlanType::Int),
    }
}

/// Drain the owned source using the declaration shared with checked frame selection.
pub fn generator_consumer(
    builder: &mut Builder,
    method: IteratorMethodId,
    source: Operand,
    mut arguments: Vec<Operand>,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let source_type = value_type(builder, &source)?;
    let result = builder.locals[table_position(output.local)].ty.clone();
    if method == IteratorMethodId::Find {
        let (_, carrier) = carrier_layout(builder, &result)?;
        let PlanType::Generator(leaf, depth) = &source_type else {
            return Err("invalid Body IR generator find source".into());
        };
        let (item, _) = found_item(&generator_element(leaf, *depth))?;
        if carrier.carrier != Carrier::Option || carrier.variants[1].fields != [item] {
            return Err("unsupported Body IR generator find carrier".into());
        }
    }
    if matches!(method, IteratorMethodId::Fold | IteratorMethodId::Reduce) {
        let initial = arguments.get_mut(0).ok_or("checked fold lost its accumulator")?;
        *initial = crate::carrier_operands::element_plan_operand(builder, initial.clone(), &result, span)?;
    }
    let callback = match method {
        IteratorMethodId::Fold | IteratorMethodId::Reduce => {
            Some((1, vec![result.clone(), generator_item(&source_type)?, result.clone()]))
        }
        IteratorMethodId::Find => {
            let element = generator_item(&source_type)?;
            let value = arguments
                .first()
                .ok_or("invalid Body IR generator callback arguments")?;
            let input = crate::generator_adapters::predicate_input(builder, value, &element)?;
            Some((0, vec![input, PlanType::Bool]))
        }
        IteratorMethodId::Any | IteratorMethodId::All | IteratorMethodId::ForEach => {
            let returned = if method == IteratorMethodId::ForEach {
                PlanType::Unit
            } else {
                PlanType::Bool
            };
            Some((0, vec![generator_item(&source_type)?, returned]))
        }
        _ => None,
    };
    if let Some((index, signature)) = callback {
        if index >= arguments.len() {
            return Err("invalid Body IR generator callback arguments".into());
        }
        let value = arguments.remove(index);
        let value = crate::generator_callback_inputs::normalize(builder, value, &signature, span)?;
        arguments.insert(index, value);
    }
    let argument_types = arguments
        .iter()
        .map(|value| value_type(builder, value))
        .collect::<Result<Vec<_>, _>>()?;
    let declaration = consumer_declaration(method, source_type, &argument_types, result, span)?;
    if declaration.parameters.len() != arguments.len() + 1 {
        return Err("invalid Body IR generator consumer arguments".into());
    }
    let mut operands = vec![source];
    for (argument, parameter) in arguments.into_iter().zip(&declaration.parameters[1..]) {
        let operand = match parameter {
            PlanType::FunctionPointer(signature) => adapter_callable(builder, argument, signature.clone(), span)?,
            _ if value_type(builder, &argument)? == *parameter => argument,
            _ => return Err("unsupported Body IR generator consumer operand".into()),
        };
        operands.push(operand);
    }
    builder
        .claim_declared(declaration, span)?
        .emit_result(builder, operands, output, span)
}

/// Select the precise runtime or Rust trait ABI from the checked owned iterator and result.
pub(crate) fn consumer_declaration(
    method: IteratorMethodId,
    source: PlanType,
    arguments: &[PlanType],
    result: PlanType,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let PlanType::Generator(leaf, depth) = &source else {
        return Err("unsupported Body IR borrowed generator consumer receiver".into());
    };
    let element = generator_element(leaf, *depth);
    let mut parameters = vec![source.clone()];
    let mut type_arguments = Vec::new();
    let path = match method {
        IteratorMethodId::Count => {
            if result != PlanType::Int {
                return Err("invalid Body IR generator count result".into());
            }
            type_arguments.push(element);
            "incan_native_runtime::count_generator"
        }
        IteratorMethodId::Sum if element == PlanType::Float && result == PlanType::Float => {
            type_arguments.extend([PlanType::Float, PlanType::Float, source]);
            "core::iter::Sum::sum"
        }
        IteratorMethodId::Sum if element == PlanType::Int && result == PlanType::Int => {
            "incan_native_runtime::sum_int_generator"
        }
        IteratorMethodId::Fold | IteratorMethodId::Reduce => {
            let callback = callback_type(arguments.get(1), &[result.clone(), element.clone(), result.clone()])?;
            if arguments.first() != Some(&result) {
                return Err("invalid Body IR generator accumulator type".into());
            }
            parameters.extend([result.clone(), callback.clone()]);
            type_arguments.extend([element, result.clone(), callback]);
            "incan_native_runtime::fold_value_generator"
        }
        IteratorMethodId::Find => {
            let (found, lent_source) = found_item(&element)?;
            if lent_source {
                let callback = callback_type(arguments.first(), &[element, PlanType::Bool])?;
                parameters.push(callback.clone());
                type_arguments.extend([found, callback]);
                "incan_native_runtime::find_static_generator"
            } else {
                let (callback, form) = predicate_callback(arguments.first(), &element)?;
                parameters.push(callback.clone());
                type_arguments.extend([element, callback]);
                if form == "lent" {
                    "incan_native_runtime::find_lent_generator"
                } else {
                    "incan_native_runtime::find_value_generator"
                }
            }
        }
        IteratorMethodId::Any | IteratorMethodId::All | IteratorMethodId::ForEach => {
            let returned = if method == IteratorMethodId::ForEach {
                PlanType::Unit
            } else {
                PlanType::Bool
            };
            if result != returned {
                return Err("invalid Body IR generator predicate result".into());
            }
            let callback = callback_type(arguments.first(), &[element.clone(), returned])?;
            parameters.push(callback.clone());
            type_arguments.extend([element, callback]);
            match method {
                IteratorMethodId::Any => "incan_native_runtime::any_value_generator",
                IteratorMethodId::All => "incan_native_runtime::all_value_generator",
                _ => "incan_native_runtime::for_each_value_generator",
            }
        }
        _ => return Err("unsupported Body IR generator consumer element or method".into()),
    };
    Ok(ExternalFunction {
        loan_contract: Default::default(),
        path: path.into(),
        type_arguments,
        parameters,
        return_type: result,
        span: span.clone(),
    })
}

/// The item `find` returns for a generator element, and whether the element is a static's loan. A lent item is found
/// through its loan and returned as an owned copy made while the source cursor and its guard are alive; nothing lent
/// leaves the call. A lent pair has no single owned form yet and is refused in source terms.
fn found_item(element: &PlanType) -> Result<(PlanType, bool), String> {
    if !crate::static_generator_loans::lent_item(element) {
        return Ok((element.clone(), false));
    }
    match crate::explicit_arguments::reference_contract(element) {
        Ok((owned, false)) if !matches!(owned, PlanType::Tuple(_)) => Ok((owned, true)),
        _ => Err("`find` over this generator of a static's items is not supported yet; \
            search a `.clone()` of the static, or `collect()` the generator first"
            .into()),
    }
}

/// Read the concrete element of an owned consumer source without guessing from its terminal result.
fn generator_item(source: &PlanType) -> Result<PlanType, String> {
    let PlanType::Generator(leaf, depth) = source else {
        return Err("invalid Body IR generator consumer source".into());
    };
    Ok(generator_element(leaf, *depth))
}

/// Apply the source fold's explicit init.clone once, independently of whether that source read was its last use.
/// Constant operands have no user-defined Clone hook and materialize their already independent scalar/text value.
pub(crate) fn initial_value(
    builder: &mut Builder,
    value: &incan_semantics_core::body_ir::Operand,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let incan_semantics_core::body_ir::Operand::Place(read) = value else {
        return crate::list_values::value_operand(builder, value, span);
    };
    let mut read = read.clone();
    read.fact = incan_semantics_core::body_ir::OwnershipFact::Clone;
    read.last_use = false;
    crate::list_values::value_operand(builder, &incan_semantics_core::body_ir::Operand::Place(read), span)
}

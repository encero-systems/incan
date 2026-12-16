//! Generator consumers: `count`, `sum`, `fold`, `reduce`, `any`, `all`, `find` and `for_each` drain an owned
//! generator.

use incan_lang::lang::surface::iterator_methods::IteratorMethodId;
use incan_mir_plan_native::{Carrier, ExternalFunction, ListLeaf, Operand, Place, PlanType, SourceSpan};

use crate::calls::emit_instantiated_external;
use crate::frame::{Builder, value_type};
use crate::generator_adapters::adapter_callable;
use crate::generators::generator_element;
use crate::options::carrier_layout;
use crate::plan_indices::table_position;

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

/// Return the result a discarded consumer call still produces; `find`'s carrier comes from its destination.
pub fn consumer_result(method: IteratorMethodId, source: &PlanType) -> PlanType {
    if matches!(method, IteratorMethodId::Any | IteratorMethodId::All) {
        return PlanType::Bool;
    }
    if method == IteratorMethodId::ForEach {
        return PlanType::Unit;
    }
    if method == IteratorMethodId::Sum && *source == PlanType::Generator(ListLeaf::Float, 0) {
        return PlanType::Float;
    }
    PlanType::Int
}

/// Drain the owned source using the declaration shared with checked frame selection.
pub fn generator_consumer(
    builder: &mut Builder,
    method: IteratorMethodId,
    source: Operand,
    arguments: Vec<Operand>,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let source_type = value_type(builder, &source)?;
    let result = builder.locals[table_position(output.local)].ty.clone();
    if method == IteratorMethodId::Find {
        let (_, carrier) = carrier_layout(builder, &result)?;
        if carrier.carrier != Carrier::Option || carrier.variants[1].fields != [PlanType::Int] {
            return Err("unsupported Body IR generator find carrier".into());
        }
    }
    let declaration = consumer_declaration(method, source_type, result, span)?;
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
    emit_instantiated_external(builder, declaration, operands, output)
}

/// Select the precise runtime or Rust trait ABI from the checked owned iterator and result.
pub(crate) fn consumer_declaration(
    method: IteratorMethodId,
    source: PlanType,
    result: PlanType,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let PlanType::Generator(leaf, depth) = &source else {
        return Err("unsupported Body IR borrowed generator consumer receiver".into());
    };
    let default_result = consumer_result(method, &source);
    let mut parameters = vec![source.clone()];
    let mut type_arguments = Vec::new();
    let path = match (method, leaf, depth) {
        (IteratorMethodId::Count, leaf, depth) => {
            type_arguments.push(generator_element(leaf, *depth));
            "incan_native_runtime::count_generator"
        }
        (IteratorMethodId::Sum, ListLeaf::Float, 0) => {
            type_arguments.extend([PlanType::Float, PlanType::Float, source]);
            "core::iter::Sum::sum"
        }
        (IteratorMethodId::Any, ListLeaf::Str, 0) => {
            let pointer = PlanType::FunctionPointer(vec![PlanType::String, PlanType::Bool]);
            type_arguments.push(pointer.clone());
            parameters.push(pointer);
            "incan_native_runtime::any_text_callable_generator"
        }
        (IteratorMethodId::Sum, ListLeaf::Int, 0) => "incan_native_runtime::sum_int_generator",
        (IteratorMethodId::Fold | IteratorMethodId::Reduce, ListLeaf::Int, 0) => {
            let pointer = PlanType::FunctionPointer(vec![PlanType::Int, PlanType::Int, PlanType::Int]);
            parameters.extend([PlanType::Int, pointer]);
            if method == IteratorMethodId::Fold {
                "incan_native_runtime::fold_int_generator"
            } else {
                "incan_native_runtime::reduce_int_generator"
            }
        }
        (
            IteratorMethodId::Any | IteratorMethodId::All | IteratorMethodId::Find | IteratorMethodId::ForEach,
            ListLeaf::Int,
            0,
        ) => {
            let returned = if method == IteratorMethodId::ForEach {
                PlanType::Unit
            } else {
                PlanType::Bool
            };
            parameters.push(PlanType::FunctionPointer(vec![PlanType::Int, returned]));
            match method {
                IteratorMethodId::Any => "incan_native_runtime::any_int_generator",
                IteratorMethodId::All => "incan_native_runtime::all_int_generator",
                IteratorMethodId::Find => "incan_native_runtime::find_int_generator",
                _ => "incan_native_runtime::for_each_int_generator",
            }
        }
        _ => return Err("unsupported Body IR generator consumer element or method".into()),
    };
    if method != IteratorMethodId::Find && result != default_result {
        return Err("unsupported Body IR generator consumer result type".into());
    }
    Ok(ExternalFunction {
        path: path.into(),
        type_arguments,
        parameters,
        return_type: result,
        span: span.clone(),
    })
}

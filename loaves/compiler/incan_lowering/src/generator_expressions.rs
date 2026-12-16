//! Generator expressions as legacy's lazy adapter chain: an eager first source expanded item by item by a step.

use incan_mir_plan_native::{
    Callee, CalleeKind, ExternalFunction, ListLeaf, Operand, Place, PlanType, RvalueKind, SourceSpan,
    assign as plan_assign, tuple_element_type,
};
use incan_semantics_core::body_ir::{GeneratorBody, Operand as SourceOperand, Rvalue, StatementKind};

use crate::closures::closure_capture_type;
use crate::frame::{Builder, read_place, temporary, terminate_call, value_type};
use crate::generators::{generator_element, generator_runtime_call, generator_shape};
use crate::lists::{is_builtin_iteration, is_owned_list, list_element, list_shape};
use crate::plan_indices::table_position;

/// Return the Body IR local the deferred body polls each first-source item into.
///
/// Body IR materializes a builtin iterator from the captured first source, then loops, polling it first; everything
/// after that poll is one item's step. Any other deferred shape keeps a named refusal.
pub fn first_clause_item(body: &GeneratorBody) -> Result<i64, String> {
    if body.stmts.len() != 2 {
        return Err("unsupported Body IR generator expression body shape".into());
    }
    let iterator = source_iterator(body)?;
    let StatementKind::Loop { body: block } = &body.stmts[1].kind else {
        return Err("unsupported Body IR generator expression body shape".into());
    };
    let Some(first) = block.stmts.first() else {
        return Err("unsupported Body IR generator expression without a source poll".into());
    };
    polled_item(&first.kind, iterator)
}

/// Require the builtin iterator materialized from exactly the captured first source.
fn source_iterator(body: &GeneratorBody) -> Result<i64, String> {
    let refusal = "unsupported Body IR generator expression source protocol";
    let StatementKind::Assign { place, rvalue } = &body.stmts[0].kind else {
        return Err(refusal.into());
    };
    if !place.projection.is_empty() || !reads_local(rvalue, i64::from(body.source_local.0)) {
        return Err(refusal.into());
    }
    match place.local_id() {
        Some(local) => Ok(i64::from(local.0)),
        None => Err(refusal.into()),
    }
}

/// Recognize a plain whole read of one Body IR local.
fn reads_local(value: &Rvalue, local: i64) -> bool {
    match value {
        Rvalue::Use(operand) => operand_reads(operand, local),
        _ => false,
    }
}

/// Recognize an operand reading one whole Body IR local.
fn operand_reads(value: &SourceOperand, local: i64) -> bool {
    match value {
        SourceOperand::Place(read) => {
            read.place.projection.is_empty() && read.place.local_id().is_some_and(|found| i64::from(found.0) == local)
        }
        SourceOperand::Constant(_) => false,
    }
}

/// Read the builtin poll of the source iterator into one whole item local.
fn polled_item(kind: &StatementKind, iterator: i64) -> Result<i64, String> {
    let refusal = "unsupported Body IR generator expression source poll";
    let StatementKind::IterNext {
        destination,
        iterator: polled,
        protocol,
    } = kind
    else {
        return Err("unsupported Body IR generator expression without a source poll".into());
    };
    if !is_builtin_iteration(protocol) || !destination.projection.is_empty() || !operand_reads(polled, iterator) {
        return Err(refusal.into());
    }
    match destination.local_id() {
        Some(local) => Ok(i64::from(local.0)),
        None => Err(refusal.into()),
    }
}

/// Hand the eagerly evaluated first source to the chain as an owned generator.
///
/// Lists and sets yield their owned snapshots, and builtin `zip` over lists yields its snapshot's pairs.
pub fn source_generator(builder: &mut Builder, value: Operand, span: &SourceSpan) -> Result<Operand, String> {
    let ty = value_type(builder, &value)?;
    match &ty {
        PlanType::Set(leaf) => {
            let result = PlanType::Generator(leaf.clone(), 0);
            let element = generator_element(leaf, 0);
            return owned_source(builder, "set_generator", element, ty.clone(), result, value, span);
        }
        PlanType::ZipIterator(left, right) => {
            let result = PlanType::Generator(ListLeaf::Tuple(vec![(**left).clone(), (**right).clone()]), 0);
            let output = temporary(builder, result.clone(), span);
            let path = "incan_native_runtime::zip_lists_generator";
            let types = vec![tuple_element_type(left), tuple_element_type(right)];
            builder.externals.push(ExternalFunction {
                path: path.into(),
                type_arguments: types.clone(),
                parameters: vec![ty.clone()],
                return_type: result,
                span: span.clone(),
            });
            terminate_call(
                builder,
                CalleeKind::Instantiated(path.into(), types),
                vec![value],
                output.clone(),
                span,
            );
            builder.owned.push(output.local);
            return Ok(read_place(output, true, span));
        }
        _ => {}
    }
    if let Some((leaf, depth)) = generator_shape(&ty) {
        if ty != PlanType::Generator(leaf, depth) {
            return Err("unsupported Body IR borrowed generator expression source".into());
        }
        return Ok(value);
    }
    let Some((leaf, depth)) = list_shape(&ty) else {
        return Err("unsupported Body IR generator expression source".into());
    };
    if ty != PlanType::List(leaf.clone(), depth) {
        return Err("unsupported Body IR borrowed generator expression source".into());
    }
    let declaration = list_source_declaration(ty, span)?;
    let output = temporary(builder, declaration.return_type.clone(), span);
    crate::calls::emit_instantiated_external(builder, declaration, vec![value], output.clone())?;
    builder.owned.push(output.local);
    Ok(read_place(output, true, span))
}

/// Declare the lazy native cursor over one independently owned vector.
pub(crate) fn list_source_declaration(ty: PlanType, span: &SourceSpan) -> Result<ExternalFunction, String> {
    let PlanType::List(leaf, depth) = &ty else {
        return Err("unsupported Body IR borrowed generator expression source".into());
    };
    Ok(ExternalFunction {
        path: "incan_native_runtime::list_generator".into(),
        type_arguments: vec![list_element(leaf, *depth)],
        return_type: PlanType::Generator(leaf.clone(), depth - 1),
        parameters: vec![ty],
        span: span.clone(),
    })
}

/// Wrap one owned collection snapshot in its runtime generator, owned by the frame until the chain consumes it.
fn owned_source(
    builder: &mut Builder,
    name: &str,
    element: PlanType,
    ty: PlanType,
    result: PlanType,
    value: Operand,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let output = temporary(builder, result.clone(), span);
    generator_runtime_call(
        builder,
        name,
        element,
        vec![ty],
        result,
        vec![value],
        output.clone(),
        span,
    );
    builder.owned.push(output.local);
    Ok(read_place(output, true, span))
}

/// A compiled step value and the checked ABI that selects its exact native chain.
pub(crate) struct GeneratorStepInput {
    pub(crate) item: PlanType,
    pub(crate) captures: bool,
    pub(crate) operand: Operand,
}

/// Read the first or later clause's checked item storage, and verify that the source can supply it.
pub(crate) fn checked_step_item(builder: &Builder, binding: i64, source: &Operand) -> Result<PlanType, String> {
    let checked = builder
        .locals
        .get(table_position(binding + 1 + builder.local_offset))
        .ok_or("unsupported Body IR generator expression item binding")?;
    let Some((leaf, depth)) = generator_shape(&value_type(builder, source)?) else {
        return Err("invalid native generator expression source".into());
    };
    if checked.ty != generator_element(&leaf, depth) {
        return Err("unsupported Body IR generator expression item binding".into());
    }
    Ok(checked.ty.clone())
}

/// Name the runtime chain family for a first-source item the step takes by value.
///
/// A tuple, owned list, or model item uses the chain generic over its item, preserving the step's by-value ownership.
fn item_family(item: &PlanType) -> Result<&'static str, String> {
    match item {
        PlanType::Int => Ok("int"),
        PlanType::Float => Ok("float"),
        PlanType::Bool => Ok("bool"),
        PlanType::String => Ok("str"),
        PlanType::Tuple(_) | PlanType::Model(..) => Ok("item"),
        _ if is_owned_list(item) => Ok("item"),
        _ => Err(
            "unsupported Body IR generator expression item outside scalars, text, tuples, owned lists and models"
                .into(),
        ),
    }
}

/// Admit reusable step captures: Copy scalars and function pointers, or owned text, list, callable and zip snapshots.
///
/// Owned values are cloned out of the environment for each call, because the step runs once per item. A zip clone
/// preserves both cursors without polling; borrowed zip handles and arbitrary generators remain refused.
pub fn step_capture_type(ty: &PlanType) -> bool {
    match ty {
        PlanType::Model(..) => false,
        PlanType::FunctionPointer(_) | PlanType::Closure(_) | PlanType::ZipIterator(..) => true,
        PlanType::Tuple(elements) => {
            // Destructured loop items remain bound as a tuple in each nested step. Only scalar Copy tuples cross here.
            elements.iter().all(|element| {
                let item = tuple_element_type(element);
                match item {
                    PlanType::Tuple(_) => step_capture_type(&item),
                    _ => closure_capture_type(&item, false) && item != PlanType::String,
                }
            })
        }
        _ => closure_capture_type(ty, false) || is_owned_list(ty),
    }
}

/// Reify the lifted step as the function pointer a capture-free chain calls.
pub fn step_pointer(builder: &mut Builder, step: &str, signature: Vec<PlanType>, span: &SourceSpan) -> Operand {
    let function = temporary(
        builder,
        PlanType::FunctionItem(step.to_owned(), signature.clone()),
        span,
    );
    let item = Callee {
        kind: CalleeKind::Planned(step.to_owned()),
        span: span.clone(),
    };
    builder.emit(plan_assign(function.clone(), RvalueKind::FunctionItem(item), span));
    let pointer = temporary(builder, PlanType::FunctionPointer(signature), span);
    builder.emit(plan_assign(
        pointer.clone(),
        RvalueKind::ReifyFunction(read_place(function, false, span)),
        span,
    ));
    read_place(pointer, false, span)
}

/// Expand the source through the step; nothing is polled until a consumer asks.
///
/// A scalar item's capture-free step is the function pointer legacy's own chain calls. A text item's step, or one
/// holding captures in its boxed environment, goes through the chain that takes any callable of the item. A tuple or
/// owned list item's step goes through the callable chain generic over the item, preserving a boxed environment's
/// exact by-value signature as well as a capture-free function pointer.
pub(crate) fn construct_chain(
    builder: &mut Builder,
    source: Operand,
    step: GeneratorStepInput,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let GeneratorStepInput {
        item,
        captures,
        operand: step,
    } = step;
    let result = builder.locals[table_position(output.local)].ty.clone();
    let source_type = value_type(builder, &source)?;
    let declaration = chain_declaration(item, captures, source_type, result, span)?;
    crate::calls::emit_instantiated_external(builder, declaration, vec![source, step], output)
}

/// Declare a native chain from its checked item, adapter and output carriers.
pub(crate) fn chain_declaration(
    item: PlanType,
    captures: bool,
    source: PlanType,
    result: PlanType,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let family = item_family(&item)?;
    let Some((leaf, depth)) = generator_shape(&result) else {
        return Err("unsupported Body IR generator expression type".into());
    };
    let element = generator_element(&leaf, depth);
    let signature = vec![item.clone(), result.clone()];
    let callable = if captures {
        PlanType::Closure(signature)
    } else {
        PlanType::FunctionPointer(signature)
    };
    let (path, type_arguments) = if family == "item" {
        (
            "incan_native_runtime::item_callable_step_generator".to_owned(),
            vec![item, element, callable.clone()],
        )
    } else if !captures && family != "str" {
        (format!("incan_native_runtime::{family}_step_generator"), vec![element])
    } else {
        (
            format!("incan_native_runtime::{family}_callable_step_generator"),
            vec![element, callable.clone()],
        )
    };
    Ok(ExternalFunction {
        path,
        type_arguments,
        parameters: vec![source, callable],
        return_type: result,
        span: span.clone(),
    })
}

/// Build a step's return value: a generator over its one accepted element, or an empty one for a filtered item.
///
/// The value moves straight into the return slot, so it never joins the frame's owners.
pub fn step_result(builder: &mut Builder, accepted: Option<Operand>, span: &SourceSpan) -> Result<Operand, String> {
    let result = builder.locals[0].ty.clone();
    let declaration = step_result_declaration(result, accepted.is_some(), span)?;
    if let Some(value) = &accepted
        && declaration.parameters.as_slice() != [value_type(builder, value)?]
    {
        return Err("unsupported Body IR generator expression element coercion".into());
    }
    let output = temporary(builder, declaration.return_type.clone(), span);
    crate::calls::emit_instantiated_external(builder, declaration, accepted.into_iter().collect(), output.clone())?;
    Ok(read_place(output, true, span))
}

/// Declare the one-item or empty result of a checked generator expansion.
pub(crate) fn step_result_declaration(
    result: PlanType,
    accepted: bool,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let (leaf, depth) = generator_shape(&result).ok_or("invalid native generator expression step result")?;
    let element = generator_element(&leaf, depth);
    Ok(ExternalFunction {
        path: if accepted {
            "incan_native_runtime::once_generator"
        } else {
            "incan_native_runtime::empty_generator"
        }
        .into(),
        parameters: if accepted { vec![element.clone()] } else { Vec::new() },
        type_arguments: vec![element],
        return_type: result,
        span: span.clone(),
    })
}

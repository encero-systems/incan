//! Lazy iterator adapters chained onto an owned generator through the runtime's own Incan iterator surface.

use incan_lang::lang::surface::iterator_methods::IteratorMethodId;
use incan_mir_plan_native::{
    Callee, CalleeKind, ExternalFunction, Function, ListLeaf, Local, Operand, OperandKind, Parameter, Place, PlanType,
    RvalueKind, SourceSpan, TerminatorKind, TupleElement, Unwind, assign as plan_assign, block as plan_block,
    place as plan_place,
};

use crate::closure_constructor::ClosureConstructor;
use crate::closure_evaluator::LiftedDeclaration;
use crate::closure_lifting::{step_callable, synthesize};
use crate::frame::{Builder, read_place, temporary, value_type};
use crate::generator_expressions::{chain_declaration, construct_chain, step_result_declaration};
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

/// The native operation of a checked adapter, including a lifted model mapper when it owns one.
pub(crate) enum AdapterAbi {
    /// A single runtime call with its exact checked carriers.
    Runtime(ExternalFunction),
    /// A checked model mapper that owns a lifted callback.
    ModelMap(ModelMapAbi),
}

/// A model mapper retains its owned source, input item, and distinct checked output carrier.
pub(crate) struct ModelMapAbi {
    source: PlanType,
    item: PlanType,
    mapped: PlanType,
    result: PlanType,
}

/// Chain a selected lazy adapter without polling its input.
pub fn generator_adapter(
    builder: &mut Builder,
    method: IteratorMethodId,
    source: Operand,
    arguments: Vec<Operand>,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let source_type = value_type(builder, &source)?;
    let result = builder.locals[table_position(output.local)].ty.clone();
    let argument_type = match method {
        IteratorMethodId::Zip | IteratorMethodId::FlatMap => {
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
    match adapter_declaration(method, source_type, argument_type.as_ref(), result, span)? {
        AdapterAbi::Runtime(declaration) => {
            if declaration.parameters.len() != arguments.len() + 1 {
                return Err("invalid Body IR generator adapter arguments".into());
            }
            let mut operands = vec![source];
            for (argument, parameter) in arguments.into_iter().zip(&declaration.parameters[1..]) {
                let value = match parameter {
                    PlanType::FunctionPointer(signature) => {
                        adapter_callable(builder, argument, signature.clone(), span)?
                    }
                    _ if value_type(builder, &argument)? == *parameter => argument,
                    _ => return Err("unsupported Body IR generator adapter operand".into()),
                };
                operands.push(value);
            }
            builder
                .claim_declared(declaration, span)?
                .emit_result(builder, operands, output, span)
        }
        AdapterAbi::ModelMap(abi) => {
            let [mapping] =
                <[Operand; 1]>::try_from(arguments).map_err(|_| "invalid Body IR generator map arguments")?;
            abi.emit(builder, source, mapping, output, span)
        }
    }
}

/// Select the precise adapter ABI from checked storage and the registry method.
pub(crate) fn adapter_declaration(
    method: IteratorMethodId,
    source: PlanType,
    argument: Option<&PlanType>,
    result: PlanType,
    span: &SourceSpan,
) -> Result<AdapterAbi, String> {
    use IteratorMethodId::{Batch, Chain, Enumerate, Filter, FlatMap, Map, Skip, SkipWhile, Take, TakeWhile, Zip};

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
            return zip_declaration(source, argument.clone(), result, span).map(AdapterAbi::Runtime);
        }
        Enumerate => {
            require_pair_result(&result, TupleElement::Int, pair_component(&element)?)?;
            types.push(element);
            "enumerate_generator".to_owned()
        }
        Map => {
            let mapped = source_element(&result)?;
            if matches!(element, PlanType::Model(..)) {
                return Ok(AdapterAbi::ModelMap(ModelMapAbi {
                    source,
                    item: element,
                    mapped,
                    result,
                }));
            }
            let callable = PlanType::FunctionPointer(vec![element.clone(), mapped.clone()]);
            types.push(mapped);
            parameters.push(callable.clone());
            if element == PlanType::String {
                types.push(callable);
                "map_text_callable_generator".to_owned()
            } else {
                format!("map_{}_generator", element_family(&element)?)
            }
        }
        FlatMap => {
            let (path, mut extra_types, callback) = flat_map_abi(&source, argument, &result)?;
            parameters.push(callback);
            types.append(&mut extra_types);
            path.to_owned()
        }
        Filter | TakeWhile | SkipWhile if unchanged => {
            let family = element_family(&element)?;
            if method != Filter && family != "int" {
                return Err("unsupported Body IR generator predicate-adapter element outside int".into());
            }
            parameters.push(PlanType::FunctionPointer(vec![element, PlanType::Bool]));
            let operation = match method {
                TakeWhile => "take_while",
                SkipWhile => "skip_while",
                _ => "filter",
            };
            format!("{operation}_{family}_generator")
        }
        _ => return Err("unsupported Body IR generator adapter result or method".into()),
    };
    Ok(AdapterAbi::Runtime(ExternalFunction {
        path: format!("incan_native_runtime::{path}"),
        type_arguments: types,
        parameters,
        return_type: result,
        span: span.clone(),
    }))
}

/// Select the iterator carrier returned by the callback without materializing its expansion.
fn flat_map_abi(
    source: &PlanType,
    argument: Option<&PlanType>,
    result: &PlanType,
) -> Result<(&'static str, Vec<PlanType>, PlanType), String> {
    let (leaf, depth) = require_generator(result)?;
    let mapped = generator_element(&leaf, depth);
    if *source == PlanType::Generator(ListLeaf::Str, 0) {
        let callback = PlanType::FunctionPointer(vec![PlanType::String, PlanType::List(leaf, depth + 1)]);
        return Ok((
            "flat_map_text_callable_generator",
            vec![mapped, callback.clone()],
            callback,
        ));
    }
    if *source != PlanType::Generator(ListLeaf::Int, 0) {
        return Err("unsupported Body IR generator flat_map element outside int".into());
    }
    let Some([_, returned]) = argument.and_then(callable_signature) else {
        return Err("unsupported Body IR generator adapter callable signature".into());
    };
    let (path, output) = if *returned == PlanType::Set(ListLeaf::Int) {
        if result != source {
            return Err("unsupported Body IR set expansion outside integer generator".into());
        }
        ("flat_map_int_set_generator", returned.clone())
    } else if returned == result {
        ("flat_map_int_generators", result.clone())
    } else {
        ("flat_map_int_generator", PlanType::List(leaf, depth + 1))
    };
    let types = if path == "flat_map_int_set_generator" {
        Vec::new()
    } else {
        vec![mapped]
    };
    Ok((path, types, PlanType::FunctionPointer(vec![PlanType::Int, output])))
}

impl ModelMapAbi {
    /// Declare the mapper and its owning callable environment at the unchanged lexical helper site.
    pub(crate) fn declare(
        &self,
        owner: &str,
        suffix: &str,
        span: &SourceSpan,
        externals: &mut Vec<ExternalFunction>,
        helpers: &mut Vec<LiftedDeclaration>,
    ) -> Result<(), String> {
        let name = mapping_step_name(owner, suffix);
        let once = step_result_declaration(self.result.clone(), true, span)?;
        let pointer = self.pointer();
        let signature = vec![self.item.clone(), self.result.clone()];
        let evaluator = ModelMapStep::new(&name, pointer.clone(), &self.item, &self.mapped, &self.result, span);
        let constructor = ClosureConstructor::new(
            &format!("{name}_new"),
            &name,
            &[pointer],
            &signature,
            false,
            span,
            false,
            false,
            false,
        );
        externals.push(once);
        externals.push(chain_declaration(
            self.item.clone(),
            true,
            self.source.clone(),
            self.result.clone(),
            span,
        )?);
        helpers.extend([
            LiftedDeclaration::ModelMapStep(evaluator),
            LiftedDeclaration::Constructor(constructor),
        ]);
        Ok(())
    }

    /// The callback accepts one owned source item and returns one owned mapped item.
    fn pointer(&self) -> PlanType {
        PlanType::FunctionPointer(vec![self.item.clone(), self.mapped.clone()])
    }

    /// Emit the declared lazy mapper and drive it through the ordinary generator chain.
    fn emit(
        self,
        builder: &mut Builder,
        source: Operand,
        transform: Operand,
        output: Place,
        span: &SourceSpan,
    ) -> Result<(), String> {
        let name = mapping_step_name(&builder.name, &builder.helper_site_suffix());
        let pointer = self.pointer();
        let transform = adapter_callable(builder, transform, vec![self.item.clone(), self.mapped.clone()], span)?;
        let once = step_result_declaration(self.result.clone(), true, span)?;
        let once = builder.claim_declared(once, span)?.callee(builder);
        let evaluator = ModelMapStep::new(&name, pointer.clone(), &self.item, &self.mapped, &self.result, span);
        synthesize(builder, evaluator.lower(once));
        let step = step_callable(
            builder,
            &name,
            self.item,
            self.result,
            &[pointer],
            vec![transform],
            span,
        );
        construct_chain(builder, source, step, output, span)
    }
}

/// Use the same lifted mapper identity before and during executable demand.
fn mapping_step_name(owner: &str, suffix: &str) -> String {
    format!("__incan_map_step_{owner}{suffix}")
}

/// The checked native helper that maps an item and emits a single-item cursor.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct ModelMapStep {
    name: String,
    parameters: Vec<Parameter>,
    mapped: PlanType,
    result: PlanType,
    span: SourceSpan,
}

impl ModelMapStep {
    /// Bind the native parameters before constructing any mapping body.
    fn new(
        name: &str,
        pointer: PlanType,
        item: &PlanType,
        mapped: &PlanType,
        result: &PlanType,
        span: &SourceSpan,
    ) -> Self {
        Self {
            name: name.to_owned(),
            parameters: vec![
                Parameter {
                    name: "transform".into(),
                    ty: pointer,
                    span: span.clone(),
                },
                Parameter {
                    name: "item".into(),
                    ty: item.clone(),
                    span: span.clone(),
                },
            ],
            mapped: mapped.clone(),
            result: result.clone(),
            span: span.clone(),
        }
    }

    /// Lend the lifted mapper's checked declaration independently of its executable.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
            name: &self.name,
            parameters: &self.parameters,
            yield_parameter: None,
            return_type: &self.result,
            span: &self.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            injected_call: None,
            native_effects: crate::NativeFrameEffects::default(),
            rust_items: &[],
            future_callee: None,
        }
    }

    /// Call the retained mapper once and move its result into the selected cursor.
    fn lower(self, once: CalleeKind) -> Function {
        let span = &self.span;
        let local = |ty: &PlanType| Local {
            ty: ty.clone(),
            span: span.clone(),
        };
        let locals = vec![
            local(&self.result),
            local(&self.parameters[0].ty),
            local(&self.parameters[1].ty),
            local(&self.mapped),
        ];
        let call = TerminatorKind::Call(
            Callee {
                kind: CalleeKind::Value(read_place(plan_place(1, span), false, span)),
                span: span.clone(),
            },
            vec![read_place(plan_place(2, span), true, span)],
            plan_place(3, span),
            1,
            Unwind::Continue,
        );
        let yield_item = TerminatorKind::Call(
            Callee {
                kind: once,
                span: span.clone(),
            },
            vec![read_place(plan_place(3, span), true, span)],
            plan_place(0, span),
            2,
            Unwind::Continue,
        );
        let blocks = vec![
            plan_block(Vec::new(), call, span),
            plan_block(Vec::new(), yield_item, span),
            plan_block(Vec::new(), TerminatorKind::Return, span),
        ];
        Function::new(self.name, self.parameters, self.result, locals, blocks, self.span)
    }
}

/// Lend the checked callback signature whether its item has been reified or still has a named address.
fn callable_signature(ty: &PlanType) -> Option<&[PlanType]> {
    match ty {
        PlanType::FunctionPointer(signature) | PlanType::FunctionItem(_, signature) => Some(signature),
        _ => None,
    }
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

/// Lay out one scalar or text pair component.
fn pair_component(element: &PlanType) -> Result<TupleElement, String> {
    match element {
        PlanType::Int => Ok(TupleElement::Int),
        PlanType::Float => Ok(TupleElement::Float),
        PlanType::Bool => Ok(TupleElement::Bool),
        PlanType::String => Ok(TupleElement::String),
        _ => Err("unsupported Body IR generator pair component outside scalars and text".into()),
    }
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

/// Name the runtime adapter whose function value takes this element by value, as legacy's callable ABI does.
fn element_family(element: &PlanType) -> Result<&'static str, String> {
    match element {
        PlanType::Int => Ok("int"),
        PlanType::Float => Ok("float"),
        PlanType::Bool => Ok("bool"),
        _ => Err("unsupported Body IR generator adapter element outside int, float and bool".into()),
    }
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
                return Err("unsupported Body IR generator adapter callable signature".into());
            }
            Ok(value)
        }
        PlanType::FunctionItem(_, found) => {
            if found != signature {
                return Err("unsupported Body IR generator adapter callable signature".into());
            }
            let pointer = temporary(builder, PlanType::FunctionPointer(signature), span);
            builder.emit(plan_assign(pointer.clone(), RvalueKind::ReifyFunction(value), span));
            Ok(read_place(pointer, false, span))
        }
        _ => Err("unsupported Body IR generator adapter callable outside function values".into()),
    }
}

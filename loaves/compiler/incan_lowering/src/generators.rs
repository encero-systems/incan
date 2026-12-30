//! Lazy generator layouts, producer frames and their runtime operations.

use incan_mir_plan_native::{
    Callee, CalleeKind, EnumDeclaration, ExternalFunction, Function, FunctionSlot, ListLeaf, Local, Operand,
    OperandKind, Parameter, Place, PlanType, Projection, RvalueKind, SourceSpan, StatementKind, TerminatorKind, Unwind,
    assign as plan_assign, block as plan_block, place as plan_place,
};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{Body, BodyIrModule};

use crate::checked_values::location;
use crate::classes::function_name;
use crate::collections::{leaf_type, primitive_leaf};
use crate::frame::{Builder, drop_owned, exhaust_loop, read_place, temporary, terminate_call, value_type};
use crate::frame_runtime::FrameRuntimeCall;
use crate::function_frames::frame_parameters;
use crate::layout_types::native_source_type;
use crate::native_calls::ClaimedCall;
use crate::native_type_identity::ConstructorIndex;
use crate::plan_indices::{plan_index, table_position};
use crate::tuples::{generic_tuple_type, tuple_type, type_name};
use crate::unions::collect_unions;

/// Admit primitive generators and flat pair iterators through their checked element layouts.
pub fn generator_type(ty: &IncanType) -> Option<Result<PlanType, String>> {
    let IncanType::Generic { base, args } = ty else {
        return None;
    };
    if base != "Generator" && base != "Iterator" {
        return None;
    }
    if args.len() != 1 {
        return Some(Err(format!("unsupported Body IR type {}", type_name(ty))));
    }
    if base == "Iterator"
        && let Ok(PlanType::Tuple(elements)) = iterator_pair_type(&args[0])
        && elements.len() == 2
    {
        return Some(Ok(PlanType::ZipIterator(
            elements[0].clone().into(),
            elements[1].clone().into(),
        )));
    }
    match generator_item(&args[0]) {
        Ok((leaf, depth)) => Some(Ok(PlanType::Generator(leaf, depth))),
        Err(cause) => Some(Err(format!("unsupported Body IR type {}: {cause}", type_name(ty)))),
    }
}

/// Lay out a primitive item, or a list nesting one, such as the lists `batch` yields.
fn generator_item(ty: &IncanType) -> Result<(ListLeaf, i64), String> {
    if let IncanType::Generic { base, args } = ty
        && base == "List"
        && args.len() == 1
    {
        let (leaf, depth) = generator_item(&args[0])?;
        return Ok((leaf, depth + 1));
    }
    Ok((primitive_leaf(ty, false)?, 0))
}

/// Lay out an iterator's item as a tuple type, from a tuple or a generic tuple annotation; any other item is refused.
fn iterator_pair_type(ty: &IncanType) -> Result<PlanType, String> {
    match ty {
        IncanType::Tuple(elements) => tuple_type(elements),
        IncanType::Generic { .. } => generic_tuple_type(ty),
        _ => Err("unsupported Body IR iterator element".into()),
    }
}

/// A lazy generator or its mutable reference, never a materialized list.
pub fn generator_shape(ty: &PlanType) -> Option<(ListLeaf, i64)> {
    match ty {
        PlanType::Generator(leaf, depth) | PlanType::GeneratorMutRef(leaf, depth) => Some((leaf.clone(), *depth)),
        _ => None,
    }
}

/// Whether a plan type is a lazy generator held by value, not through a mutable reference.
pub fn is_generator_type(ty: &PlanType) -> bool {
    matches!(ty, PlanType::Generator(..))
}

/// Whether a plan type is a mutable reference to a lazy generator.
pub fn is_generator_reference(ty: &PlanType) -> bool {
    matches!(ty, PlanType::GeneratorMutRef(..))
}

/// The generator's exact yielded type; depth zero is its immediate retained leaf.
pub fn generator_element(leaf: &ListLeaf, depth: i64) -> PlanType {
    if depth == 0 {
        return leaf_type(leaf);
    }
    PlanType::List(leaf.clone(), depth)
}

/// Move the implicit yield handle into slot one and attach its checked declaration.
pub fn producer_frame(function: &mut Function, handle: i64, yield_parameter: Parameter) {
    // Body IR's local mapping remains unchanged during lowering. Only the completed plan is permuted, so the implicit
    // runtime argument never impersonates a checked source local or changes evaluation order.
    let handle_slot = table_position(handle);
    if handle_slot >= 1 {
        function.locals[1..=handle_slot].rotate_right(1);
    } else {
        function.locals[1] = function.locals[handle_slot].clone();
    }
    function.parameters.insert(0, yield_parameter);
    for block in &mut function.blocks {
        for statement in &mut block.statements {
            swap_statement(&mut statement.kind, handle);
        }
        swap_terminator(&mut block.terminator.kind, handle);
    }
}

/// Insert the implicit handle before source parameters while preserving every other slot order.
fn swap_index(index: i64, handle: i64) -> i64 {
    if index == handle {
        return 1;
    }
    if index > 0 && index < handle {
        return index + 1;
    }
    index
}

/// Preserve projections and provenance while permuting a frame slot.
fn swap_place(value: &mut Place, handle: i64) {
    value.local = swap_index(value.local, handle);
}

/// Keep ownership facts intact when permuting the completed producer frame.
fn swap_operand(value: &mut Operand, handle: i64) {
    if let OperandKind::Copy(place) | OperandKind::Move(place) = &mut value.kind {
        swap_place(place, handle);
    }
}

/// Permute argument slots in their retained evaluation order.
fn swap_operands(values: &mut [Operand], handle: i64) {
    for value in values {
        swap_operand(value, handle);
    }
}

/// Permute every place-bearing plan expression without changing its operation.
fn swap_rvalue(value: &mut RvalueKind, handle: i64) {
    match value {
        RvalueKind::Use(value)
        | RvalueKind::NativeAlias(value, ..)
        | RvalueKind::Unary(_, value)
        | RvalueKind::NumericCast(value, ..)
        | RvalueKind::IntToFloat(value)
        | RvalueKind::FloatToInt(value)
        | RvalueKind::BoolToInt(value)
        | RvalueKind::TagToInt(value)
        | RvalueKind::PointerCast(value, _)
        | RvalueKind::PointerAddress(value)
        | RvalueKind::UnsizeSlice(value)
        | RvalueKind::UnsizeTraitObject(value, ..)
        | RvalueKind::FrozenText(value)
        | RvalueKind::ReifyFunction(value)
        | RvalueKind::FunctionAddress(value) => swap_operand(value, handle),
        RvalueKind::Binary(_, left, right) | RvalueKind::PointerOffset(left, right) => {
            swap_operand(left, handle);
            swap_operand(right, handle);
        }
        RvalueKind::Array(values)
        | RvalueKind::Tuple(values)
        | RvalueKind::Range(values)
        | RvalueKind::Model(_, values)
        | RvalueKind::OpenModel(_, values)
        | RvalueKind::Enum(_, _, values) => swap_operands(values, handle),
        RvalueKind::Discriminant(place)
        | RvalueKind::IsVariant(place, _)
        | RvalueKind::Borrow(place)
        | RvalueKind::MutBorrow(place)
        | RvalueKind::RawAddressOf(place, _)
        | RvalueKind::ClosureObject(place) => swap_place(place, handle),
        RvalueKind::FunctionItem(callee) => swap_callee(callee, handle),
        RvalueKind::UnitFunction(_) | RvalueKind::FrozenBytes(_) | RvalueKind::FrozenCollection(..) => {}
    }
}

/// Preserve explicit storage lifetimes alongside assignments during producer permutation.
fn swap_statement(value: &mut StatementKind, handle: i64) {
    match value {
        StatementKind::Assign(place, value) => {
            swap_place(place, handle);
            swap_rvalue(&mut value.kind, handle);
        }
        StatementKind::StorageLive(index) | StatementKind::StorageDead(index) => *index = swap_index(*index, handle),
    }
}

/// A locally held callable is itself a frame operand, so its slot moves with every other operand.
fn swap_callee(value: &mut Callee, handle: i64) {
    if let CalleeKind::Value(operand) = &mut value.kind {
        swap_operand(operand, handle);
    }
}

/// Keep all control-flow targets and unwind edges while permuting operand slots.
fn swap_terminator(value: &mut TerminatorKind, handle: i64) {
    match value {
        TerminatorKind::SwitchBool(condition, ..) => swap_operand(condition, handle),
        TerminatorKind::Call(callee, arguments, destination, ..) => {
            swap_callee(callee, handle);
            swap_operands(arguments, handle);
            swap_place(destination, handle);
        }
        TerminatorKind::Drop(place, ..) => swap_place(place, handle),
        TerminatorKind::AssertOverflow(condition, _, left, right, ..) => {
            swap_operand(condition, handle);
            swap_operand(left, handle);
            swap_operand(right, handle);
        }
        _ => {}
    }
}

/// Use the frontend-reserved prefix so producer declarations and spawn callbacks cannot collide with source names.
pub fn producer_name(name: &str) -> String {
    format!("__incan_generator_producer_{name}")
}

/// Retain the canonical lazy constructor beside its separately named producer.
pub fn append_generator_constructor(
    constructors: &ConstructorIndex,
    functions: &mut Vec<FunctionSlot>,
    module: &BodyIrModule,
    body: &Body,
    source: &str,
    file: &str,
    intrinsics: &[EnumDeclaration],
    generator: bool,
) -> Result<(), String> {
    if generator {
        functions.push(
            declare_generator_constructor(constructors, module, body, source, file, intrinsics)?
                .lower()?
                .into(),
        );
    }
    Ok(())
}

/// Declare the lazy wrapper from the checked source result and parameter carriers, without opening either body.
pub(crate) fn declare_generator_constructor(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    body: &Body,
    source: &str,
    file: &str,
    intrinsics: &[EnumDeclaration],
) -> Result<GeneratorConstructor, String> {
    let ty = native_source_type(
        constructors,
        &module.nominal_declarations,
        &module.enum_declarations,
        &collect_unions(module),
        &body.return_type,
        intrinsics,
        "",
    )?;
    let Some((leaf, depth)) = generator_shape(&ty) else {
        return Err("unsupported Body IR generator return type".into());
    };
    let parameters = frame_parameters(constructors, module, body, source, file, intrinsics, true)?;
    let name = function_name(module, body);
    let span = location(&body.span, source, file);
    // An f32 input is validated by the constructor before the deferred producer captures it.
    let validation = parameters
        .iter()
        .any(|parameter| parameter.ty == PlanType::F32)
        .then(|| FrameRuntimeCall::ValidateFloat.declare(&span));
    let spawn = Callee {
        kind: CalleeKind::SpawnGenerator(producer_name(&name), leaf.clone(), depth),
        span,
    };
    Ok(GeneratorConstructor {
        name,
        parameters,
        result: PlanType::Generator(leaf, depth),
        spawn,
        validation,
    })
}

/// Exact ABI of the lazy constructor and the producer rustc can inject before either executable is available.
#[derive(serde::Serialize)]
pub(crate) struct GeneratorConstructor {
    name: String,
    parameters: Vec<Parameter>,
    result: PlanType,
    spawn: Callee,
    /// The input validation selected with the header; each f32 input calls this declaration.
    validation: Option<ExternalFunction>,
}

impl GeneratorConstructor {
    /// Name the generated frame in the same scope as its checked producer.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Lend the full callable and explicit spawn declarations independently of their executable representation.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
            name: &self.name,
            parameters: &self.parameters,
            yield_parameter: None,
            return_type: &self.result,
            span: &self.spawn.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            injected_call: (!self.parameters.is_empty()).then_some(&self.spawn),
            native_effects: &[],
            rust_items: &[],
            future_callee: None,
        }
    }

    /// Construct just this lazy runtime wrapper without executing any of the checked producer's statements.
    pub(crate) fn lower(self) -> Result<Function, String> {
        let Self {
            name,
            parameters,
            result,
            spawn,
            validation,
        } = self;
        let span = &spawn.span;
        let output = plan_place(0, span);
        let mut locals = vec![Local {
            ty: result.clone(),
            span: span.clone(),
        }];
        let mut captures = Vec::with_capacity(parameters.len());
        let mut blocks = Vec::new();
        for (index, parameter_declaration) in parameters.iter().enumerate() {
            locals.push(Local {
                ty: parameter_declaration.ty.clone(),
                span: parameter_declaration.span.clone(),
            });
            let parameter = plan_place(plan_index(index) + 1, span);
            captures.push(read_place(parameter.clone(), true, span));
            // Validate f32 ingress before constructing the deferred producer.
            if parameter_declaration.ty == PlanType::F32
                && let Some(validation) = &validation
            {
                let next = plan_index(blocks.len()) + 1;
                let validate = ClaimedCall::of(validation).terminator(
                    vec![read_place(parameter.clone(), false, span)],
                    parameter,
                    next,
                    Unwind::Continue,
                    span,
                )?;
                blocks.push(plan_block(Vec::new(), validate, span));
            }
        }
        let span = span.clone();
        let next = plan_index(blocks.len()) + 1;
        blocks.push(plan_block(
            Vec::new(),
            TerminatorKind::Call(spawn, captures, output, next, Unwind::Continue),
            &span,
        ));
        blocks.push(plan_block(Vec::new(), TerminatorKind::Return, &span));
        Ok(Function::new(name, parameters, result, locals, blocks, span))
    }
}

/// Send one owned value through the existing runtime's rendezvous yield handle.
pub fn generator_yield(builder: &mut Builder, value: Operand, span: &SourceSpan) -> Result<(), String> {
    if builder.generator_handle < 0 {
        return Err("unsupported Body IR Yield outside generator producer".into());
    }
    let handle = plan_place(builder.generator_handle, span);
    let PlanType::GeneratorYield(leaf, depth) = builder.locals[table_position(handle.local)].ty.clone() else {
        return Err("invalid native generator yield handle".into());
    };
    if value_type(builder, &value)? != generator_element(&leaf, depth) {
        return Err("unsupported Body IR generator yield coercion".into());
    }
    let reference = temporary(builder, PlanType::GeneratorYieldRef(leaf.clone(), depth), span);
    builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(handle), span));
    let output = temporary(builder, PlanType::Unit, span);
    terminate_call(
        builder,
        CalleeKind::YieldGenerator(leaf, depth),
        vec![read_place(reference, false, span), value],
        output,
        span,
    );
    Ok(())
}

/// Consume the runtime generator once, preserving its lazy producer and exact yield order.
pub fn generator_collect(
    builder: &mut Builder,
    receiver: Place,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let ty = builder.locals[table_position(receiver.local)].ty.clone();
    let Some((leaf, depth)) = generator_shape(&ty) else {
        return Err("unsupported Body IR generator collect receiver".into());
    };
    if ty != PlanType::Generator(leaf.clone(), depth) {
        return Err("unsupported Body IR collect of borrowed generator".into());
    }
    if let Some((owned_leaf, owned_depth)) =
        crate::lists::list_shape(&crate::frame::place_type(&builder.locals, &output))
        && crate::lists::list_element(&owned_leaf, owned_depth) != generator_element(&leaf, depth)
    {
        return collect_converted(builder, receiver, output, &leaf, depth, span);
    }
    terminate_call(
        builder,
        CalleeKind::CollectGenerator(leaf, depth),
        vec![read_place(receiver, true, span)],
        output,
        span,
    );
    Ok(())
}

/// Materialize a consumer-owned list by converting each lent item at the output boundary. The source cursor and
/// its guard remain alive throughout conversion, while one reusable poll buffer holds at most one borrowed item.
fn collect_converted(
    builder: &mut Builder,
    receiver: Place,
    output: Place,
    leaf: &ListLeaf,
    depth: i64,
    span: &SourceSpan,
) -> Result<(), String> {
    let output_type = crate::frame::place_type(&builder.locals, &output);
    let (owned_leaf, owned_depth) = crate::lists::list_shape(&output_type).ok_or("generator collect lost its list")?;
    let item_type = crate::lists::list_element(&owned_leaf, owned_depth);
    let allocate_output = ExternalFunction {
        loan_contract: Default::default(),
        path: "incan_native_runtime::empty_list".into(),
        type_arguments: vec![item_type.clone()],
        parameters: Vec::new(),
        return_type: output_type,
        span: span.clone(),
    };
    emit_generator_declaration(builder, allocate_output, Vec::new(), output.clone())?;
    builder.owned.push(output.local);
    let [allocate, poll, read] = generator_poll_declarations(leaf, depth, span);
    let buffer = temporary(builder, allocate.return_type.clone(), span);
    emit_generator_declaration(builder, allocate, Vec::new(), buffer.clone())?;
    builder.owned.push(buffer.local);
    let buffer_ref = temporary(builder, PlanType::ListMutRef(leaf.clone(), depth + 1), span);
    builder.emit(plan_assign(
        buffer_ref.clone(),
        RvalueKind::MutBorrow(buffer.clone()),
        span,
    ));
    let header = builder.new_block(span);
    let selected = builder.new_block(span);
    let done = builder.new_block(span);
    builder.finish(TerminatorKind::Goto(header), span);
    builder.select(header);
    builder.emit(plan_assign(
        buffer_ref.clone(),
        RvalueKind::MutBorrow(buffer.clone()),
        span,
    ));
    let source_ref = generator_reference(builder, receiver.clone(), span)?;
    let available = temporary(builder, PlanType::Bool, span);
    emit_generator_declaration(
        builder,
        poll,
        vec![source_ref, read_place(buffer_ref.clone(), true, span)],
        available.clone(),
    )?;
    builder.finish(
        TerminatorKind::SwitchBool(read_place(available, false, span), done, selected),
        span,
    );
    builder.select(selected);
    builder.emit(plan_assign(
        buffer_ref.clone(),
        RvalueKind::MutBorrow(buffer.clone()),
        span,
    ));
    let borrowed = temporary(builder, read.return_type.clone(), span);
    emit_generator_declaration(
        builder,
        read,
        vec![read_place(buffer_ref, true, span)],
        borrowed.clone(),
    )?;
    let value =
        crate::carrier_operands::boundary_plan_operand(builder, read_place(borrowed, true, span), &item_type, span)?;
    let result_ref = temporary(builder, PlanType::ListMutRef(owned_leaf, owned_depth), span);
    builder.emit(plan_assign(result_ref.clone(), RvalueKind::MutBorrow(output), span));
    let unit = temporary(builder, PlanType::Unit, span);
    builder
        .claim_declared(
            ExternalFunction {
                loan_contract: Default::default(),
                path: "incan_native_runtime::append_list".into(),
                type_arguments: vec![item_type.clone()],
                parameters: vec![crate::frame::place_type(&builder.locals, &result_ref), item_type],
                return_type: PlanType::Unit,
                span: span.clone(),
            },
            span,
        )?
        .emit_result(builder, vec![read_place(result_ref, true, span), value], unit, span)?;
    builder.finish(TerminatorKind::Goto(header), span);
    builder.select(done);
    drop_owned(builder, buffer.local, span);
    drop_owned(builder, receiver.local, span);
    Ok(())
}

/// Borrow the live generator or reborrow an existing iterator alias without copying its mutable reference.
pub fn generator_reference(builder: &mut Builder, receiver: Place, span: &SourceSpan) -> Result<Operand, String> {
    let ty = builder.locals[table_position(receiver.local)].ty.clone();
    let Some((leaf, depth)) = generator_shape(&ty) else {
        return Err("unsupported Body IR generator borrow receiver".into());
    };
    let mut source = receiver;
    if ty == PlanType::GeneratorMutRef(leaf.clone(), depth) {
        source.projection = Projection::Deref(PlanType::Generator(leaf.clone(), depth));
    }
    let reference = temporary(builder, PlanType::GeneratorMutRef(leaf, depth), span);
    builder.emit(plan_assign(reference.clone(), RvalueKind::MutBorrow(source), span));
    Ok(read_place(reference, true, span))
}

/// Emit one generator operation into its selected result storage, leaving ownership to the cursor.
pub(crate) fn emit_generator_declaration(
    builder: &mut Builder,
    declaration: ExternalFunction,
    operands: Vec<Operand>,
    output: Place,
) -> Result<(), String> {
    let span = declaration.span.clone();
    builder
        .claim_declared(declaration, &span)?
        .emit_unowned(builder, operands, output, &span)
}

/// Select the allocation, poll and item read used by an ordinary lazy generator cursor.
pub(crate) fn generator_poll_declarations(leaf: &ListLeaf, depth: i64, span: &SourceSpan) -> [ExternalFunction; 3] {
    let element = generator_element(leaf, depth);
    let buffer = PlanType::ListMutRef(leaf.clone(), depth + 1);
    let declaration = |path: &str, parameters, return_type| ExternalFunction {
        loan_contract: Default::default(),
        path: path.into(),
        type_arguments: vec![element.clone()],
        parameters,
        return_type,
        span: span.clone(),
    };
    [
        declaration(
            "incan_native_runtime::empty_list",
            Vec::new(),
            PlanType::List(leaf.clone(), depth + 1),
        ),
        declaration(
            "incan_native_runtime::poll_generator",
            vec![PlanType::GeneratorMutRef(leaf.clone(), depth), buffer.clone()],
            PlanType::Bool,
        ),
        declaration("incan_native_runtime::pop_list", vec![buffer], element.clone()),
    ]
}

/// Poll one lazy item, branching to the existing loop exit on exhaustion without replaying the prefix.
pub fn generator_next(builder: &mut Builder, receiver: Place, output: &Place, span: &SourceSpan) -> Result<(), String> {
    if builder.loops.is_empty() {
        return Err("invalid Body IR generator poll outside loop".into());
    }
    let Some((leaf, depth)) = generator_shape(&builder.locals[table_position(receiver.local)].ty) else {
        return Err("unsupported Body IR generator poll receiver".into());
    };
    let [allocate, poll, read] = generator_poll_declarations(&leaf, depth, span);
    let storage = temporary(builder, allocate.return_type.clone(), span);
    emit_generator_declaration(builder, allocate, Vec::new(), storage.clone())?;
    builder.owned.push(storage.local);
    let buffer_type = PlanType::ListMutRef(leaf.clone(), depth + 1);
    let item_reference = temporary(builder, buffer_type.clone(), span);
    builder.emit(plan_assign(
        item_reference.clone(),
        RvalueKind::MutBorrow(storage.clone()),
        span,
    ));
    let reference = generator_reference(builder, receiver, span)?;
    let available = temporary(builder, PlanType::Bool, span);
    emit_generator_declaration(
        builder,
        poll,
        vec![reference, read_place(item_reference, true, span)],
        available.clone(),
    )?;
    let exhausted = builder.new_block(span);
    let selected = builder.new_block(span);
    // The selected branch resumes from the owners live before the exhausted branch drops the poll buffer.
    let owners = builder.owned.clone();
    builder.finish(
        TerminatorKind::SwitchBool(read_place(available, false, span), exhausted, selected),
        span,
    );
    // Each branch owns the initialized poll buffer independently; even exhaustion must drop it.
    builder.select(exhausted);
    drop_owned(builder, storage.local, span);
    exhaust_loop(builder, span);
    builder.select(selected);
    builder.owned = owners;
    drop_owned(builder, output.local, span);
    let final_reference = temporary(builder, buffer_type.clone(), span);
    builder.emit(plan_assign(
        final_reference.clone(),
        RvalueKind::MutBorrow(storage.clone()),
        span,
    ));
    let target_type = crate::frame::place_type(&builder.locals, output);
    let owns_item = crate::static_storage::snapshot_owns(&target_type)
        && crate::explicit_arguments::reference_contract(&target_type).is_err();
    let selected = if read.return_type == target_type {
        output.clone()
    } else {
        temporary(builder, read.return_type.clone(), span)
    };
    emit_generator_declaration(
        builder,
        read,
        vec![read_place(final_reference, true, span)],
        selected.clone(),
    )?;
    if selected != *output {
        let value = crate::carrier_operands::boundary_plan_operand(
            builder,
            read_place(selected, false, span),
            &target_type,
            span,
        )?;
        builder.emit(plan_assign(output.clone(), RvalueKind::Use(value), span));
    }
    if owns_item {
        builder.owned.push(output.local);
    }
    drop_owned(builder, storage.local, span);
    Ok(())
}

#[cfg(test)]
mod tests {
    use incan_mir_plan_native::{
        Callee, CalleeKind, ListLeaf, Parameter, PlanType, TerminatorKind, source_span as plan_span,
    };
    use incan_semantics_core::IncanType;

    /// The constructor validates each f32 input with the declaration its header selected, not one chosen while
    /// lowering: a header naming another validation emits that one.
    #[test]
    fn generator_constructor_validates_with_its_declared_runtime_call() -> Result<(), String> {
        let span = plan_span("constructor.incn", 1, 1);
        let mut validation = crate::frame_runtime::FrameRuntimeCall::ValidateFloat.declare(&span);
        validation.path = "selected::validation".into();
        let constructor = super::GeneratorConstructor {
            name: "produce".into(),
            parameters: vec![Parameter {
                name: "value".into(),
                ty: PlanType::F32,
                span: span.clone(),
            }],
            result: PlanType::Generator(ListLeaf::Int, 0),
            spawn: Callee {
                kind: CalleeKind::SpawnGenerator("produce_producer".into(), ListLeaf::Int, 0),
                span: span.clone(),
            },
            validation: Some(validation),
        };
        let function = constructor.lower()?;
        let Some(TerminatorKind::Call(callee, ..)) = function.blocks.first().map(|block| &block.terminator.kind) else {
            return Err("the constructor does not validate its f32 input first".into());
        };
        assert!(matches!(&callee.kind, CalleeKind::External(path) if path == "selected::validation"));
        Ok(())
    }

    /// Generators retain every numeric list leaf and its nesting; an item without a layout names its own refusal.
    #[test]
    fn a_generator_of_an_unsupported_item_names_the_item_s_refusal() -> Result<(), String> {
        let ty = IncanType::Generic {
            base: "Generator".into(),
            args: vec![IncanType::Named("Point".into())],
        };
        let refusal = match super::generator_type(&ty) {
            Some(Err(refusal)) => refusal,
            other => return Err(format!("an unsupported generator item was admitted: {other:?}")),
        };
        assert!(
            refusal.starts_with("unsupported Body IR type ")
                && refusal.contains(": unsupported Body IR collection leaf"),
            "{refusal}"
        );
        for item in [
            PlanType::Enum(3, "OptionalInt".into()),
            PlanType::Dict(ListLeaf::Str, ListLeaf::Int),
            PlanType::Set(ListLeaf::Int),
            PlanType::FrozenStr,
            PlanType::FrozenBytes,
            PlanType::Unit,
            PlanType::ScalarRef(vec![PlanType::Int]),
            PlanType::Closure(vec![PlanType::Int, PlanType::Int]),
        ] {
            let leaf = crate::layout_types::collection_leaf(&item)?;
            let generator = PlanType::Generator(leaf, 0);
            for captures in [false, true] {
                let signature = vec![item.clone(), generator.clone()];
                let callable = if captures {
                    PlanType::Closure(signature)
                } else {
                    PlanType::FunctionPointer(signature)
                };
                let chain = crate::generator_expressions::chain_declaration(
                    item.clone(),
                    callable,
                    generator.clone(),
                    generator.clone(),
                    &plan_span("item-generator.incn", 1, 1),
                )?;
                assert_eq!(chain.return_type, generator);
            }
        }
        for item in [
            incan_semantics_core::generic(
                "Set".into(),
                vec![IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Int)],
            ),
            incan_semantics_core::generic(
                "Dict".into(),
                vec![
                    IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Str),
                    IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Int),
                ],
            ),
        ] {
            let ty = incan_semantics_core::generic("Generator".into(), vec![item]);
            assert!(matches!(
                crate::layout_types::context_free_type(&ty)?,
                PlanType::Generator(_, 0)
            ));
        }
        for numeric in incan_lang::lang::types::numerics::NUMERIC_TYPES {
            let primitive = if numeric.id == incan_lang::lang::types::numerics::NumericTypeId::Bool {
                incan_semantics_core::IncanPrimitiveType::Bool
            } else {
                incan_semantics_core::IncanPrimitiveType::Numeric(numeric.id)
            };
            let item = IncanType::Primitive(primitive.clone());
            let expected = crate::types::primitive_type(&primitive)?;
            let leaf = crate::layout_types::collection_leaf(&expected)?;
            for depth in 0..=2 {
                let mut nested = item.clone();
                for _ in 0..depth {
                    nested = IncanType::Generic {
                        base: "List".into(),
                        args: vec![nested],
                    };
                }
                let generator = IncanType::Generic {
                    base: "Generator".into(),
                    args: vec![nested],
                };
                assert_eq!(
                    super::generator_type(&generator),
                    Some(Ok(PlanType::Generator(leaf.clone(), depth)))
                );
                let result = PlanType::Generator(leaf.clone(), depth);
                let item = super::generator_element(&leaf, depth);
                for captures in [false, true] {
                    let signature = vec![item.clone(), result.clone()];
                    let callable = if captures {
                        PlanType::Closure(signature)
                    } else {
                        PlanType::FunctionPointer(signature)
                    };
                    let chain = crate::generator_expressions::chain_declaration(
                        item.clone(),
                        callable.clone(),
                        result.clone(),
                        result.clone(),
                        &plan_span("numeric-generator.incn", 1, 1),
                    )?;
                    assert_eq!(chain.parameters, vec![result.clone(), callable]);
                    assert_eq!(chain.return_type, result);
                }
            }
        }
        let result = PlanType::Generator(ListLeaf::Decimal, 0);
        assert!(crate::generator_expressions::step_capture_type(&PlanType::Decimal));
        let chain = crate::generator_expressions::chain_declaration(
            PlanType::Decimal,
            PlanType::Closure(vec![PlanType::Decimal, result.clone()]),
            result.clone(),
            result.clone(),
            &plan_span("decimal-generator.incn", 1, 1),
        )?;
        assert_eq!(
            chain.parameters,
            vec![result.clone(), PlanType::Closure(vec![PlanType::Decimal, result])]
        );
        Ok(())
    }
}

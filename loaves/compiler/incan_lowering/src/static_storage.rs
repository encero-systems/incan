//! Computed and literal module statics planned as guarded adapter cells (RFC 052), and their reads.

use incan_mir_plan_native::{
    Callee, CalleeKind, Constant, EnumDeclaration, ExternalFunction, Function, Local, Operand, OperandKind, Parameter,
    Place, PlanType, Projection, RvalueKind, SourceSpan, StaticCell, TerminatorKind, Unwind, assign as plan_assign,
    block as plan_block, place as plan_place,
};
use incan_semantics_core::body_ir::{
    AggregateKind, ArgumentElement, Body, BodyIrModule, Constant as SourceConstant, GlobalPlace, GlobalWritePolicy,
    Operand as SourceOperand, OwnershipFact, Place as SourcePlace, PlaceElem, Rvalue, StaticDeclaration,
    StaticInitializer,
};
use incan_semantics_core::{IncanType, SemanticSourceTargetKind};

use crate::assignments::lower_local_assignment;
use crate::carrier_operands::element_operand;
use crate::checked_values::{line_starts, scalar_operand, target_read};
use crate::closure_lifting::synthesize;
use crate::closures::callable_copy_type;
use crate::collections::{
    begin_collection, collection_arguments, collection_declaration, collection_reference, finish_collection,
    insert_collection, is_collection, is_owned_collection, owned_runtime_operand,
};
use crate::computed_statics::{
    ModuleInitializer, guarded_static_call, has_native_static_cell, initialize_module_statics, is_computed_static,
    linked_static, linked_static_item, module_initialization_externals, static_binding_suffix, static_initializer_name,
    static_owner, unit_operand,
};
use crate::decls::{ScalarCellOperation, static_slot};
use crate::decorator_caches::{DecoratorDeclaration, DecoratorFrame};
use crate::element_borrows::borrow_element_mut;
use crate::element_places::has_element_steps;
use crate::frame::{
    Builder, emit_declared_external, forget_owned, literal, place_type, read_place, temporary, terminate_call,
};
use crate::frame_instances::{FunctionNames, append_synthesized, function_names, named_functions};
use crate::frame_static_access::linked_load_declaration;
use crate::frozen_plan::frozen_observation_type;
use crate::function_frames::{FrameSelection, lower_function};
use crate::hashed_collections::dictionary_value_read;
use crate::layout_types::{mutable_receiver_type, native_source_type, shared_receiver_type};
use crate::list_methods::set_list_element;
use crate::list_values::{list_assignment, list_base_place, list_index_operand, projected_element_read, value_operand};
use crate::lists::list_element;
use crate::lowering::Inventories;
use crate::matches::read_generic_decorator;
use crate::models::{field_path, model_type};
use crate::namespace_executable::NamespaceBodyDemand;
use crate::numerics::numeric_carrier;
use crate::options::none_operand;
use crate::plan_indices::plan_index;
use crate::program_context::ProgramContext;
use crate::runtime_calls::module_original_positions;
use crate::statements::is_nominal_type;
use crate::static_field_writer::StaticFieldWriter;
use crate::static_guards::{
    FieldCopy, GuardedHashMutation, field_copier, field_copy, field_copy_name, guarded_dictionary_static,
};
use crate::string_input::{SyntheticFrame, synthetic_builder};
use crate::type_parameters::merge_instance_requests;

#[path = "static_literal.rs"]
mod literal_initializer;
pub(crate) use literal_initializer::LiteralStatic;

/// Plan computed statics and effect-free literal lists or dictionaries as guarded adapter cells (RFC 052).
///
/// A computed initializer body returns the first value, and its module gets a declaration-order initializer. Literal
/// dictionaries construct their checked entries without entering that module initialization protocol. A continuation
/// starts at the first newly resolved declaration so preserved authored cells are never lowered twice.
#[allow(clippy::too_many_arguments)]
pub fn lower_computed_statics(
    module: &BodyIrModule,
    program: &mut ProgramContext,
    unions: &[IncanType],
    sources: &[String],
    files: &[String],
    owners: &[String],
    intrinsics: &mut Vec<EnumDeclaration>,
    inventories: &mut Inventories,
    start_slot: usize,
) -> Result<Vec<StaticCell>, String> {
    let _stage = crate::trace_channel::planning_stage("lower_static_initializers");
    let sources = StaticSources { sources, files, owners };
    let mut cells = Vec::new();
    let mut keys: Vec<i64> = Vec::new();
    let mut names = function_names();
    let originals = module_original_positions(module);
    for slot in start_slot..module.static_declarations.len() {
        let declaration = &module.static_declarations[slot];
        if linked_static(declaration).is_some() {
            continue;
        }
        for &position in originals.get(&declaration.canonical).into_iter().flatten() {
            let binding = &module.decorated_bindings[position];
            let owner_index = static_source_position(
                owners,
                &static_owner(declaration),
                "unsupported Body IR original callable without source provenance",
            )?;
            let (mut original, runtime, pending, synthesized) = lower_function(
                module,
                program,
                &binding.original_body,
                unions,
                &sources.sources[owner_index],
                &sources.files[owner_index],
                intrinsics,
                &[],
                DecoratorFrame::ModuleOriginal,
                &[],
            )?;
            original.name = format!("{}__incan_original", original.name);
            if !named_functions(&mut names, &inventories.functions, &original.name).is_empty() {
                return Err("unsupported Body IR original callable name collision".into());
            }
            inventories.functions.push(original.into());
            append_synthesized(&mut inventories.functions, &mut names, synthesized)?;
            inventories.merge_externals(runtime)?;
            merge_instance_requests(&mut inventories.instances, pending);
        }
        match &declaration.initial {
            StaticInitializer::Computed(body) => {
                let lowered = ComputedStatic { slot, body };
                let cell = computed_static_cell(
                    module,
                    program,
                    unions,
                    &sources,
                    intrinsics,
                    &lowered,
                    &mut keys,
                    (inventories, &mut names),
                )?;
                cells.push(cell);
            }
            initial if initial.is_literal_collection() => {
                let owner = static_owner(declaration);
                let mut file = "";
                for (index, candidate) in owners.iter().enumerate() {
                    if *candidate == owner {
                        file = &files[index];
                    }
                }
                if file.is_empty() {
                    return Err("unsupported Body IR literal collection without source provenance".into());
                }
                let literal = LiteralStatic::declare(module, program, slot, unions, intrinsics, file)?;
                cells.push(literal.cell().clone());
                let (initializer, runtime) = literal.lower(module, program, unions, intrinsics)?;
                inventories.functions.push(initializer.into());
                inventories.merge_externals(runtime)?;
            }
            _ => {}
        }
    }
    Ok(cells)
}

/// The unit's checked sources, files and module owners, in one order.
struct StaticSources<'a> {
    sources: &'a [String],
    files: &'a [String],
    owners: &'a [String],
}

/// One computed static: its slot and checked initializer body.
struct ComputedStatic<'a> {
    slot: usize,
    body: &'a Body,
}

/// Prepare the checked cell and its initializer declaration, then lower the computation and register module entry.
#[allow(clippy::too_many_arguments)]
fn computed_static_cell(
    module: &BodyIrModule,
    program: &ProgramContext,
    unions: &[IncanType],
    sources: &StaticSources<'_>,
    intrinsics: &mut Vec<EnumDeclaration>,
    lowered: &ComputedStatic<'_>,
    keys: &mut Vec<i64>,
    (inventories, names): (&mut Inventories, &mut FunctionNames),
) -> Result<StaticCell, String> {
    let declaration = &module.static_declarations[lowered.slot];
    let owner = static_owner(declaration);
    let source_index = static_source_position(
        sources.owners,
        &owner,
        "unsupported Body IR computed static without source provenance",
    )?;
    let source = &sources.sources[source_index];
    let file = &sources.files[source_index];
    let selection = FrameSelection {
        module,
        program,
        body: lowered.body,
        unions,
        file,
        type_arguments: &[],
        role: DecoratorFrame::StaticInitializer,
    };
    let mut frame = selection.declare(line_starts(source).into(), intrinsics)?;
    selection.declare_selected_inputs(intrinsics, selection.role.checked_role(), &mut frame)?;
    let forced = program.initializers.computed_cells(&owner);
    let key = *forced
        .first()
        .ok_or("invalid Body IR computed static without its module declaration")?;
    let module_initialization =
        (!keys.contains(&key)).then(|| ModuleInitializer::checked(&owner, key, forced, frame.span()));
    let cell = declare_computed_cell(module, program, unions, intrinsics, lowered.slot, key, frame.span());
    let (mut initializer, runtime, pending, synthesized) = selection
        .with_declaration(intrinsics, Ok(frame))
        .open(NamespaceBodyDemand::StaticInitializer)?
        .lower()?;
    // Keep an invalid initializer body ahead of the cell's carrier refusal.
    let cell = cell?;
    if initializer.return_type != cell.ty {
        return Err("invalid Body IR computed static initializer carrier".into());
    }
    initializer.name.clone_from(&cell.initializer);
    if let Some(module_initializer) = module_initialization {
        keys.push(key);
        let externals = module_initialization_externals(module_initializer.signature().span);
        inventories.functions.push(module_initializer.lower().into());
        inventories.merge_externals(externals)?;
    }
    inventories.functions.push(initializer.into());
    append_synthesized(&mut inventories.functions, names, synthesized)?;
    inventories.merge_externals(runtime)?;
    merge_instance_requests(&mut inventories.instances, pending);
    Ok(cell)
}

/// Select the cell's physical storage and exact initializer symbol from its checked declaration.
pub(crate) fn declare_computed_cell(
    module: &BodyIrModule,
    program: &ProgramContext,
    unions: &[IncanType],
    intrinsics: &[EnumDeclaration],
    slot: usize,
    key: i64,
    span: &SourceSpan,
) -> Result<StaticCell, String> {
    let declaration = &module.static_declarations[slot];
    native_source_type(
        &program.constructors,
        &module.nominal_declarations,
        &module.enum_declarations,
        unions,
        &declaration.ty,
        intrinsics,
        "",
    )
    .map(|ty| StaticCell {
        slot: plan_index(slot),
        ty,
        initializer: static_initializer_name(declaration, &program.decorated_bindings),
        span: span.clone(),
        module_completion: plan_index(slot) == key,
    })
}

/// Keep the last matching checked source owner and retain the caller's precise missing-provenance refusal.
pub(crate) fn static_source_position(owners: &[String], owner: &str, missing: &str) -> Result<usize, String> {
    owners
        .iter()
        .rposition(|candidate| candidate == owner)
        .ok_or_else(|| missing.to_string())
}

/// Whether a loaded static value owns resources its frame must drop, rather than being a plain copy.
pub fn snapshot_owns(ty: &PlanType) -> bool {
    if numeric_carrier(ty)
        || matches!(ty, PlanType::Bool | PlanType::Unit | PlanType::Decimal)
        || frozen_observation_type(ty)
    {
        return false;
    }
    !callable_copy_type(ty)
}

/// Read persistent storage without consuming it; literal reads leave computed initialization untouched.
pub fn read_static(
    builder: &mut Builder,
    value: &SourcePlace,
    global: &GlobalPlace,
    fact: OwnershipFact,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if matches!(
        builder.helper_sites.last(),
        Some(crate::helper_sites::HelperSite::ScalarResult)
    ) {
        return read_selected_scalar_result(builder, global, span);
    }
    if let Some(pointer) = read_generic_decorator(builder, value, global, span)? {
        return Ok(pointer);
    }
    let statics = builder.program.statics.clone();
    let slot = static_slot(&statics, global)?;
    if has_native_static_cell(&statics[slot]) {
        return read_computed_static(builder, value, global, slot, fact, span);
    }
    let ty = model_type(builder.constructors(), builder.nominals(), &global.ty, "")?;
    let projected = !value.projection.is_empty();
    let owned_collection = is_owned_collection(&ty);
    if projected && !owned_collection {
        return Err("unsupported Body IR static projection".into());
    }
    if owned_collection {
        if !matches!(
            fact,
            OwnershipFact::Clone | OwnershipFact::Borrow | OwnershipFact::MutBorrow
        ) && (!projected || fact != OwnershipFact::Copy)
        {
            return Err("unsupported Body IR static collection ownership".into());
        }
    } else if ty == PlanType::String {
        if !matches!(fact, OwnershipFact::Clone | OwnershipFact::Borrow) {
            return Err("unsupported Body IR static string ownership".into());
        }
    } else if fact != OwnershipFact::Copy {
        return Err("unsupported Body IR static ownership".into());
    }
    let target = if let Some(getter) = linked_load_declaration(&statics[slot], &ty, span)? {
        let target = temporary(builder, ty.clone(), span);
        emit_declared_external(builder, getter, Vec::new(), target.clone(), span);
        target
    } else {
        let operation = ScalarCellOperation::select(&ty, false)?;
        let initial = static_initial_operand(builder, &statics[slot].initial, &ty, span)?;
        let target = temporary(builder, ty.clone(), span);
        emit_declared_external(
            builder,
            operation.declare(span),
            vec![
                unit_operand(span),
                literal(Constant::Int(plan_index(slot)), span),
                initial,
            ],
            target.clone(),
            span,
        );
        target
    };
    if !owned_collection {
        return Ok(read_place(target, ty == PlanType::String, span));
    }
    builder.owned.push(target.local);
    // An element read selects from the snapshot, which stays owned until its scope ends.
    if !projected {
        return Ok(read_place(target, true, span));
    }
    if is_collection(&ty) {
        return dictionary_value_read(builder, value, target, span);
    }
    projected_element_read(builder, value, target, 0, span)
}

/// Load a copied scalar using the cell, ABI and initialization policy closed for the checked result.
fn read_selected_scalar_result(
    builder: &mut Builder,
    global: &GlobalPlace,
    span: &SourceSpan,
) -> Result<Operand, String> {
    use incan_mir_plan_native::operation_recipe::{OperationEffect, OperationResult, OperationRoute};
    use internal_models_native::namespace_operation_sites::OperationInput;

    let claim = builder.require_operation(OperationInput::Result)?;
    let recipe = claim.recipe();
    let (OperationRoute::ScalarRead(read), OperationResult::Temporary(carrier)) = (&recipe.route, &recipe.result)
    else {
        return Err("checked scalar result has an incompatible native recipe".into());
    };
    let statics = std::sync::Arc::clone(&builder.program.statics);
    let cell = statics
        .get(read.slot)
        .filter(|cell| cell.canonical == global.identity && cell.ty == global.ty)
        .ok_or("checked scalar result changed its cell declaration")?;
    let Some(OperationEffect::Target { callee, .. }) = claim.effects().get(read.target) else {
        return Err("checked scalar result has no declared load".into());
    };
    if let Some(helper) = read.helper {
        emit_selected_scalar_reader(builder, claim.effects(), helper, carrier, span)?;
    }
    if read.initialize {
        initialize_module_statics(builder, &static_owner(cell), span);
    }
    let output = match &callee.kind {
        CalleeKind::External(path) => {
            let (parameters, operands) = if read.literal {
                let initial = static_initial_operand(builder, &cell.initial, carrier, span)?;
                (
                    vec![PlanType::U64, PlanType::Int, carrier.clone()],
                    vec![
                        unit_operand(span),
                        literal(Constant::Int(plan_index(read.slot)), span),
                        initial,
                    ],
                )
            } else {
                (Vec::new(), Vec::new())
            };
            let output = temporary(builder, carrier.clone(), span);
            emit_declared_external(
                builder,
                ExternalFunction {
                    path: path.clone(),
                    type_arguments: Vec::new(),
                    parameters,
                    return_type: carrier.clone(),
                    span: callee.span.clone(),
                },
                operands,
                output.clone(),
                span,
            );
            output
        }
        CalleeKind::StaticLoad(_) | CalleeKind::LinkedStaticMethod(..) => {
            let output = temporary(builder, carrier.clone(), span);
            terminate_call(builder, callee.kind.clone(), Vec::new(), output.clone(), span);
            output
        }
        _ => return Err("checked scalar result lost its load ABI".into()),
    };
    Ok(read_place(output, false, span))
}

/// Materialize the declared linked scalar guard reader from its selected loan and copy result.
fn emit_selected_scalar_reader(
    builder: &mut Builder,
    effects: &[incan_mir_plan_native::operation_recipe::OperationEffect],
    helper: usize,
    carrier: &PlanType,
    span: &SourceSpan,
) -> Result<(), String> {
    let selected = builder.recipe_helper(effects, helper)?;
    let crate::closure_evaluator::LiftedDeclaration::StaticCollectionRead(header) = selected.as_ref() else {
        return Err("checked scalar recipe has a different guarded reader".into());
    };
    let [receiver] = header.parameters.as_slice() else {
        return Err("checked scalar guard has no receiver".into());
    };
    if &header.result != carrier {
        return Err("checked scalar guard changed its result carrier".into());
    }
    if !builder.synthesized.iter().any(|existing| existing.name == header.name) {
        synthesize(
            builder,
            field_copier(
                header.name.clone(),
                receiver.ty.clone(),
                carrier.clone(),
                Vec::new(),
                FieldCopy::Copy,
                span,
            ),
        );
    }
    Ok(())
}

/// The checked carrier of a static's declared type in this frame.
pub fn static_carrier(builder: &Builder, global: &GlobalPlace) -> Result<PlanType, String> {
    native_source_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &builder.unions,
        &global.ty,
        &builder.intrinsics,
        "",
    )
}

/// Read a native guarded static (RFC 052), initializing its module only for a computed value.
///
/// A selected model field is copied or cloned under the actual shared guard, without copying unrelated fields, and a
/// keyed dictionary entry is cloned alone. Other supported reads use an owned snapshot. Only a collection is borrowed
/// mutably, by a method that commits its changed copy back.
fn read_computed_static(
    builder: &mut Builder,
    value: &SourcePlace,
    global: &GlobalPlace,
    slot: usize,
    fact: OwnershipFact,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let ty = static_carrier(builder, global)?;
    let projected = !value.projection.is_empty();
    match fact {
        OwnershipFact::Unknown => return Err("unsupported Body IR static ownership".into()),
        OwnershipFact::MutBorrow if projected || !is_owned_collection(&ty) => {
            return Err("unsupported Body IR mutable borrow of a computed static".into());
        }
        OwnershipFact::Move if projected => {
            return Err("unsupported Body IR partial move out of a static".into());
        }
        _ => {}
    }
    let indexed = projected && has_element_steps(builder, ty.clone(), &value.projection)?;
    if projected {
        if !indexed && let Some((field, owned)) = guarded_field(builder, value, slot, &ty, span)? {
            return Ok(read_place(field, owned, span));
        }
        // A keyed read borrows the stored dictionary under its guard instead of copying it into a snapshot.
        if let Some(entry) = read_guarded_dictionary_entry(builder, value, slot, &ty, span)? {
            return projected_element_read(builder, value, entry, 1, span);
        }
    }
    let snapshot = load_computed_static(builder, slot, &ty, span)?;
    if !projected {
        return Ok(read_place(snapshot, snapshot_owns(&ty), span));
    }
    if is_collection(&ty) {
        return dictionary_value_read(builder, value, snapshot, span);
    }
    if indexed || is_owned_collection(&ty) {
        return projected_element_read(builder, value, snapshot, 0, span);
    }
    let selected = snapshot_projection(builder, value, snapshot, span)?;
    // The copy stays whole until its scope ends, so a borrowed field is read as a clone rather than moved out of it.
    if fact == OwnershipFact::Borrow {
        return target_read(builder, selected, OwnershipFact::Clone, span);
    }
    target_read(builder, selected, fact, span)
}

/// Copy one selected field of a model static under its actual shared storage guard, never its unrelated fields: a
/// plain value is copied and an owned one cloned, into a local of this frame made before any later write.
fn guarded_field(
    builder: &mut Builder,
    value: &SourcePlace,
    slot: usize,
    owner: &PlanType,
    span: &SourceSpan,
) -> Result<Option<(Place, bool)>, String> {
    let PlanType::Model(index, name) = owner else {
        return Ok(None);
    };
    let receiver = PlanType::ModelRef(*index, name.clone());
    let fields = field_path(
        builder.tables(),
        owner.clone(),
        &value.projection,
        value.projection.len(),
    )?;
    let Some(last) = fields.last() else {
        return Ok(None);
    };
    if fields.iter().any(|field| field.variant >= 0) {
        return Ok(None);
    }
    let result = last.ty.clone();
    let Some(copy) = field_copy(builder, &result, span)? else {
        return Err(format!("invalid checked static field copy for {result:?}"));
    };
    let owned = matches!(copy, FieldCopy::Clone { .. });
    let name = field_copy_name(
        &builder.name,
        &builder.static_helper_suffix(slot),
        value.projection.iter().filter_map(|step| match step {
            PlaceElem::Field { name, .. } => Some(name.as_str()),
            _ => None,
        }),
    );
    synthesize(
        builder,
        field_copier(name.clone(), receiver, result.clone(), fields, copy, span),
    );
    let owner_module = static_owner(&builder.program.statics[slot]);
    initialize_module_statics(builder, &owner_module, span);
    let output = temporary(builder, result, span);
    let callee = guarded_static_call(builder, slot, name, false)?;
    terminate_call(builder, callee, Vec::new(), output.clone(), span);
    if owned {
        builder.owned.push(output.local);
    }
    Ok(Some((output, owned)))
}

/// The guarded lookup helper's name, borrowed receiver, result and selected runtime callee.
struct StaticReader {
    name: String,
    receiver: PlanType,
    result: PlanType,
    callee: CalleeKind,
}

/// Clone the one value a key selects in a guarded dictionary, without copying the dictionary.
///
/// Evaluate the key before the accessor takes the shared guard. Only the selected value is cloned under the guard.
fn read_guarded_dictionary_entry(
    builder: &mut Builder,
    value: &SourcePlace,
    slot: usize,
    owner: &PlanType,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    let Some(PlaceElem::Index(index)) = value.projection.first() else {
        return Ok(None);
    };
    let Some(declaration) = guarded_entry_declaration(owner, span)? else {
        return Ok(None);
    };
    let [reference, key_type, formatter] = declaration.parameters.as_slice() else {
        return Err("guarded dictionary entry has no key ABI".into());
    };
    if is_computed_static(&builder.program.statics[slot]) {
        let owner_module = static_owner(&builder.program.statics[slot]);
        initialize_module_statics(builder, &owner_module, span);
    }
    let key = value_operand(builder, index, span)?;
    let Some(admitted) = owned_runtime_operand(builder, key, key_type, span)? else {
        return Err("unsupported Body IR collection runtime argument coercion".into());
    };
    let name = crate::static_guards::GuardedReadSignature::dictionary_entry_name(
        &builder.name,
        &static_binding_suffix(&builder.program.statics[slot], &builder.program.decorated_bindings),
    );
    let result = declaration.return_type.clone();
    let reader = StaticReader {
        name: name.clone(),
        receiver: reference.clone(),
        result: result.clone(),
        callee: CalleeKind::Instantiated(declaration.path.clone(), declaration.type_arguments.clone()),
    };
    let formatter_operand = crate::dictionary_key_text::dictionary_key_text(builder, &declaration, span)?
        .ok_or("guarded dictionary entry has no formatter")?;
    if !builder.synthesized.iter().any(|helper| helper.name == name) {
        builder
            .synthesized
            .push(static_entry_reader(reader, key_type, formatter, span));
    }
    builder.externals.push(declaration);
    let output = temporary(builder, result.clone(), span);
    let callee = guarded_static_call(builder, slot, name, false)?;
    terminate_call(builder, callee, vec![admitted, formatter_operand], output.clone(), span);
    // The cloned value is a new owner, as the value a snapshot's lookup clones is.
    let entry = &result;
    if *entry == PlanType::String || is_owned_collection(entry) || is_nominal_type(entry) {
        builder.owned.push(output.local);
    }
    Ok(Some(output))
}

/// Declare the existing copy-under-guard ABI for a dictionary whose key the runtime can observe.
pub(crate) fn guarded_entry_declaration(
    owner: &PlanType,
    span: &SourceSpan,
) -> Result<Option<ExternalFunction>, String> {
    if !matches!(owner, PlanType::Dict(..)) {
        return Ok(None);
    }
    let types = collection_arguments(owner);
    let [key, value] = types.as_slice() else {
        return Ok(None);
    };
    collection_declaration(
        owner,
        "get",
        vec![collection_reference(owner, false), key.clone()],
        value.clone(),
        span,
    )
    .map(Some)
}

/// Look one key up in the borrowed dictionary while the enclosing StaticMethod accessor keeps its guard alive.
fn static_entry_reader(reader: StaticReader, key: &PlanType, formatter: &PlanType, span: &SourceSpan) -> Function {
    let invocation = TerminatorKind::Call(
        Callee {
            kind: reader.callee,
            span: span.clone(),
        },
        vec![
            read_place(plan_place(1, span), false, span),
            read_place(plan_place(2, span), snapshot_owns(key), span),
            read_place(plan_place(3, span), false, span),
        ],
        plan_place(0, span),
        1,
        Unwind::Continue,
    );
    let local = |ty: &PlanType| Local {
        ty: ty.clone(),
        span: span.clone(),
    };
    let parameter = |name: &str, ty: &PlanType| Parameter {
        name: name.into(),
        ty: ty.clone(),
        span: span.clone(),
    };
    Function::new(
        reader.name,
        vec![
            parameter("__incan_receiver", &reader.receiver),
            parameter("__incan_key", key),
            parameter("__incan_formatter", formatter),
        ],
        reader.result.clone(),
        vec![
            local(&reader.result),
            local(&reader.receiver),
            local(key),
            local(formatter),
        ],
        vec![
            plan_block(Vec::new(), invocation, span),
            plan_block(Vec::new(), TerminatorKind::Return, span),
        ],
        span.clone(),
    )
}

/// Select the cell operation owned directly by this native unit, independently of its operands.
pub(crate) fn local_cell_snapshot(declaration: &StaticDeclaration, slot: usize) -> Option<CalleeKind> {
    if linked_static(declaration).is_some() {
        return None;
    }
    Some(CalleeKind::StaticLoad(plan_index(slot)))
}

/// Load a guarded snapshot; only computed storage enters module initialization before the load.
fn load_computed_static(builder: &mut Builder, slot: usize, ty: &PlanType, span: &SourceSpan) -> Result<Place, String> {
    if is_computed_static(&builder.program.statics[slot]) {
        let owner_module = static_owner(&builder.program.statics[slot]);
        initialize_module_statics(builder, &owner_module, span);
    }
    let snapshot = temporary(builder, ty.clone(), span);
    let declaration = &builder.program.statics[slot];
    if linked_static(declaration).is_some() {
        if matches!(
            declaration.canonical.kind,
            SemanticSourceTargetKind::Static | SemanticSourceTargetKind::Const
        ) {
            let callee = linked_snapshot_callee(builder, slot, ty, span)?;
            terminate_call(builder, callee, Vec::new(), snapshot.clone(), span);
        } else {
            let getter =
                linked_load_declaration(declaration, ty, span)?.ok_or("linked static has no producer getter")?;
            emit_declared_external(builder, getter, Vec::new(), snapshot.clone(), span);
        }
    } else {
        terminate_call(
            builder,
            local_cell_snapshot(declaration, slot).ok_or("missing local static snapshot linkage")?,
            Vec::new(),
            snapshot.clone(),
            span,
        );
    }
    if snapshot_owns(ty) {
        builder.owned.push(snapshot.local);
    }
    Ok(snapshot)
}

/// Select the snapshot shared by this frame's reads of a single checked linked binding.
pub(crate) fn linked_snapshot_declaration(
    declaration: &StaticDeclaration,
    decorated: &[DecoratorDeclaration],
    owner: &str,
    ty: &PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(crate::static_guards::GuardedReadSignature, FieldCopy), String> {
    let receiver = shared_receiver_type(ty.clone())?;
    let binding = static_binding_suffix(declaration, decorated);
    let name = format!("{owner}__incan_static_snapshot{binding}");
    let mut header = crate::static_guards::GuardedReadSignature::new(name, receiver.clone(), &[], ty.clone(), span);
    let copy = if snapshot_owns(ty) {
        let path = "core::clone::Clone::clone";
        externals.push(ExternalFunction {
            path: path.into(),
            type_arguments: vec![ty.clone()],
            parameters: vec![receiver.clone()],
            return_type: ty.clone(),
            span: span.clone(),
        });
        let callee = CalleeKind::Instantiated(path.into(), vec![ty.clone()]);
        header.native_effects.push(Callee {
            kind: callee.clone(),
            span: span.clone(),
        });
        FieldCopy::Clone {
            reference: receiver,
            callee,
        }
    } else {
        FieldCopy::Copy
    };
    Ok((header, copy))
}

/// Request the checked linked snapshot under the producer's guard without cloning it at publication.
fn linked_snapshot_callee(
    builder: &mut Builder,
    slot: usize,
    ty: &PlanType,
    span: &SourceSpan,
) -> Result<CalleeKind, String> {
    let (header, copy) = linked_snapshot_declaration(
        &builder.program.statics[slot],
        &builder.program.decorated_bindings,
        &builder.name,
        ty,
        span,
        &mut builder.externals,
    )?;
    let name = header.name;
    let callee = guarded_static_call(builder, slot, name.clone(), false)?;
    if !builder.synthesized.iter().any(|existing| existing.name == name) {
        let receiver = header
            .parameters
            .into_iter()
            .next()
            .ok_or("linked snapshot lost its guard ABI")?
            .ty;
        builder
            .synthesized
            .push(field_copier(name, receiver, header.result, Vec::new(), copy, span));
    }
    Ok(callee)
}

/// The plan place an element read selected, for a caller that needs storage rather than a value.
fn selected_place(selected: Operand) -> Result<Place, String> {
    match selected.kind {
        OperandKind::Copy(place) | OperandKind::Move(place) => Ok(place),
        OperandKind::Literal(_) => Err("unsupported Body IR computed static element without a place".into()),
    }
}

/// Select a native guarded static's projection, or return None for other storage.
///
/// A model field is copied alone and a keyed dictionary entry read under the storage guard; any other projection is
/// selected inside a fresh snapshot.
pub fn computed_static_root(
    builder: &mut Builder,
    value: &SourcePlace,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    let Some(global) = value.global() else {
        return Ok(None);
    };
    let slot = static_slot(&builder.program.statics, global)?;
    if !has_native_static_cell(&builder.program.statics[slot]) {
        return Ok(None);
    }
    let ty = static_carrier(builder, global)?;
    let indexed = has_element_steps(builder, ty.clone(), &value.projection)?;
    if !value.projection.is_empty()
        && !indexed
        && let Some((field, _)) = guarded_field(builder, value, slot, &ty, span)?
    {
        return Ok(Some(field));
    }
    if !value.projection.is_empty()
        && let Some(entry) = read_guarded_dictionary_entry(builder, value, slot, &ty, span)?
    {
        let selected = projected_element_read(builder, value, entry, 1, span)?;
        return Ok(Some(selected_place(selected)?));
    }
    let snapshot = load_computed_static(builder, slot, &ty, span)?;
    if value.projection.is_empty() {
        return Ok(Some(snapshot));
    }
    if indexed || is_owned_collection(&ty) {
        let selected = projected_element_read(builder, value, snapshot, 0, span)?;
        return Ok(Some(selected_place(selected)?));
    }
    Ok(Some(snapshot_projection(builder, value, snapshot, span)?))
}

/// The checked carrier a static place selects, without reading the static.
pub fn computed_static_type(builder: &Builder, value: &SourcePlace, global: &GlobalPlace) -> Result<PlanType, String> {
    let root = static_carrier(builder, global)?;
    value.projection.iter().try_fold(root, |ty, projection| {
        crate::element_places::projected_type(builder, ty, projection)
    })
}

/// Select a static place's checked field and payload path inside its loaded copy.
fn snapshot_projection(
    builder: &mut Builder,
    value: &SourcePlace,
    snapshot: Place,
    span: &SourceSpan,
) -> Result<Place, String> {
    let root = place_type(&builder.locals, &snapshot);
    let mut fields = field_path(builder.tables(), root, &value.projection, value.projection.len())?;
    let projection = if fields.len() == 1 && fields[0].variant >= 0 {
        let field = fields.remove(0);
        Projection::VariantField(field.variant, field.slot, field.ty)
    } else if fields.len() == 1 {
        let field = fields.remove(0);
        Projection::Field(field.slot, field.ty)
    } else {
        Projection::Fields(fields)
    };
    Ok(Place {
        local: snapshot.local,
        projection,
        span: span.clone(),
    })
}

/// Materialize the checked effect-free initializer without reading source syntax or replacing stored values.
fn static_initial_operand(
    builder: &mut Builder,
    initial: &StaticInitializer,
    ty: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    match initial {
        StaticInitializer::Literal(value) => scalar_operand(builder, &SourceOperand::Constant(value.clone()), span),
        StaticInitializer::List(values) => {
            let elements = values
                .iter()
                .map(|value| ArgumentElement::One(SourceOperand::Constant(value.clone())))
                .collect();
            let target = temporary(builder, ty.clone(), span);
            list_assignment(
                builder,
                target.clone(),
                &Rvalue::Aggregate(AggregateKind::List, elements),
                span,
            )?;
            Ok(read_place(target, true, span))
        }
        StaticInitializer::Dict(entries) => {
            let keys: Vec<SourceConstant> = entries.iter().map(|(key, _)| key.clone()).collect();
            let values: Vec<SourceConstant> = entries.iter().map(|(_, value)| value.clone()).collect();
            static_hashed_initial(builder, ty, &keys, &values, span)
        }
        StaticInitializer::Set(members) => static_hashed_initial(builder, ty, members, &[], span),
        StaticInitializer::Computed(_) => Err("invalid Body IR computed static as a literal initial value".into()),
        StaticInitializer::Linked(_) => Err("invalid Body IR linked static as a local initial value".into()),
    }
}

/// Build a dictionary from checked literal keys and their values, or a set from its members, in source order.
fn static_hashed_initial(
    builder: &mut Builder,
    ty: &PlanType,
    keys: &[SourceConstant],
    values: &[SourceConstant],
    span: &SourceSpan,
) -> Result<Operand, String> {
    let target = temporary(builder, ty.clone(), span);
    let output = begin_collection(builder, &target, span)?;
    let types = collection_arguments(ty);
    if types.len() == 2 && values.len() != keys.len() {
        return Err("invalid Body IR static dictionary entries".into());
    }
    if types.len() == 1 && !values.is_empty() {
        return Err("invalid Body IR static set members".into());
    }
    for (index, key) in keys.iter().enumerate() {
        let mut operands = vec![element_operand(
            builder,
            &SourceOperand::Constant(key.clone()),
            &types[0],
            span,
        )?];
        if types.len() == 2 {
            operands.push(element_operand(
                builder,
                &SourceOperand::Constant(values[index].clone()),
                &types[1],
                span,
            )?);
        }
        insert_collection(builder, &output, operands, span)?;
    }
    finish_collection(builder, &target, output, span);
    Ok(read_place(target, true, span))
}

/// Evaluate a write before committing it to a checker-authorized persistent cell.
pub fn write_static(
    module: &BodyIrModule,
    builder: &mut Builder,
    destination: &SourcePlace,
    global: &GlobalPlace,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    if global.write_policy == GlobalWritePolicy::ReadOnly
        || (destination.projection.is_empty() && global.write_policy != GlobalWritePolicy::Rebindable)
    {
        return Err("unsupported Body IR static write policy".into());
    }
    let slot = static_slot(&builder.program.statics, global)?;
    let ty = if has_native_static_cell(&builder.program.statics[slot]) {
        static_carrier(builder, global)?
    } else {
        model_type(builder.constructors(), builder.nominals(), &global.ty, "")?
    };
    if !destination.projection.is_empty() {
        if let PlanType::List(leaf, depth) = &ty
            && has_native_static_cell(&builder.program.statics[slot])
            && plan_index(destination.projection.len()) <= *depth
            && destination
                .projection
                .iter()
                .all(|step| matches!(step, PlaceElem::Index(_)))
        {
            let count = destination.projection.len();
            let indexed_depth = plan_index(count);
            let selected = list_element(leaf, depth - indexed_depth + 1);
            return write_guarded_list(builder, destination, slot, ty, selected, value, span);
        }
        if is_computed_static(&builder.program.statics[slot])
            && matches!(ty, PlanType::Model(..))
            && !has_element_steps(builder, ty.clone(), &destination.projection)?
        {
            return write_guarded_static_field(module, builder, destination, global, value, ty, span);
        }
        if matches!(ty, PlanType::Dict(..)) && matches!(destination.projection.as_slice(), [PlaceElem::Index(_)]) {
            return write_static_entry(builder, destination, global, value, span);
        }
        return crate::static_projections::write_projected_static(module, builder, destination, value, span);
    }
    let target = temporary(builder, ty, span);
    lower_local_assignment(module, builder, target.clone(), None, value, span)?;
    persist_static_value(builder, global, target, span)
}

/// Evaluate the checked indexes and replacement before taking the static's exclusive guard.
fn write_guarded_list(
    builder: &mut Builder,
    destination: &SourcePlace,
    slot: usize,
    ty: PlanType,
    element: PlanType,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    let Rvalue::Use(value) = value else {
        return Err("unsupported Body IR static list indexed rvalue".into());
    };
    let replacement = match value {
        SourceOperand::Constant(SourceConstant::None) => none_operand(builder, &element, span)?,
        _ => element_operand(builder, value, &element, span)?,
    };
    let index_count = destination.projection.len();
    let mut operands = Vec::with_capacity(index_count + 1);
    for index in 0..index_count {
        operands.push(list_index_operand(builder, destination, index, span)?);
    }
    operands.push(replacement);
    let name = format!(
        "{}__incan_static_list_write{}",
        builder.name,
        builder.static_helper_suffix(slot)
    );
    let inputs = GuardedListWrite {
        name: &name,
        reference: mutable_receiver_type(ty)?,
        index_count,
        element,
    };
    synthesize_guarded_list_writer(builder, inputs, span)?;
    let declaration = &builder.program.statics[slot];
    if is_computed_static(declaration) {
        let owner = static_owner(declaration);
        initialize_module_statics(builder, &owner, span);
    }
    let output = temporary(builder, PlanType::Unit, span);
    let callee = guarded_static_call(builder, slot, name, true)?;
    terminate_call(builder, callee, operands, output, span);
    Ok(())
}

/// The already-resolved inputs to a list write accessor.
struct GuardedListWrite<'a> {
    name: &'a str,
    reference: PlanType,
    index_count: usize,
    element: PlanType,
}

/// Inside the guard, use the same bounds checks, nested borrows and replacement as a local list write.
fn synthesize_guarded_list_writer(
    builder: &mut Builder,
    write: GuardedListWrite<'_>,
    span: &SourceSpan,
) -> Result<(), String> {
    let GuardedListWrite {
        name,
        reference,
        index_count,
        element,
    } = write;
    let element_local = plan_index(index_count) + 2;
    let owns_value = snapshot_owns(&element);
    let mut parameters = vec![Parameter {
        name: "__incan_list".into(),
        ty: reference,
        span: span.clone(),
    }];
    for index in 0..index_count {
        parameters.push(Parameter {
            name: format!("__incan_index_{index}"),
            ty: PlanType::Int,
            span: span.clone(),
        });
    }
    parameters.push(Parameter {
        name: "__incan_value".into(),
        ty: element,
        span: span.clone(),
    });
    let locals = std::iter::once(PlanType::Unit)
        .chain(parameters.iter().map(|parameter| parameter.ty.clone()))
        .map(|ty| Local { ty, span: span.clone() })
        .collect();
    let frame = SyntheticFrame {
        locals,
        parameter_count: plan_index(parameters.len()),
        file: span.file.to_string(),
        module_identity: builder.module_identity.clone(),
        unions: Vec::new(),
        intrinsics: Vec::new(),
        name: name.into(),
        owned: if owns_value { vec![element_local] } else { Vec::new() },
    };
    let mut writer = synthetic_builder(builder.program.clone(), frame);
    writer.new_block(span);
    let mut receiver = plan_place(1, span);
    for index in 2..element_local - 1 {
        receiver = borrow_element_mut(
            &mut writer,
            receiver,
            read_place(plan_place(index, span), false, span),
            span,
        )?;
    }
    let index = read_place(plan_place(element_local - 1, span), false, span);
    let value = read_place(plan_place(element_local, span), owns_value, span);
    set_list_element(&mut writer, receiver, index, value, span)?;
    writer.emit(plan_assign(
        plan_place(0, span),
        RvalueKind::Use(literal(Constant::Unit, span)),
        span,
    ));
    writer.finish(TerminatorKind::Return, span);
    builder.externals.extend(writer.externals);
    synthesize(
        builder,
        Function::new(
            name.into(),
            parameters,
            PlanType::Unit,
            writer.locals,
            writer.blocks,
            span.clone(),
        ),
    );
    Ok(())
}

/// Evaluate the replacement before locking storage, then replace only the checked field under its exclusive guard.
fn write_guarded_static_field(
    module: &BodyIrModule,
    builder: &mut Builder,
    destination: &SourcePlace,
    global: &GlobalPlace,
    value: &Rvalue,
    owner: PlanType,
    span: &SourceSpan,
) -> Result<(), String> {
    let fields = field_path(
        builder.tables(),
        owner.clone(),
        &destination.projection,
        destination.projection.len(),
    )?;
    let Some(last) = fields.last() else {
        return Err("invalid Body IR static field write without a field".into());
    };
    let selected = last.ty.clone();
    let slot = static_slot(&builder.program.statics, global)?;
    let name = StaticFieldWriter::name(&builder.name, &builder.static_helper_suffix(slot));
    let writer = StaticFieldWriter::new(name.clone(), owner, selected.clone(), span)?;
    let replacement = temporary(builder, selected, span);
    lower_local_assignment(module, builder, replacement.clone(), None, value, span)?;
    builder.externals.push(writer.replacement());
    synthesize(builder, writer.lower(fields));
    let owner_module = static_owner(&builder.program.statics[slot]);
    initialize_module_statics(builder, &owner_module, span);
    forget_owned(builder, replacement.local);
    let output = temporary(builder, PlanType::Unit, span);
    let callee = guarded_static_call(builder, slot, name, true)?;
    terminate_call(builder, callee, vec![read_place(replacement, true, span)], output, span);
    Ok(())
}

/// Write one static dictionary entry: evaluate the value and then the key, then insert them. A dictionary static's
/// native cell takes the entry in place under its exclusive guard; any other storage inserts into its current snapshot
/// and commits that snapshot.
///
/// The storage is read only after both are evaluated, so a value that itself changes the static is not overwritten by
/// a stale copy.
fn write_static_entry(
    builder: &mut Builder,
    destination: &SourcePlace,
    global: &GlobalPlace,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    if destination.projection.len() != 1 {
        return Err("unsupported Body IR nested static dictionary mutation".into());
    }
    let types = collection_arguments(&static_carrier(builder, global)?);
    if types.len() != 2 {
        return Err("unsupported Body IR static set indexing assignment".into());
    }
    let Rvalue::Use(operand) = value else {
        return Err("unsupported Body IR static dictionary indexed rvalue".into());
    };
    let argument = element_operand(builder, operand, &types[1], span)?;
    let PlaceElem::Index(index) = &destination.projection[0] else {
        return Err("unsupported Body IR static dictionary mutation projection".into());
    };
    let key = element_operand(builder, index, &types[0], span)?;
    // A dictionary static's own cell takes the one entry under its exclusive guard, so nothing else is copied.
    if let Some((slot, ty)) = guarded_dictionary_static(builder, global)? {
        return GuardedHashMutation::Insert.emit(builder, slot, &ty, vec![key, argument], span);
    }
    let receiver = list_base_place(builder, destination, span)?;
    insert_collection(builder, &receiver, vec![key, argument], span)?;
    persist_static_value(builder, global, receiver, span)
}

/// Commit an evaluated primitive or collection replacement to its exact canonical storage slot.
pub fn persist_static_value(
    builder: &mut Builder,
    global: &GlobalPlace,
    target: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let slot = static_slot(&builder.program.statics, global)?;
    if has_native_static_cell(&builder.program.statics[slot]) {
        return store_computed_static(builder, global, slot, target, span);
    }
    let owner_module = static_owner(&builder.program.statics[slot]);
    initialize_module_statics(builder, &owner_module, span);
    let ty = model_type(builder.constructors(), builder.nominals(), &global.ty, "")?;
    if place_type(&builder.locals, &target) != ty {
        return Err("invalid Body IR static replacement carrier".into());
    }
    let operation = ScalarCellOperation::select(&ty, true)?;
    let output = temporary(builder, PlanType::Unit, span);
    let moved = ty == PlanType::String || is_owned_collection(&ty);
    if persist_linked_static(builder, slot, &ty, &target, moved, &output, span)? {
        return Ok(());
    }
    emit_declared_external(
        builder,
        operation.declare(span),
        vec![
            unit_operand(span),
            literal(Constant::Int(plan_index(slot)), span),
            read_place(target, moved, span),
        ],
        output,
        span,
    );
    Ok(())
}

/// Replace a native guarded static's value after evaluation; only computed storage enters module initialization
/// before the write (RFC 052).
fn store_computed_static(
    builder: &mut Builder,
    global: &GlobalPlace,
    slot: usize,
    target: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let ty = static_carrier(builder, global)?;
    if place_type(&builder.locals, &target) != ty {
        return Err("unsupported Body IR computed static replacement carrier".into());
    }
    if is_computed_static(&builder.program.statics[slot]) {
        let owner_module = static_owner(&builder.program.statics[slot]);
        initialize_module_statics(builder, &owner_module, span);
    }
    let output = temporary(builder, PlanType::Unit, span);
    let moved = snapshot_owns(&ty);
    if persist_linked_static(builder, slot, &ty, &target, moved, &output, span)? {
        return Ok(());
    }
    terminate_call(
        builder,
        CalleeKind::StaticStore(plan_index(slot)),
        vec![read_place(target, moved, span)],
        output,
        span,
    );
    Ok(())
}

/// Persist a write through the selected producer accessor when this frame borrows a Loaf's storage.
fn persist_linked_static(
    builder: &mut Builder,
    slot: usize,
    ty: &PlanType,
    value: &Place,
    moved: bool,
    output: &Place,
    span: &SourceSpan,
) -> Result<bool, String> {
    let declaration = &builder.program.statics[slot];
    let Some(linkage) = linked_store_declaration(declaration, ty, span)? else {
        return Ok(false);
    };
    emit_declared_external(
        builder,
        linkage,
        vec![read_place(value.clone(), moved, span)],
        output.clone(),
        span,
    );
    Ok(true)
}

/// Resolve the exact producer setter and checked stored carrier used by a linked cell write.
pub(crate) fn linked_store_declaration(
    declaration: &StaticDeclaration,
    ty: &PlanType,
    span: &SourceSpan,
) -> Result<Option<ExternalFunction>, String> {
    let Some(accessors) = linked_static(declaration) else {
        return Ok(None);
    };
    let store = accessors
        .store
        .as_deref()
        .ok_or("linked static has no writable producer storage")?;
    let path = linked_static_item(declaration, store).ok_or("linked static has no declaring Loaf")?;
    Ok(Some(ExternalFunction {
        path,
        type_arguments: Vec::new(),
        parameters: vec![ty.clone()],
        return_type: PlanType::Unit,
        span: span.clone(),
    }))
}

//! Computed and literal module statics planned as guarded adapter cells (RFC 052), and their reads.

use incan_mir_plan_native::{
    Callee, CalleeKind, Constant, EnumDeclaration, ExternalFunction, FieldProjection, Function, Local, Operand,
    OperandKind, Parameter, Place, PlanType, Projection, RvalueKind, SourceSpan, StaticCell, TerminatorKind, Unwind,
    assign as plan_assign, block as plan_block, place as plan_place, source_span as plan_span,
};
use incan_semantics_core::body_ir::{
    AggregateKind, ArgumentElement, Body, BodyIrModule, Constant as SourceConstant, GlobalPlace, GlobalWritePolicy,
    Operand as SourceOperand, OwnershipFact, Place as SourcePlace, PlaceElem, Rvalue, StaticInitializer,
};
use incan_semantics_core::{IncanType, SemanticSourceTargetKind};

use crate::assignments::lower_local_assignment;
use crate::carrier_operands::element_operand;
use crate::checked_values::{scalar_operand, target_read};
use crate::closure_lifting::synthesize;
use crate::closures::callable_copy_type;
use crate::collections::{
    begin_collection, collection_arguments, collection_name, collection_reference, finish_collection,
    insert_collection, is_collection, is_owned_collection, owned_runtime_operand,
};
use crate::computed_statics::{
    ModuleInitializer, guarded_static_call, has_native_static_cell, initialize_module_statics, is_computed_static,
    linked_static, linked_static_item, module_initialization_externals, module_static_key, static_initializer_name,
    static_owner, unit_operand,
};
use crate::decls::{static_accessors, static_slot};
use crate::decorator_caches::DecoratorFrame;
use crate::element_borrows::borrow_element_mut;
use crate::element_places::has_element_steps;
use crate::frame::{Builder, external_call, forget_owned, literal, place_type, read_place, temporary, terminate_call};
use crate::frame_instances::{FunctionNames, append_synthesized, function_names, merge_externals, named_functions};
use crate::frozen_plan::frozen_observation_type;
use crate::function_frames::{lower_frame_body, lower_function, prepare_frame_declaration};
use crate::hashed_collections::dictionary_value_read;
use crate::layout_types::{mutable_receiver_type, native_source_type, shared_receiver_type};
use crate::list_methods::set_list_element;
use crate::list_values::{list_assignment, list_base_place, list_index_operand, projected_element_read, value_operand};
use crate::lists::{is_owned_list, list_element};
use crate::lowering::Inventories;
use crate::matches::read_generic_decorator;
use crate::models::{field_path, model_type};
use crate::namespace_executable::NamespaceBodyDemand;
use crate::numerics::numeric_carrier;
use crate::options::none_operand;
use crate::plan_indices::plan_index;
use crate::program_context::ProgramContext;
use crate::statements::is_nominal_type;
use crate::static_guards::{FieldCopy, field_copier, field_copy, guarded_dictionary_static, guarded_insert};
use crate::string_input::{SyntheticFrame, synthetic_builder};
use crate::type_parameters::merge_instance_requests;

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
    for slot in start_slot..module.static_declarations.len() {
        let declaration = &module.static_declarations[slot];
        if linked_static(declaration).is_some() {
            continue;
        }
        for binding in &module.decorated_bindings {
            if binding.original_body.canonical.as_ref() == Some(&declaration.canonical) {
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
                    DecoratorFrame::Normal,
                )?;
                original.name = format!("{}__incan_original", original.name);
                if !named_functions(&mut names, &inventories.functions, &original.name).is_empty() {
                    return Err("unsupported Body IR original callable name collision".into());
                }
                inventories.functions.push(original.into());
                append_synthesized(&mut inventories.functions, &mut names, synthesized)?;
                merge_externals(&mut inventories.externals, runtime)?;
                merge_instance_requests(&mut inventories.instances, pending);
            }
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
            StaticInitializer::List(_) | StaticInitializer::Dict(_) => {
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
                let (cell, initializer, runtime) =
                    lower_literal_static(module, program, slot, unions, intrinsics, file)?;
                cells.push(cell);
                inventories.functions.push(initializer.into());
                merge_externals(&mut inventories.externals, runtime)?;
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
    let frame = prepare_frame_declaration(
        module,
        program,
        lowered.body,
        unions,
        source,
        file,
        intrinsics,
        &[],
        DecoratorFrame::Normal,
        lowered.body.is_generator(),
    )?;
    let key = module_static_key(&program.statics, &owner);
    let module_initialization =
        (!keys.contains(&key)).then(|| ModuleInitializer::checked(&program.statics, key, frame.span()));
    let cell = declare_computed_cell(module, program, unions, intrinsics, lowered.slot, key, frame.span());
    let executable = program
        .recorded
        .executable(lowered.body, NamespaceBodyDemand::StaticInitializer)?;
    let (mut initializer, runtime, pending, synthesized) = lower_frame_body(
        module,
        program,
        &executable,
        unions,
        source,
        file,
        intrinsics,
        &[],
        frame,
    )?;
    drop(executable);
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
        merge_externals(&mut inventories.externals, externals)?;
    }
    inventories.functions.push(initializer.into());
    append_synthesized(&mut inventories.functions, names, synthesized)?;
    merge_externals(&mut inventories.externals, runtime)?;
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
        initializer: static_initializer_name(declaration),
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

/// Prepare the checked guarded cell, then build its literal list or dictionary initializer.
fn lower_literal_static(
    module: &BodyIrModule,
    program: &ProgramContext,
    slot: usize,
    unions: &[IncanType],
    intrinsics: &[EnumDeclaration],
    file: &str,
) -> Result<(StaticCell, Function, Vec<ExternalFunction>), String> {
    let declaration = &module.static_declarations[slot];
    let ty = native_source_type(
        &program.constructors,
        &module.nominal_declarations,
        &module.enum_declarations,
        unions,
        &declaration.ty,
        intrinsics,
        "",
    )?;
    let span = plan_span(file, 1, 1);
    let name = static_initializer_name(declaration);
    let cell = StaticCell {
        slot: plan_index(slot),
        ty: ty.clone(),
        initializer: name.clone(),
        span: span.clone(),
        module_completion: false,
    };
    let frame = SyntheticFrame {
        locals: vec![Local {
            ty: ty.clone(),
            span: span.clone(),
        }],
        parameter_count: 0,
        file: file.to_string(),
        module_identity: static_owner(declaration),
        unions: unions.to_vec(),
        intrinsics: intrinsics.to_vec(),
        name: name.clone(),
        owned: Vec::new(),
    };
    let mut builder = synthetic_builder(program.clone(), frame);
    builder.new_block(&span);
    let value = static_initial_operand(&mut builder, &declaration.initial, &ty, &span)?;
    builder.emit(plan_assign(plan_place(0, &span), RvalueKind::Use(value), &span));
    builder.finish(TerminatorKind::Return, &span);
    let function = Function::new(name, Vec::new(), ty, builder.locals, builder.blocks, span);
    Ok((cell, function, builder.externals))
}

/// Whether a loaded static value owns resources its frame must drop, rather than being a plain copy.
pub fn snapshot_owns(ty: &PlanType) -> bool {
    if numeric_carrier(ty) || matches!(ty, PlanType::Bool | PlanType::Unit) || frozen_observation_type(ty) {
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
    let target = if let Some(accessors) = linked_static(&statics[slot]) {
        let getter =
            linked_static_item(&statics[slot], &accessors.load).ok_or("linked static has no declaring Loaf")?;
        let target = temporary(builder, ty.clone(), span);
        external_call(
            builder,
            &getter,
            Vec::new(),
            ty.clone(),
            Vec::new(),
            target.clone(),
            span,
        );
        target
    } else {
        let (read_cell, _) = static_accessors(&ty)?;
        let initial = static_initial_operand(builder, &statics[slot].initial, &ty, span)?;
        let target = temporary(builder, ty.clone(), span);
        external_call(
            builder,
            read_cell,
            vec![PlanType::U64, PlanType::Int, ty.clone()],
            ty.clone(),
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
    let mut name = format!(
        "{}__incan_static_field{}",
        builder.name,
        builder.static_helper_suffix(slot)
    );
    for step in &value.projection {
        if let PlaceElem::Field { name: field, .. } = step {
            name.push('_');
            name.push_str(&hex::encode(field));
        }
    }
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

/// One synthesized StaticMethod accessor: its name, borrowed receiver, result and the call it makes.
struct StaticReader {
    name: String,
    receiver: PlanType,
    result: PlanType,
    callee: CalleeKind,
}

/// Clone the one value a key selects in a guarded dictionary, without copying the dictionary.
///
/// The key is evaluated before its accessor takes the shared storage guard, and only the selected value is cloned
/// under it. Text, numeric and boolean keys are read this way; any other key keeps the snapshot read and its refusals.
fn read_guarded_dictionary_entry(
    builder: &mut Builder,
    value: &SourcePlace,
    slot: usize,
    owner: &PlanType,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    if !matches!(owner, PlanType::Dict(..)) {
        return Ok(None);
    }
    let types = collection_arguments(owner);
    if types.len() != 2 {
        return Ok(None);
    }
    if types[0] != PlanType::String && types[0] != PlanType::Bool && !numeric_carrier(&types[0]) {
        return Ok(None);
    }
    let Some(PlaceElem::Index(index)) = value.projection.first() else {
        return Ok(None);
    };
    if is_computed_static(&builder.program.statics[slot]) {
        let owner_module = static_owner(&builder.program.statics[slot]);
        initialize_module_statics(builder, &owner_module, span);
    }
    let key = value_operand(builder, index, span)?;
    let Some(admitted) = owned_runtime_operand(builder, key, &types[0], span)? else {
        return Err("unsupported Body IR collection runtime argument coercion".into());
    };
    let reference = collection_reference(owner, false);
    let path = format!("incan_native_runtime::{}", collection_name(owner, "get")?);
    builder.externals.push(ExternalFunction {
        path: path.clone(),
        type_arguments: types.clone(),
        parameters: vec![reference.clone(), types[0].clone()],
        return_type: types[1].clone(),
        span: span.clone(),
    });
    let name = format!(
        "{}__incan_static_entry{}",
        builder.name,
        builder.static_helper_suffix(slot)
    );
    let reader = StaticReader {
        name: name.clone(),
        receiver: reference,
        result: types[1].clone(),
        callee: CalleeKind::Instantiated(path, types.clone()),
    };
    synthesize(builder, static_entry_reader(reader, &types[0], span));
    let output = temporary(builder, types[1].clone(), span);
    let callee = guarded_static_call(builder, slot, name, false)?;
    terminate_call(builder, callee, vec![admitted], output.clone(), span);
    // The cloned value is a new owner, as the value a snapshot's lookup clones is.
    let entry = &types[1];
    if *entry == PlanType::String || is_owned_collection(entry) || is_nominal_type(entry) || is_owned_list(entry) {
        builder.owned.push(output.local);
    }
    Ok(Some(output))
}

/// Look one key up in the borrowed dictionary while the enclosing StaticMethod accessor keeps its guard alive.
fn static_entry_reader(reader: StaticReader, key: &PlanType, span: &SourceSpan) -> Function {
    let invocation = TerminatorKind::Call(
        Callee {
            kind: reader.callee,
            span: span.clone(),
        },
        vec![
            read_place(plan_place(1, span), false, span),
            read_place(plan_place(2, span), snapshot_owns(key), span),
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
        ],
        reader.result.clone(),
        vec![local(&reader.result), local(&reader.receiver), local(key)],
        vec![
            plan_block(Vec::new(), invocation, span),
            plan_block(Vec::new(), TerminatorKind::Return, span),
        ],
        span.clone(),
    )
}

/// Load a guarded snapshot; only computed storage enters module initialization before the load.
fn load_computed_static(builder: &mut Builder, slot: usize, ty: &PlanType, span: &SourceSpan) -> Result<Place, String> {
    if is_computed_static(&builder.program.statics[slot]) {
        let owner_module = static_owner(&builder.program.statics[slot]);
        initialize_module_statics(builder, &owner_module, span);
    }
    let snapshot = temporary(builder, ty.clone(), span);
    let declaration = &builder.program.statics[slot];
    if let Some(accessors) = linked_static(declaration) {
        if matches!(
            declaration.canonical.kind,
            SemanticSourceTargetKind::Static | SemanticSourceTargetKind::Const
        ) {
            let callee = linked_snapshot_callee(builder, slot, ty, span)?;
            terminate_call(builder, callee, Vec::new(), snapshot.clone(), span);
        } else {
            let path = linked_static_item(declaration, &accessors.load).ok_or("linked static has no declaring Loaf")?;
            external_call(
                builder,
                &path,
                Vec::new(),
                ty.clone(),
                Vec::new(),
                snapshot.clone(),
                span,
            );
        }
    } else {
        terminate_call(
            builder,
            CalleeKind::StaticLoad(plan_index(slot)),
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

/// Request an owned snapshot at the linked read. The declaring Loaf only supplies the guard and never requires
/// Clone to publish a cell. The reader selects Clone for an owning carrier and copies a plain carrier in place.
fn linked_snapshot_callee(
    builder: &mut Builder,
    slot: usize,
    ty: &PlanType,
    span: &SourceSpan,
) -> Result<CalleeKind, String> {
    let receiver = shared_receiver_type(ty.clone())?;
    let copy = if snapshot_owns(ty) {
        let path = "core::clone::Clone::clone";
        builder.externals.push(ExternalFunction {
            path: path.into(),
            type_arguments: vec![ty.clone()],
            parameters: vec![receiver.clone()],
            return_type: ty.clone(),
            span: span.clone(),
        });
        FieldCopy::Clone {
            reference: receiver.clone(),
            callee: CalleeKind::Instantiated(path.into(), vec![ty.clone()]),
        }
    } else {
        FieldCopy::Copy
    };
    let name = format!(
        "{}__incan_static_snapshot{}",
        builder.name,
        builder.static_helper_suffix(slot)
    );
    let callee = guarded_static_call(builder, slot, name.clone(), false)?;
    synthesize(
        builder,
        field_copier(name, receiver, ty.clone(), Vec::new(), copy, span),
    );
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
    let reference = mutable_receiver_type(selected.clone())?;
    let root_reference = mutable_receiver_type(owner)?;
    let replacement = temporary(builder, selected.clone(), span);
    lower_local_assignment(module, builder, replacement.clone(), None, value, span)?;
    let slot = static_slot(&builder.program.statics, global)?;
    let name = format!(
        "{}__incan_static_write{}",
        builder.name,
        builder.static_helper_suffix(slot)
    );
    let path = "core::mem::replace";
    builder.externals.push(ExternalFunction {
        path: path.into(),
        type_arguments: vec![selected.clone()],
        parameters: vec![reference.clone(), selected.clone()],
        return_type: selected.clone(),
        span: span.clone(),
    });
    let writer = static_field_writer(&name, root_reference, fields, selected, reference, span);
    synthesize(builder, writer);
    let owner_module = static_owner(&builder.program.statics[slot]);
    initialize_module_statics(builder, &owner_module, span);
    forget_owned(builder, replacement.local);
    let output = temporary(builder, PlanType::Unit, span);
    let callee = guarded_static_call(builder, slot, name, true)?;
    terminate_call(builder, callee, vec![read_place(replacement, true, span)], output, span);
    Ok(())
}

/// Replace before dropping the old field, so storage remains initialized even if its destructor unwinds.
fn static_field_writer(
    name: &str,
    root_reference: PlanType,
    fields: Vec<FieldProjection>,
    selected: PlanType,
    reference: PlanType,
    span: &SourceSpan,
) -> Function {
    let field = Place {
        local: 1,
        projection: Projection::DerefFields(fields),
        span: span.clone(),
    };
    let borrow = plan_assign(plan_place(3, span), RvalueKind::MutBorrow(field), span);
    let replace = TerminatorKind::Call(
        Callee {
            kind: CalleeKind::Instantiated("core::mem::replace".into(), vec![selected.clone()]),
            span: span.clone(),
        },
        vec![
            read_place(plan_place(3, span), true, span),
            read_place(plan_place(2, span), true, span),
        ],
        plan_place(4, span),
        1,
        Unwind::Continue,
    );
    let finished = plan_assign(
        plan_place(0, span),
        RvalueKind::Use(literal(Constant::Unit, span)),
        span,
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
        name.to_string(),
        vec![
            parameter("__incan_root", &root_reference),
            parameter("__incan_value", &selected),
        ],
        PlanType::Unit,
        vec![
            local(&PlanType::Unit),
            local(&root_reference),
            local(&selected),
            local(&reference),
            local(&selected),
        ],
        vec![
            plan_block(vec![borrow], replace, span),
            plan_block(
                Vec::new(),
                TerminatorKind::Drop(plan_place(4, span), 2, Unwind::Continue),
                span,
            ),
            plan_block(vec![finished], TerminatorKind::Return, span),
        ],
        span.clone(),
    )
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
        return guarded_insert(builder, slot, &ty, key, argument, span);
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
    let (_, write_cell) = static_accessors(&ty)?;
    let output = temporary(builder, PlanType::Unit, span);
    let moved = ty == PlanType::String || is_owned_collection(&ty);
    if persist_linked_static(builder, slot, &ty, &target, moved, &output, span)? {
        return Ok(());
    }
    external_call(
        builder,
        write_cell,
        vec![PlanType::U64, PlanType::Int, ty],
        PlanType::Unit,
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
    let Some(accessors) = linked_static(declaration) else {
        return Ok(false);
    };
    let store = accessors
        .store
        .as_deref()
        .ok_or("linked static has no writable producer storage")?;
    let path = linked_static_item(declaration, store).ok_or("linked static has no declaring Loaf")?;
    external_call(
        builder,
        &path,
        vec![ty.clone()],
        PlanType::Unit,
        vec![read_place(value.clone(), moved, span)],
        output.clone(),
        span,
    );
    Ok(true)
}

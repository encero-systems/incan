//! Closed generic instances: their frames, native layouts and the plan inventories they extend.

use std::collections::BTreeMap;

use incan_mir_plan_native::{
    Carrier, EnumDeclaration, ExternalFunction, Function, FunctionSlot, GenericLoan, PlanType, StaticCell,
    UnitNominals, carrier_position,
};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{Body, BodyIrModule, DecoratedInitialization};

use crate::async_::evaluator_name;
use crate::checked_values::location;
use crate::classes::body_module_identity;
use crate::decls::{library_enum_item, library_item};
use crate::decorator_caches::{CachedBinding, cached_binding_frames, frame_signature};
use crate::decorator_caches::{DecoratorFrame, validate_binding_policy};
use crate::function_frames::{FrameSelection, lower_function};
use crate::generators::append_generator_constructor;
use crate::instance_products::{
    InstanceProducts, InstanceSource, instance_key, retain_instance_product, reused_instance,
};
use crate::layout_types::native_source_type;
use crate::lowering::Inventories;
use crate::namespace_executable::NamespaceBodyDemand;
use crate::native_type_identity::ConstructorIndex;
use crate::nominal_instances::NominalInstance;
use crate::nominal_instances::retain_frame_nominals;
use crate::nominal_records::{product_nominal_table, sync_carriers, sync_product_models};
use crate::options::retain_instance_carriers;
use crate::plan_indices::{plan_index, table_position};
use crate::program_context::ProgramContext;
use crate::program_context::retain_nominal_tables;
use crate::runtime_calls::{
    GovernedFrames, RuntimeInventories, redirect_runtime_calls, retain_runtime_instances, runtime_redirects,
};
use crate::runtime_requirements::RuntimeRetention;
use crate::signature_lifetimes::{LinkedLoan, SignatureLayouts, generic_loans, stored_signature_lifetimes};
use crate::type_parameters::merge_instance_requests;
use crate::type_parameters::{
    Instance, callable_storage_arguments, enqueue_instances, instance_queue, instantiate, instantiate_declaration,
};
use crate::unions::collect_unions;

/// Drain checked instances through an explicit mutable loan and append native layouts in place.
#[allow(clippy::too_many_arguments)]
pub fn lower_instances(
    template_constructors: &ConstructorIndex,
    context: &mut BodyIrModule,
    templates: &BodyIrModule,
    program: &mut ProgramContext,
    instances: &mut Vec<Instance>,
    unions: &[IncanType],
    sources: &[String],
    files: &[String],
    owners: &[String],
    inventories: &mut Inventories,
    intrinsics: &mut Vec<EnumDeclaration>,
    nominal_instances: &mut Vec<NominalInstance>,
    cells: &mut Vec<StaticCell>,
    products: Option<&InstanceProducts>,
) -> Result<RuntimeRetention, crate::LoweringError> {
    let mut queue = instance_queue();
    let mut runtime_unions = unions.to_vec();
    let mut redirects = runtime_redirects();
    let mut names = function_names();
    let mut nominals = product_nominal_table(program, intrinsics, products.map(|keyed| keyed.directory.as_str()));
    let governed_runtime = !context.runtime_callable_bindings.is_empty()
        || !context.runtime_binding_scopes.is_empty()
        || governed_runtime_module(owners);
    if governed_runtime {
        let frames = GovernedFrames {
            template_constructors,
            templates,
            program,
            nominal_instances,
            instances,
        };
        let runtime = RuntimeInventories {
            functions: &mut inventories.functions,
            externals: &mut inventories.externals,
            intrinsics,
            unions: &mut runtime_unions,
        };
        retain_runtime_instances(context, frames, runtime, &mut redirects)?;
    }
    let source_indexes = owners.iter().map(String::as_str).zip(0..).collect();
    enqueue_instances(&mut queue, instances);
    while let Some(request) = queue.pending.pop_front() {
        let body = instantiate_declaration(&request.body, &request.arguments, &request.owned_callable_slots)?;
        let storage_arguments =
            callable_storage_arguments(&request.body, &request.arguments, &request.owned_callable_slots)?;
        let (lifetimes, linked_loans) = instance_signature(templates, template_constructors, &request)?;
        let (role, source_index) = prepare_instance_carriers(
            template_constructors,
            context,
            templates,
            program,
            &body,
            &request,
            &source_indexes,
            files,
            nominal_instances,
            &mut runtime_unions,
            intrinsics,
        )?;
        let decorated = DecoratedInstance {
            body: &body,
            arguments: &request.arguments,
            owned_callable_slots: &request.owned_callable_slots,
            source: &sources[source_index],
            file: &files[source_index],
        };
        let queues = (&mut names, &mut *instances, &mut *cells);
        retain_generic_decorator_frames(context, program, &decorated, unions, intrinsics, inventories, queues)?;
        enqueue_instances(&mut queue, instances);
        let mut frame = InstanceFrame {
            request: &request,
            body,
            role,
            storage_arguments: &storage_arguments,
            lifetimes,
            linked_loans,
            source: &sources[source_index],
            file: &files[source_index],
        };
        let keyed = (products, &mut nominals);
        let mut scheduled = lower_instance_frame(
            context,
            program,
            &mut frame,
            unions,
            &runtime_unions,
            intrinsics,
            inventories,
            &mut names,
            keyed,
        )?;
        enqueue_instances(&mut queue, &mut scheduled);
        if governed_runtime {
            let frames = GovernedFrames {
                template_constructors,
                templates,
                program,
                nominal_instances,
                instances,
            };
            let runtime = RuntimeInventories {
                functions: &mut inventories.functions,
                externals: &mut inventories.externals,
                intrinsics,
                unions: &mut runtime_unions,
            };
            retain_runtime_instances(context, frames, runtime, &mut redirects)?;
            enqueue_instances(&mut queue, instances);
        }
    }
    // Runtime declarations are preflighted before plan construction. Retain this check as a fail-closed assertion
    // against a future lowering operation bypassing that authenticated facade inventory.
    if !redirects.missing.is_empty() {
        return Ok(RuntimeRetention::NeedsRuntime(redirects.missing));
    }
    redirect_runtime_calls(&mut inventories.functions, &redirects)?;
    Ok(RuntimeRetention::Complete)
}

/// Resolve the closed instance's stored argument loans and its template's linked nominal loans.
fn instance_signature(
    templates: &BodyIrModule,
    constructors: &ConstructorIndex,
    request: &Instance,
) -> Result<(Vec<Vec<String>>, Vec<LinkedLoan>), String> {
    let parameters = &request.body.type_parameters;
    let lifetimes = stored_signature_lifetimes(&request.body, parameters, &request.arguments, templates, constructors)?;
    let layouts = SignatureLayouts {
        module: templates,
        constructors,
    };
    Ok((
        lifetimes,
        layouts.linked_loans(&request.body, parameters, &request.arguments),
    ))
}

/// Extend the shared nominal context for a closed frame before either its Plan lookup or its lowering.
#[allow(clippy::too_many_arguments)]
fn prepare_instance_carriers(
    template_constructors: &ConstructorIndex,
    context: &mut BodyIrModule,
    templates: &BodyIrModule,
    program: &mut ProgramContext,
    body: &Body,
    request: &Instance,
    source_indexes: &BTreeMap<&str, usize>,
    files: &[String],
    nominal_instances: &mut Vec<NominalInstance>,
    runtime_unions: &mut Vec<IncanType>,
    intrinsics: &mut Vec<EnumDeclaration>,
) -> Result<(DecoratorFrame, usize), crate::LoweringError> {
    let declarations = retain_frame_nominals(template_constructors, context, templates, body, nominal_instances)?;
    if !declarations.is_empty() {
        context.nominal_declarations.extend(declarations);
        *runtime_unions = collect_unions(context);
    }
    let selection = instance_frame_selection(body, request.original_callable, source_indexes)?;
    retain_nominal_tables(program, context)?;
    retain_instance_carriers(
        &program.constructors,
        context,
        intrinsics,
        body,
        &request.body,
        &files[selection.1],
        &program.recorded,
        selection.0.checked_role(),
    )?;
    Ok(selection)
}

/// One closed instance and the source frame it lowers in.
struct InstanceFrame<'a> {
    request: &'a Instance,
    body: Body,
    role: DecoratorFrame,
    storage_arguments: &'a [IncanType],
    lifetimes: Vec<Vec<String>>,
    linked_loans: Vec<LinkedLoan>,
    source: &'a str,
    file: &'a str,
}

impl InstanceFrame<'_> {
    /// Keep a live template borrowed through product selection. Only a miss copies its executable fields.
    /// A frame with a checked lease restores those fields directly from the selected reader.
    fn attach_live_execution(&mut self, program: &ProgramContext) -> Result<(), String> {
        if !program
            .recorded
            .is_deferred_role(&self.body, self.role.checked_role())?
        {
            let template = &self.request.body;
            self.body.block.stmts.clone_from(&template.block.stmts);
            self.body.scopes.clone_from(&template.scopes);
            self.body.panic_facts.clone_from(&template.panic_facts);
        }
        Ok(())
    }

    /// Resolve generator ownership from the template or its authenticated role record after closing the signature.
    fn is_generator(&self, program: &ProgramContext) -> Result<bool, String> {
        program
            .recorded
            .is_generator_for_role(&self.request.body, self.role.checked_role())
    }
}

/// Lower one closed instance frame, preserving its owner signature alongside callable-argument loans. Retain the
/// frame with the functions it synthesizes and return its own requests.
#[allow(clippy::too_many_arguments)]
fn lower_instance_frame(
    context: &BodyIrModule,
    program: &mut ProgramContext,
    frame: &mut InstanceFrame<'_>,
    unions: &[IncanType],
    runtime_unions: &[IncanType],
    intrinsics: &mut Vec<EnumDeclaration>,
    inventories: &mut Inventories,
    names: &mut FunctionNames,
    (products, nominals): (Option<&InstanceProducts>, &mut UnitNominals),
) -> Result<Vec<Instance>, crate::LoweringError> {
    let source = InstanceSource {
        source: frame.source,
        file: frame.file,
    };
    let key = match products {
        Some(transport) => {
            // Frame preparation admitted its closed models before this lookup. Lowering may still add carriers.
            sync_product_models(program, nominals)?;
            Some(instance_key(transport, context, program, frame.request, &source)?)
        }
        None => None,
    };
    if let (Some(transport), Some(Ok(key))) = (products, &key) {
        sync_carriers(nominals, intrinsics);
        if let Some(product) = reused_instance(transport, context, program, key, nominals)? {
            retain_instance(&mut inventories.functions, names, product.function)?;
            append_synthesized(&mut inventories.functions, names, product.frames)?;
            append_generator_constructor(
                &program.constructors,
                &mut inventories.functions,
                context,
                &frame.body,
                frame.source,
                frame.file,
                intrinsics,
                frame.is_generator(program)?,
            )?;
            merge_externals(&mut inventories.externals, product.runtime)?;
            return Ok(product.requests);
        }
    }
    frame.attach_live_execution(program)?;
    let executable = FrameSelection {
        module: context,
        program,
        body: &frame.body,
        unions,
        file: frame.file,
        type_arguments: frame.storage_arguments,
        role: frame.role,
    }
    .prepare(frame.source, intrinsics)
    .open(NamespaceBodyDemand::GenericInstance)?;
    let (function, runtime, pending, synthesized) = executable.lower().map_err(|refusal| {
        if frame.source.is_empty()
            && let Some(identity) = &frame.body.canonical
            && let Some(diagnostic) = crate::method_refusals::instance_refusal(
                program,
                identity,
                &crate::classes::function_name(context, &frame.body),
                &inventories.functions,
                &refusal,
            )
        {
            return crate::LoweringError::Loaf(Box::new(diagnostic));
        }
        refusal.in_frame(&frame.body.name, frame.file)
    })?;
    let mut retained_function = function;
    if !frame.lifetimes.is_empty() {
        retained_function.signature_lifetimes.clone_from(&frame.lifetimes);
    }
    retained_function.generic_loans.extend(instance_loans(
        program,
        context,
        frame.request,
        &frame.linked_loans,
        runtime_unions,
        intrinsics,
    )?);
    if let (Some(transport), Some(key)) = (products, &key) {
        sync_carriers(nominals, intrinsics);
        let lowered = (
            &retained_function,
            runtime.as_slice(),
            synthesized.as_slice(),
            pending.as_slice(),
        );
        retain_instance_product(
            transport,
            context,
            program,
            key.as_ref().map_err(String::as_str),
            lowered,
            nominals,
        )?;
    }
    retain_instance(&mut inventories.functions, names, retained_function)?;
    append_synthesized(&mut inventories.functions, names, synthesized)?;
    append_generator_constructor(
        &program.constructors,
        &mut inventories.functions,
        context,
        &frame.body,
        frame.source,
        frame.file,
        intrinsics,
        frame.is_generator(program)?,
    )?;
    merge_externals(&mut inventories.externals, runtime)?;
    Ok(pending)
}

/// Retain the same canonical argument storage used by native instantiation for signature-loan verification.
fn instance_loans(
    program: &ProgramContext,
    context: &BodyIrModule,
    request: &Instance,
    linked: &[LinkedLoan],
    unions: &[IncanType],
    intrinsics: &[EnumDeclaration],
) -> Result<Vec<GenericLoan>, String> {
    let mut retained = Vec::with_capacity(request.arguments.len());
    for argument in &request.arguments {
        retained.push(native_source_type(
            &program.constructors,
            &context.nominal_declarations,
            &context.enum_declarations,
            unions,
            argument,
            intrinsics,
            "",
        )?);
    }
    let mut loans = generic_loans(&request.body, &retained);
    loans.extend(linked.iter().map(|loan| loan.plan(&retained)));
    Ok(loans)
}

/// Keep the checked execution role and last matching source owner, refusing an instance without provenance.
fn instance_frame_selection(
    body: &Body,
    original_callable: bool,
    source_indexes: &BTreeMap<&str, usize>,
) -> Result<(DecoratorFrame, usize), String> {
    let role = if original_callable {
        DecoratorFrame::Original
    } else {
        DecoratorFrame::Normal
    };
    let owner = body_module_identity(body)?;
    match source_indexes.get(owner.as_str()) {
        Some(index) => Ok((role, *index)),
        None => Err("unsupported Body IR instance without source provenance".into()),
    }
}

/// One closed instance a generic decorated wrapper may own, with the source frame it lowers in.
struct DecoratedInstance<'a> {
    body: &'a Body,
    arguments: &'a [IncanType],
    owned_callable_slots: &'a [i64],
    source: &'a str,
    file: &'a str,
}

/// Close a retained original and its sole initializer with the wrapper's authenticated ordered arguments.
///
/// The closed instance's storage cell takes the next slot after the unit's source statics and earlier instance cells.
#[allow(clippy::too_many_arguments)]
fn retain_generic_decorator_frames(
    module: &BodyIrModule,
    program: &ProgramContext,
    instance: &DecoratedInstance<'_>,
    unions: &[IncanType],
    intrinsics: &mut Vec<EnumDeclaration>,
    inventories: &mut Inventories,
    (names, instances, cells): (&mut FunctionNames, &mut Vec<Instance>, &mut Vec<StaticCell>),
) -> Result<(), String> {
    let body = instance.body;
    for binding in &module.decorated_bindings {
        if binding.original_body.canonical != body.canonical {
            continue;
        }
        validate_binding_policy(binding)?;
        if binding.initialization != DecoratedInitialization::PerInstantiation {
            continue;
        }
        let Some(template) = &binding.initializer else {
            continue;
        };
        if !instance.owned_callable_slots.is_empty() {
            return Err("unsupported Body IR generic decorated wrapper with owned closure parameters".into());
        }
        let arguments = instance.arguments;
        let original = instantiate(&binding.original_body, arguments, &[])?;
        let (function, runtime, pending, synthesized) = lower_function(
            module,
            program,
            &original,
            unions,
            instance.source,
            instance.file,
            intrinsics,
            arguments,
            DecoratorFrame::Original,
        )?;
        let signature = frame_signature(&function);
        let original_name = function.name.clone();
        retain_instance(&mut inventories.functions, names, function)?;
        append_synthesized(&mut inventories.functions, names, synthesized)?;
        merge_externals(&mut inventories.externals, runtime)?;
        merge_instance_requests(instances, pending);
        let initializer = instantiate(template, arguments, &[])?;
        let (init_function, init_runtime, init_pending, init_synthesized) = lower_function(
            module,
            program,
            &initializer,
            unions,
            instance.source,
            instance.file,
            intrinsics,
            arguments,
            DecoratorFrame::Initializer,
        )?;
        // Decorators generic over the whole callable return the original's exact closed signature.
        if init_function.return_type != PlanType::FunctionPointer(signature.clone()) {
            return Err("unsupported Body IR generic decorator initializer outside its original's signature".into());
        }
        let initializer_name = init_function.name.clone();
        retain_instance(&mut inventories.functions, names, init_function)?;
        append_synthesized(&mut inventories.functions, names, init_synthesized)?;
        merge_externals(&mut inventories.externals, init_runtime)?;
        merge_instance_requests(instances, init_pending);
        let cached = CachedBinding {
            base: evaluator_name(module, body),
            original: original_name,
            initializer: initializer_name,
            signature,
            slot: plan_index(program.statics.len() + cells.len()),
            unions,
            intrinsics,
        };
        let span = location(&body.span, instance.source, instance.file);
        let (cell, frames, cache_runtime) = cached_binding_frames(program, binding, &cached, &span)?;
        cells.push(cell);
        for frame in frames {
            retain_instance(&mut inventories.functions, names, frame)?;
        }
        merge_externals(&mut inventories.externals, cache_runtime)?;
    }
    Ok(())
}

/// Refuse a native instance symbol that collides with another retained source declaration.
fn retain_instance(
    functions: &mut Vec<FunctionSlot>,
    names: &mut FunctionNames,
    function: Function,
) -> Result<(), String> {
    if let Some(&existing) = named_functions(names, functions, &function.name).first() {
        return Err(frame_name_collision(&functions[existing], &function));
    }
    functions.push(function.into());
    Ok(())
}

/// A frame's name says which declaration it is, so two frames under one name are a fault in the naming, reported with
/// the place of each declaration.
pub fn frame_name_collision(first: &Function, second: &Function) -> String {
    format!(
        "internal error: frame name {} is given to the declaration at {}:{}:{} and to the one at {}:{}:{}",
        second.name,
        first.span.file,
        first.span.line,
        first.span.column,
        second.span.file,
        second.span.line,
        second.span.column
    )
}

/// Whether the unit lowers the runtime itself, which governs its own instances.
fn governed_runtime_module(owners: &[String]) -> bool {
    owners
        .iter()
        .any(|owner| owner.starts_with("pub::incan_native_runtime::"))
}

/// Positions of one plan function list by symbol; each lookup first indexes the rows appended since the last.
#[derive(Default)]
pub struct FunctionNames {
    pub positions: BTreeMap<String, Vec<usize>>,
    pub indexed: usize,
}

/// An empty symbol index over a plan function list; the first lookup indexes every row.
pub fn function_names() -> FunctionNames {
    FunctionNames::default()
}

/// Index the rows appended since the last lookup, then return this symbol's positions in list order.
pub fn named_functions(names: &mut FunctionNames, functions: &[FunctionSlot], name: &str) -> Vec<usize> {
    while names.indexed < functions.len() {
        names
            .positions
            .entry(functions[names.indexed].name.clone())
            .or_default()
            .push(names.indexed);
        names.indexed += 1;
    }
    names.positions.get(name).cloned().unwrap_or_default()
}

/// Add closure bodies and constructors once; two functions sharing one item's forwarding environment agree on it.
pub fn append_synthesized(
    functions: &mut Vec<FunctionSlot>,
    names: &mut FunctionNames,
    additions: Vec<Function>,
) -> Result<(), String> {
    for addition in additions {
        let mut present = false;
        for position in named_functions(names, functions, &addition.name) {
            if *functions[position] != addition {
                return Err(format!(
                    "invalid Body IR synthesized function collision {}",
                    addition.name
                ));
            }
            present = true;
        }
        if !present {
            functions.push(addition.into());
        }
    }
    Ok(())
}

/// Retain one exact signature per native path and instantiation; report both checked signatures on conflict.
pub fn merge_externals(externals: &mut Vec<ExternalFunction>, additions: Vec<ExternalFunction>) -> Result<(), String> {
    for external in additions {
        let mut found = false;
        for retained in externals.iter() {
            if retained.path == external.path && retained.type_arguments == external.type_arguments {
                if retained.parameters != external.parameters || retained.return_type != external.return_type {
                    return Err(conflicting_external_signatures(retained, &external));
                }
                found = true;
            }
        }
        if !found {
            externals.push(external);
        }
    }
    Ok(())
}

/// Positions of each native path's signatures in an externals list that only grows while the index is in use.
#[derive(Default)]
pub struct ExternalIndex {
    pub positions: BTreeMap<String, Vec<usize>>,
    pub indexed: usize,
}

/// An empty index over an externals list; the first indexed merge indexes every retained signature.
pub fn external_index() -> ExternalIndex {
    ExternalIndex::default()
}

/// Merge as `merge_externals` does, finding a path's retained signatures by key instead of scanning every entry.
pub fn merge_indexed(
    externals: &mut Vec<ExternalFunction>,
    index: &mut ExternalIndex,
    additions: Vec<ExternalFunction>,
) -> Result<(), String> {
    for external in additions {
        while index.indexed < externals.len() {
            index
                .positions
                .entry(externals[index.indexed].path.clone())
                .or_default()
                .push(index.indexed);
            index.indexed += 1;
        }
        let mut found = false;
        if let Some(positions) = index.positions.get(&external.path) {
            for position in positions {
                let retained = &externals[*position];
                if retained.type_arguments == external.type_arguments {
                    if retained.parameters != external.parameters || retained.return_type != external.return_type {
                        return Err(conflicting_external_signatures(retained, &external));
                    }
                    found = true;
                }
            }
        }
        if !found {
            externals.push(external);
        }
    }
    Ok(())
}

/// Keep each conflicting checked signature and source location in the native merge refusal.
fn conflicting_external_signatures(retained: &ExternalFunction, external: &ExternalFunction) -> String {
    format!(
        "unsupported Body IR conflicting native call signatures for {} with {:?}: ({:?}) -> {:?} at {}:{}:{}; ({:?}) -> {:?} at {}:{}:{}",
        external.path,
        external.type_arguments,
        retained.parameters,
        retained.return_type,
        retained.span.file,
        retained.span.line,
        retained.span.column,
        external.parameters,
        external.return_type,
        external.span.file,
        external.span.line,
        external.span.column
    )
}

/// Report whether a native main's result is a `Result` with a unit success, which Rust's entry point reports itself.
///
/// The error side must be text or a type an SDK crate owns: legacy's entry point reports an error through its Debug,
/// which both have.
pub fn entry_result(module: &BodyIrModule, ty: &PlanType, intrinsics: &[EnumDeclaration]) -> bool {
    let PlanType::Enum(owner, _) = ty else {
        return false;
    };
    let Some(declaration) = intrinsics.get(table_position(carrier_position(*owner))) else {
        return false;
    };
    if declaration.carrier != Carrier::Result || declaration.variants.len() != 2 {
        return false;
    }
    let success = &declaration.variants[0].fields;
    let failure = &declaration.variants[1].fields;
    if failure.len() != 1 || (!success.is_empty() && success.as_slice() != [PlanType::Unit]) {
        return false;
    }
    entry_error(module, &failure[0])
}

/// Report whether an entry result's error is text or an SDK crate's model or enum.
fn entry_error(module: &BodyIrModule, ty: &PlanType) -> bool {
    match ty {
        PlanType::String => true,
        PlanType::Model(index, _) => module
            .nominal_declarations
            .get(table_position(*index))
            .is_some_and(|declaration| !library_item(declaration).is_empty()),
        PlanType::Enum(index, _) => module
            .enum_declarations
            .get(table_position(*index))
            .is_some_and(|declaration| !library_enum_item(declaration).is_empty()),
        _ => false,
    }
}

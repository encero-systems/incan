//! Closed generic instances: their frames, native layouts and the plan inventories they extend.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use incan_lang::lang::derives::DeriveId;
use incan_mir_plan_native::{
    Carrier, EnumDeclaration, ExternalFunction, Function, FunctionSlot, GenericLoan, ListLeaf, PlanType, SourceSpan,
    SpanFile, StaticCell, UnitNominals, carrier_position, is_carrier_index, list_leaf_type, tuple_element_type,
};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{Body, BodyIrModule, DecoratedInitialization};

use crate::async_::evaluator_name;
use crate::checked_values::location;
use crate::classes::body_module_identity;
use crate::decls::{has_derive, library_enum_item, library_item};
use crate::decorator_caches::{BindingFrame, CachedBinding, DecoratorFrame, validate_binding_policy};
use crate::function_frames::FrameSelection;
use crate::generators::append_generator_constructor;
use crate::generic_callable_defaults::name_default_instance;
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
use crate::signature_lifetimes::{
    SignatureLayouts, SignatureLoan, SignatureLoans, generic_loan_occurrences, plan_signature_loans,
    stored_signature_lifetimes,
};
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
            externals: ExternalBatch {
                values: &mut inventories.externals,
                index: &mut inventories.external_index,
            },
            intrinsics,
            unions: &mut runtime_unions,
        };
        retain_runtime_instances(context, frames, runtime, &mut redirects)?;
    }
    let source_indexes = owners.iter().map(String::as_str).zip(0..).collect();
    enqueue_instances(&mut queue, instances);
    while let Some(request) = queue.pending.pop_front() {
        let mut body = instantiate_declaration(&request.body, &request.arguments, &request.owned_callable_slots)?;
        // An instance that resolves a named item's omitted arguments is its own function, named for those items.
        name_default_instance(&mut body, &request.callable_defaults)?;
        let storage_arguments =
            callable_storage_arguments(&request.body, &request.arguments, &request.owned_callable_slots)?;
        let signature = InstanceSignature::new(templates, template_constructors, &request.body, &request.arguments)?;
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
            signature,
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
                externals: ExternalBatch {
                    values: &mut inventories.externals,
                    index: &mut inventories.external_index,
                },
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

/// A checked instance's source binders and linked nominal loans before their native carriers are placed.
pub(crate) struct InstanceSignature {
    lifetimes: SignatureLoans,
    linked_loans: Vec<SignatureLoan>,
}

impl InstanceSignature {
    /// Resolve stored and linked source lifetimes directly from the selected template and checked arguments.
    pub(crate) fn new(
        templates: &BodyIrModule,
        constructors: &ConstructorIndex,
        body: &Body,
        arguments: &[IncanType],
    ) -> Result<Self, String> {
        let parameters = &body.type_parameters;
        let lifetimes = stored_signature_lifetimes(body, parameters, arguments, templates, constructors)?;
        let layouts = SignatureLayouts {
            module: templates,
            constructors,
        };
        Ok(Self {
            lifetimes,
            linked_loans: layouts.linked_loans(body, parameters, arguments),
        })
    }

    /// Place the instance's arguments against the retained layout tables without reading its executable.
    pub(crate) fn place(
        &mut self,
        program: &ProgramContext,
        context: &BodyIrModule,
        source: (&Body, &[IncanType]),
        unions: &[IncanType],
        intrinsics: &[EnumDeclaration],
    ) -> Result<InstanceAbi, String> {
        let loans = instance_loans(program, context, source, &self.linked_loans, unions, intrinsics)?;
        Ok(InstanceAbi {
            lifetimes: std::mem::take(&mut self.lifetimes),
            loans,
        })
    }
}

/// The generic part of a native signature, settled against the same layouts as the frame's regular inputs.
#[derive(Clone)]
pub(crate) struct InstanceAbi {
    /// Override the default binders only when the checked template supplies stored signature lifetimes.
    pub(crate) lifetimes: SignatureLoans,
    /// Additional loan facts bind original type arguments to the closed native signature.
    pub(crate) loans: Vec<GenericLoan>,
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
        &request.arguments,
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
    signature: InstanceSignature,
    source: &'a str,
    file: &'a str,
}

impl InstanceFrame<'_> {
    /// Keep a live template borrowed through product selection. A miss shares the statement block and restores the
    /// remaining execution fields. A frame with a checked lease restores those fields directly from the selected
    /// reader.
    fn attach_live_execution(&mut self, program: &ProgramContext) -> Result<(), String> {
        if !program
            .recorded
            .is_deferred_role(&self.body, self.role.checked_role())?
        {
            let template = &self.request.body;
            self.body.block = Arc::clone(&template.block);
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
            inventories.merge_externals(product.runtime)?;
            return Ok(product.requests.instances);
        }
    }
    frame.attach_live_execution(program)?;
    // Keep an ABI refusal behind the checked body refusal. The ABI itself needs only checked declarations.
    let (abi, signature_refusal) = match frame.signature.place(
        program,
        context,
        (&frame.request.body, &frame.request.arguments),
        runtime_unions,
        intrinsics,
    ) {
        Ok(abi) => (Some(abi), None),
        Err(refusal) => (None, Some(refusal)),
    };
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
    .with_instance_abi(abi)
    .open(NamespaceBodyDemand::GenericInstance)?;
    let lowered = executable.lower_with_defaults(&frame.request.callable_defaults, intrinsics);
    let (function, runtime, pending, synthesized) = lowered.map_err(|refusal| {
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
    if let Some(refusal) = signature_refusal {
        return Err(refusal.into());
    }
    if let (Some(transport), Some(key)) = (products, &key) {
        sync_carriers(nominals, intrinsics);
        let lowered = (&function, runtime.as_slice(), synthesized.as_slice(), &pending);
        retain_instance_product(
            transport,
            context,
            program,
            key.as_ref().map_err(String::as_str),
            lowered,
            nominals,
        )?;
    }
    retain_instance(&mut inventories.functions, names, function)?;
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
    inventories.merge_externals(runtime)?;
    Ok(pending.instances)
}

/// Resolve the native storage of each binder the signature uses. A metadata-only type argument has no storage slot.
fn instance_loans(
    program: &ProgramContext,
    context: &BodyIrModule,
    (body, arguments): (&Body, &[IncanType]),
    linked: &[SignatureLoan],
    unions: &[IncanType],
    intrinsics: &[EnumDeclaration],
) -> Result<Vec<GenericLoan>, String> {
    let occurrences = generic_loan_occurrences(body);
    plan_signature_loans(occurrences.iter().chain(linked), |slot| {
        let argument = arguments.get(slot).ok_or("missing instance signature argument")?;
        native_source_type(
            &program.constructors,
            &context.nominal_declarations,
            &context.enum_declarations,
            unions,
            argument,
            intrinsics,
            "",
        )
    })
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
        let initializer = instantiate(template, arguments, &[]);
        let prepare = |body, role| {
            FrameSelection {
                module,
                program,
                body,
                unions,
                file: instance.file,
                type_arguments: arguments,
                role,
            }
            .prepare(instance.source, intrinsics)
        };
        let original = prepare(&original, DecoratorFrame::Original);
        let initializer = initializer
            .as_ref()
            .map(|body| prepare(body, DecoratorFrame::Initializer));
        let cache = (|| {
            CachedBinding::declare(
                binding,
                evaluator_name(module, body),
                original.signature()?,
                initializer.as_ref().map_err(|why| why.to_string())?.signature()?,
                plan_index(program.statics.len() + cells.len()),
                location(&body.span, instance.source, instance.file),
            )
        })();
        // Keep the original frame and initializer's own failures ahead of a cache declaration refusal.
        let demand = NamespaceBodyDemand::GenericInstance;
        let (function, runtime, pending, synthesized) = original.open(demand)?.lower(intrinsics)?;
        retain_instance(&mut inventories.functions, names, function)?;
        append_synthesized(&mut inventories.functions, names, synthesized)?;
        inventories.merge_externals(runtime)?;
        merge_instance_requests(instances, pending.instances);
        let (init_function, init_runtime, init_pending, init_synthesized) =
            initializer.map_err(Clone::clone)?.open(demand)?.lower(intrinsics)?;
        let cache = cache?;
        retain_instance(&mut inventories.functions, names, init_function)?;
        append_synthesized(&mut inventories.functions, names, init_synthesized)?;
        inventories.merge_externals(init_runtime)?;
        merge_instance_requests(instances, init_pending.instances);
        cells.push(cache.cell());
        for role in BindingFrame::ORDER {
            let (frame, runtime) = cache.lower(role, program)?;
            retain_instance(&mut inventories.functions, names, frame)?;
            inventories.merge_externals(runtime)?;
        }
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
    positions: BTreeMap<String, Vec<usize>>,
    indexed: usize,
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

/// A live append-only declaration list with its request-owned signature index.
pub(crate) struct ExternalBatch<'a> {
    pub(crate) values: &'a mut Vec<ExternalFunction>,
    pub(crate) index: &'a mut ExternalIndex,
}

impl ExternalBatch<'_> {
    /// Retain the additions in order and refuse incompatible declarations for the same instantiation.
    pub(crate) fn merge(&mut self, additions: Vec<ExternalFunction>) -> Result<(), String> {
        merge_indexed(self.values, self.index, additions)
    }

    /// Take the whole ordered roster when it is replaced by a settled one: each row once, with the call sites folded
    /// into it, so a decision that keys on the path and the type arguments is taken once per declaration. Merging a
    /// kept row's sites again folds them again.
    pub(crate) fn take_rows(&mut self) -> Vec<ExternalRow> {
        let mut index = std::mem::take(self.index);
        let values = std::mem::take(self.values);
        let mut folded = index.take_folded();
        values
            .into_iter()
            .enumerate()
            .map(|(position, row)| ExternalRow {
                row,
                folded: folded.remove(&position).unwrap_or_default(),
            })
            .collect()
    }
}

/// One declared row of a roster and the further call sites folded into it.
pub(crate) struct ExternalRow {
    pub(crate) row: ExternalFunction,
    folded: BTreeSet<ExternalCallSite>,
}

impl ExternalRow {
    /// The row, then its declaration at each folded call site, in call-site order.
    pub(crate) fn with_sites(self) -> impl Iterator<Item = ExternalFunction> {
        let sites = at_sites(self.row.clone(), self.folded);
        std::iter::once(self.row).chain(sites)
    }
}

/// A call site's exact source coordinates, sharing the file's existing allocation.
type ExternalCallSite = (SpanFile, i64, i64);

/// Positions of each native path and call site's signatures in the settled declaration prefix, and per path and type
/// arguments what a merge decides on. A path and type arguments with one ABI keep one row, whichever site declared
/// it first, and only the further sites' coordinates; once a site declares another ABI for them, every site keeps its
/// own row and const-argument equation.
#[derive(Default)]
pub struct ExternalIndex {
    /// Settled row positions grouped by native path and exact source call coordinates.
    pub positions: BTreeMap<String, BTreeMap<ExternalCallSite, Vec<usize>>>,
    /// Length of the declaration prefix already represented in the index.
    pub indexed: usize,
    /// The declarations of each path, one entry per type arguments.
    declarations: BTreeMap<String, Vec<ExternalDeclaration>>,
}

/// The indexed rows of one path and type arguments, and the call sites folded into its row.
struct ExternalDeclaration {
    type_arguments: Vec<PlanType>,
    /// The first indexed row, which further sites with its ABI share.
    row: Option<usize>,
    /// Whether every indexed row has the first row's ABI.
    one_abi: bool,
    /// Further call sites with the first row's ABI, kept in call-site order.
    folded: BTreeSet<ExternalCallSite>,
}

impl ExternalIndex {
    /// Release a linkage producer's unsettled suffix and remove only its indexed positions. Sites folded into a
    /// released row are released after the suffix, in call-site order, so the caller sees every declaration the
    /// suffix stood for.
    pub(crate) fn split_off(&mut self, externals: &mut Vec<ExternalFunction>, start: usize) -> Vec<ExternalFunction> {
        let mut touched = BTreeSet::new();
        while self.indexed > start {
            self.indexed -= 1;
            let external = &externals[self.indexed];
            let path = &external.path;
            let site = external_call_site(external);
            if let Some(sites) = self.positions.get_mut(path) {
                if let Some(bucket) = sites.get_mut(&site) {
                    bucket.pop();
                    if bucket.is_empty() {
                        sites.remove(&site);
                    }
                }
                if sites.is_empty() {
                    self.positions.remove(path);
                }
            }
            touched.insert(path.clone());
        }
        let mut released = externals.split_off(start);
        for path in touched {
            let Some(mut declarations) = self.declarations.remove(&path) else {
                continue;
            };
            for declaration in &mut declarations {
                declaration.row = None;
                declaration.one_abi = true;
            }
            let mut remaining: Vec<usize> = self
                .positions
                .get(&path)
                .into_iter()
                .flat_map(|sites| sites.values().flatten().copied())
                .collect();
            remaining.sort_unstable();
            for position in remaining {
                record_row(&mut declarations, externals, position);
            }
            for declaration in &mut declarations {
                if declaration.row.is_none() && !declaration.folded.is_empty() {
                    let template = released
                        .iter()
                        .find(|row| row.path == path && row.type_arguments == declaration.type_arguments)
                        .cloned();
                    let sites = std::mem::take(&mut declaration.folded);
                    if let Some(row) = template {
                        released.extend(at_sites(row, sites));
                    }
                }
            }
            declarations.retain(|declaration| declaration.row.is_some() || !declaration.folded.is_empty());
            if !declarations.is_empty() {
                self.declarations.insert(path, declarations);
            }
        }
        released
    }

    /// Index the rows appended since the last lookup.
    fn catch_up(&mut self, externals: &[ExternalFunction]) {
        while self.indexed < externals.len() {
            let external = &externals[self.indexed];
            self.positions
                .entry(external.path.clone())
                .or_default()
                .entry(external_call_site(external))
                .or_default()
                .push(self.indexed);
            let declarations = self.declarations.entry(external.path.clone()).or_default();
            record_row(declarations, externals, self.indexed);
            self.indexed += 1;
        }
    }

    /// Take every declaration's folded call sites, keyed by the position of the row they share.
    fn take_folded(&mut self) -> BTreeMap<usize, BTreeSet<ExternalCallSite>> {
        let mut folded = BTreeMap::new();
        for declaration in self.declarations.values_mut().flatten() {
            if let Some(row) = declaration.row
                && !declaration.folded.is_empty()
            {
                folded.insert(row, std::mem::take(&mut declaration.folded));
            }
        }
        folded
    }
}

/// Count one indexed row in its path's declarations.
fn record_row(declarations: &mut Vec<ExternalDeclaration>, externals: &[ExternalFunction], position: usize) {
    let external = &externals[position];
    let at = match declarations
        .iter()
        .position(|declaration| declaration.type_arguments == external.type_arguments)
    {
        Some(at) => at,
        None => {
            declarations.push(ExternalDeclaration {
                type_arguments: external.type_arguments.clone(),
                row: None,
                one_abi: true,
                folded: BTreeSet::new(),
            });
            declarations.len() - 1
        }
    };
    let declaration = &mut declarations[at];
    match declaration.row {
        None => declaration.row = Some(position),
        Some(row) => declaration.one_abi &= same_abi(&externals[row], external),
    }
}

/// Rebuild a declaration's row at each folded call site.
fn at_sites(row: ExternalFunction, sites: BTreeSet<ExternalCallSite>) -> impl Iterator<Item = ExternalFunction> {
    sites.into_iter().map(move |(file, line, column)| ExternalFunction {
        span: SourceSpan { file, line, column },
        ..row.clone()
    })
}

/// Merge by native path and type arguments, preserving declaration order. A further site with the same ABI is folded
/// into the retained row; a site with another ABI keeps its own row, and so does every site of that path and type
/// arguments from then on, so each keeps its const-argument equation. Folded sites are released after that row in
/// call-site order. Repeated declarations at one site must agree.
pub fn merge_indexed(
    externals: &mut Vec<ExternalFunction>,
    index: &mut ExternalIndex,
    additions: Vec<ExternalFunction>,
) -> Result<(), String> {
    let mut pending = std::collections::VecDeque::from(additions);
    while let Some(external) = pending.pop_front() {
        index.catch_up(externals);
        let site = external_call_site(&external);
        let mut found = false;
        if let Some(positions) = index.positions.get(&external.path).and_then(|sites| sites.get(&site)) {
            for position in positions {
                let retained = &externals[*position];
                if retained.type_arguments == external.type_arguments {
                    if !same_abi(retained, &external) {
                        return Err(conflicting_external_signatures(retained, &external));
                    }
                    found = true;
                }
            }
        }
        if found {
            continue;
        }
        let declaration = index.declarations.get_mut(&external.path).and_then(|declarations| {
            declarations
                .iter_mut()
                .find(|declaration| declaration.type_arguments == external.type_arguments)
        });
        if let Some(declaration) = declaration
            && let Some(row) = declaration.row
        {
            if declaration.one_abi && same_abi(&externals[row], &external) {
                declaration.folded.insert(site);
                continue;
            }
            let sites = std::mem::take(&mut declaration.folded);
            pending.extend(at_sites(externals[row].clone(), sites));
        }
        externals.push(external);
    }
    Ok(())
}

/// Whether two declarations of one path and type arguments instantiate the same native ABI.
fn same_abi(retained: &ExternalFunction, external: &ExternalFunction) -> bool {
    retained.parameters == external.parameters
        && retained.return_type == external.return_type
        && retained.callable_loan_contract() == external.callable_loan_contract()
}

/// Index the same physical call coordinates the native adapter uses to select a checked const-argument equation.
fn external_call_site(external: &ExternalFunction) -> ExternalCallSite {
    (external.span.file.clone(), external.span.line, external.span.column)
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

/// Report whether a native main's result is a `Result` with a unit or integer success. The entry wrapper reports
/// integer statuses.
///
/// The error side must be reportable: Rust's entry point reports an error through its Debug.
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
    if failure.len() != 1 || (!success.is_empty() && !matches!(success.as_slice(), [PlanType::Unit | PlanType::Int])) {
        return false;
    }
    entry_error(module, &failure[0], intrinsics)
}

/// Whether an entry result's error has the Debug form its report prints. Text, scalars, an SDK crate's model or enum, a
/// source model or enum that derives Debug, and the owned or frozen collections, tuples, Options, Results and unions of
/// such errors do; a union's Debug prints the member it holds. Permanent static text and bytes retain Debug;
/// caller-borrowed values, callables and generators do not.
fn entry_error(module: &BodyIrModule, ty: &PlanType, intrinsics: &[EnumDeclaration]) -> bool {
    let leaf = |leaf: &ListLeaf| entry_error(module, &list_leaf_type(leaf), intrinsics);
    match ty {
        PlanType::Int
        | PlanType::Float
        | PlanType::I8
        | PlanType::I16
        | PlanType::I32
        | PlanType::I128
        | PlanType::ISize
        | PlanType::USize
        | PlanType::U8
        | PlanType::U16
        | PlanType::U32
        | PlanType::U64
        | PlanType::U128
        | PlanType::F32
        | PlanType::F64
        | PlanType::Bool
        | PlanType::Unit
        | PlanType::Decimal
        | PlanType::String
        | PlanType::FrozenStr
        | PlanType::FrozenBytes
        | PlanType::StaticText
        | PlanType::StaticBytes
        | PlanType::ValidationError => true,
        // Type tokens retain a checked represented type but their physical SDK marker uses unit, which is Debug.
        PlanType::TypeToken(elements) => elements.len() == 1,
        PlanType::FrozenCollection(_, elements) => {
            elements.iter().all(|element| entry_error(module, element, intrinsics))
        }
        PlanType::Tuple(elements) => elements
            .iter()
            .all(|element| entry_error(module, &tuple_element_type(element), intrinsics)),
        PlanType::List(element, _) | PlanType::Set(element) => leaf(element),
        PlanType::Dict(key, value) => leaf(key) && leaf(value),
        PlanType::Model(index, _) => {
            module
                .nominal_declarations
                .get(table_position(*index))
                .is_some_and(|declaration| {
                    !library_item(declaration).is_empty() || has_derive(&declaration.derives, DeriveId::Debug)
                })
        }
        PlanType::Enum(index, _) if is_carrier_index(*index) => intrinsics
            .get(table_position(carrier_position(*index)))
            .is_some_and(|declaration| {
                declaration.variants.iter().all(|variant| {
                    variant
                        .fields
                        .iter()
                        .all(|field| entry_error(module, field, intrinsics))
                })
            }),
        PlanType::Enum(index, _) => module
            .enum_declarations
            .get(table_position(*index))
            .is_some_and(|declaration| {
                !library_enum_item(declaration).is_empty() || has_derive(&declaration.derives, DeriveId::Debug)
            }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use incan_mir_plan_native::{ExternalFunction, PlanType, source_span};

    use super::{ExternalBatch, ExternalIndex, merge_indexed};

    /// Replacing the unsettled suffix keeps valid prefix order and compares against new signatures.
    #[test]
    fn external_index_replaces_an_unsettled_suffix() -> Result<(), String> {
        let declaration = |path: &str, return_type| ExternalFunction {
            loan_contract: Default::default(),
            path: path.into(),
            type_arguments: Vec::new(),
            parameters: Vec::new(),
            return_type,
            span: source_span("linkage.incn", 1, 1),
        };
        let first = declaration("first", PlanType::Int);
        let old = declaration("unsettled", PlanType::Int);
        let replacement = declaration("unsettled", PlanType::Bool);
        let mut externals = Vec::new();
        let mut index = ExternalIndex::default();
        merge_indexed(
            &mut externals,
            &mut index,
            vec![first.clone(), old.clone(), old.clone()],
        )?;
        assert_eq!(index.split_off(&mut externals, 1), [old]);
        merge_indexed(&mut externals, &mut index, vec![replacement.clone(), first.clone()])?;
        assert_eq!(externals, [first.clone(), replacement]);
        let conflict = declaration("first", PlanType::Bool);
        let error = merge_indexed(&mut externals, &mut index, vec![conflict])
            .err()
            .ok_or("competing signature was accepted")?;
        assert!(error.contains("conflicting native call signatures for first"));
        assert_eq!(externals.first(), Some(&first));
        let mut second_site = first.clone();
        second_site.span = source_span("linkage.incn", 2, 1);
        merge_indexed(
            &mut externals,
            &mut index,
            vec![second_site.clone(), second_site.clone()],
        )?;
        // A further site with the same ABI shares the first row until another ABI makes every site its own row.
        assert_eq!(externals.len(), 2);
        let mut other_extent = second_site.clone();
        other_extent.return_type = PlanType::Bool;
        other_extent.span = source_span("linkage.incn", 3, 1);
        merge_indexed(&mut externals, &mut index, vec![other_extent.clone()])?;
        assert_eq!(&externals[2..], [other_extent, second_site]);
        let mut scalar_contract = first.clone();
        scalar_contract.loan_contract.result_source = Some(0);
        merge_indexed(&mut externals, &mut index, vec![scalar_contract])?;
        let mut callback = declaration("callback", PlanType::Int);
        callback.type_arguments = vec![PlanType::ExclusiveClosure(vec![PlanType::Unit])];
        merge_indexed(&mut externals, &mut index, vec![callback.clone()])?;
        callback.loan_contract.container_payloads = vec![0];
        assert!(merge_indexed(&mut externals, &mut index, vec![callback]).is_err());
        Ok(())
    }

    /// Many call sites of one declaration keep one row. Once a site declares another ABI for the same path and type
    /// arguments, every site keeps its own row and const-argument equation, the sites folded earlier included. A
    /// released suffix returns its folded sites, a taken roster returns each row once with the sites folded into it,
    /// and merging them again folds them again.
    #[test]
    fn one_declaration_keeps_one_row_across_its_call_sites() -> Result<(), String> {
        let at = |line, return_type| ExternalFunction {
            loan_contract: Default::default(),
            path: "native::extent".into(),
            type_arguments: vec![PlanType::Int],
            parameters: Vec::new(),
            return_type,
            span: source_span("sites.incn", line, 5),
        };
        let sites =
            |lines: std::ops::RangeInclusive<i64>| lines.map(|line| at(line, PlanType::Int)).collect::<Vec<_>>();
        let mut externals = Vec::new();
        let mut index = ExternalIndex::default();
        merge_indexed(&mut externals, &mut index, sites(1..=50))?;
        assert_eq!(externals, [at(1, PlanType::Int)]);
        let released = index.split_off(&mut externals, 0);
        assert_eq!(released, sites(1..=50));
        let mut batch = ExternalBatch {
            values: &mut externals,
            index: &mut index,
        };
        batch.merge(released)?;
        assert_eq!(batch.values.len(), 1);
        let taken = batch.take_rows();
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].row, at(1, PlanType::Int));
        let taken: Vec<_> = taken.into_iter().flat_map(super::ExternalRow::with_sites).collect();
        assert_eq!(taken, sites(1..=50));
        batch.merge(taken)?;
        assert_eq!(batch.values.len(), 1);
        batch.merge(vec![at(51, PlanType::Bool), at(52, PlanType::Int)])?;
        let mut lines: Vec<_> = externals.iter().map(|row| row.span.line).collect();
        lines.sort_unstable();
        assert_eq!(lines, (1..=52).collect::<Vec<_>>());
        assert!(
            externals
                .iter()
                .all(|row| (row.return_type == PlanType::Bool) == (row.span.line == 51))
        );
        Ok(())
    }
}

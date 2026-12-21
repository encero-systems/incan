// Settle runtime dependencies against preserved ordinary frames. Included by `lowering.rs`.

/// Borrow the exact runtime delta in selection order. An ordinary retry checks the entry and source conversion
/// placement. A recorded batch already authenticated the same request's selection against its ordinary frames.
pub fn resume_runtime_selection(
    continuation: UnitContinuation,
    inputs: &crate::RuntimeInputs<'_>,
    validate_selection: bool,
    admissions: &mut PlanAdmissions,
) -> Result<UnitAttempt, crate::LoweringError> {
    let (modules, entry) = selected_runtime_modules(inputs)?;
    if validate_selection {
        let selected = modules.iter().map(|row| row.module);
        validate_program_entry_selection(selected.clone(), modules[entry].module, &continuation.context)?;
        validate_conversion_placement(selected, entry)?;
    }
    complete_runtime_plan(
        continuation,
        &modules,
        entry,
        inputs.kind,
        inputs.package_versions,
        inputs.dependency_diagnostics,
        admissions,
    )
}

/// Lend only the admitted runtime delta and translate its entry position once for either consumer.
fn selected_runtime_modules<'a>(inputs: &crate::RuntimeInputs<'a>) -> Result<(Vec<RuntimeModule<'a>>, usize), String> {
    let count = inputs.selected.map_or(inputs.modules.len(), <[usize]>::len);
    let mut modules = Vec::with_capacity(count);
    let mut entry = None;
    for position in 0..count {
        let index = inputs.selected.map_or(position, |selected| selected[position]);
        let module = inputs
            .modules
            .get(index)
            .ok_or("lowering continuation selected a missing Body IR module")?;
        let source = inputs
            .sources
            .get(index)
            .ok_or("lowering continuation selected missing source provenance")?;
        let file = inputs
            .files
            .get(index)
            .ok_or("lowering continuation selected missing file provenance")?;
        if index == inputs.entry {
            entry = Some(modules.len());
        }
        modules.push(RuntimeModule { module, source, file });
    }
    let entry = entry.ok_or("lowering continuation omitted the entry module")?;
    Ok((modules, entry))
}

/// Complete either runtime route in exactly the order of the preserved ordinary layouts and frames.
#[allow(clippy::too_many_arguments)]
fn complete_runtime_plan(
    mut continuation: UnitContinuation,
    modules: &[RuntimeModule<'_>],
    entry: usize,
    kind: &str,
    package_versions: &BTreeMap<String, String>,
    dependency_diagnostics: &Arc<incan_semantics_core::executable_representation::ExecutableDiagnosticFacts>,
    admissions: &mut PlanAdmissions,
) -> Result<UnitAttempt, crate::LoweringError> {
    let trace = traced("INCAN_TRACE_LOWERING");
    let previous_static_count = continuation.context.static_declarations.len();
    let mut inventories = refresh_runtime_inventory(
        &mut continuation,
        modules,
        entry,
        kind,
        package_versions,
        dependency_diagnostics,
        None,
    )?;
    let c = &mut continuation;
    if let Some(inputs) = c.ordinary.take() {
        return restored_finishing(continuation, inventories).start_ordinary(inputs, kind, trace, admissions);
    }
    let resolved_statics = lower_computed_statics(
        &c.context,
        &mut c.program,
        &c.unions,
        &c.sources,
        &c.files,
        &c.owners,
        &mut c.intrinsic_layouts,
        &mut inventories,
        previous_static_count,
    )?;
    c.emitted_frames = rebase_emitted_frames(&c.context, &c.emitted_frames);
    c.statics.extend(resolved_statics);
    let requirements =
        selected_runtime_requirements(&c.context, &c.program, &inventories.externals, &inventories.functions)?;
    if !requirements.is_empty() {
        c.layout_inputs_grew = false;
        c.models = inventories.models;
        c.enums = inventories.enums;
        c.functions = inventories.functions;
        c.externals = inventories.externals;
        c.instances = inventories.instances;
        return Ok(UnitAttempt::NeedsRuntime(continuation, requirements));
    }
    close_unit_frames(restored_finishing(continuation, inventories), kind, trace)
}

/// Extend previously admitted runtime declarations and layout tables without replaying the ordinary prefix.
fn refresh_runtime_inventory(
    continuation: &mut UnitContinuation,
    modules: &[RuntimeModule<'_>],
    entry: usize,
    kind: &str,
    package_versions: &BTreeMap<String, String>,
    dependency_diagnostics: &Arc<incan_semantics_core::executable_representation::ExecutableDiagnosticFacts>,
    mut pending: Option<&mut PendingDeclarations>,
) -> Result<Inventories, String> {
    let source_files = runtime_source_files(modules)?;
    let previous_nominal_count = continuation.context.nominal_declarations.len();
    let previous_model_count = continuation.models.len();
    let (added_context, callables_changed) = extend_continuation_for_entry(
        continuation,
        modules,
        entry,
        package_versions,
        pending.as_deref_mut().map(|pending| &mut pending.callables),
    )?;
    let retained_union_count = refresh_continuation_layouts(
        continuation,
        &source_files,
        package_versions,
        added_context || callables_changed,
    )?;
    let c = continuation;
    c.program.dependency_diagnostics = Arc::clone(dependency_diagnostics);
    let mut inventories = Inventories {
        models: std::mem::take(&mut c.models),
        enums: std::mem::take(&mut c.enums),
        functions: std::mem::take(&mut c.functions),
        externals: std::mem::take(&mut c.externals),
        external_index: Default::default(),
        instances: std::mem::take(&mut c.instances),
        open_exports: Vec::new(),
        open_traits: Vec::new(),
    };
    resume_plan_roots(
        &mut c.program,
        c.constructors.clone(),
        &c.context,
        &c.entry_file,
        &mut c.intrinsic_layouts,
        &c.nominal_instances,
        kind,
        &c.unions[retained_union_count..],
        previous_nominal_count,
        previous_model_count,
        &mut inventories,
        pending.map(|pending| &mut pending.roots),
    )?;
    Ok(inventories)
}

/// Rejoin the complete inventories with the continued checked declaration generation.
fn restored_finishing(continuation: UnitContinuation, inventories: Inventories) -> Finishing<'static> {
    Finishing {
        template_constructors: continuation.template_constructors,
        constructors: continuation.constructors,
        source_context: continuation.source_context,
        template_references: continuation.template_references,
        context: continuation.context,
        program: continuation.program,
        owners: continuation.owners,
        sources: Cow::Owned(continuation.sources),
        files: Cow::Owned(continuation.files),
        entry_owner: continuation.entry_owner,
        entry_file: continuation.entry_file,
        intrinsics: continuation.intrinsic_layouts,
        closed_carrier_signatures: continuation.closed_carrier_signatures,
        inventories,
        emitted_frames: continuation.emitted_frames,
        statics: continuation.statics,
        unions: continuation.unions,
        retained_nominals: continuation.nominal_instances,
        products: continuation.instance_products,
    }
}

/// Index each runtime module's source file by its Body IR module path; one module has one source.
fn runtime_source_files(modules: &[RuntimeModule<'_>]) -> Result<BTreeMap<String, String>, String> {
    let mut source_files = BTreeMap::new();
    for row in modules {
        let path = row.module.module_id.path().to_owned();
        if source_files.insert(path.clone(), row.file.to_owned()).is_some() {
            return Err(format!("duplicate Body IR source provenance for module {path}"));
        }
    }
    Ok(source_files)
}

/// Refresh the entry's callables and plan any context modules the entry adds, extending the continuation's source
/// context, owners, retained sources and nominal instances. Returns whether context was added and whether the entry's
/// callables changed.
fn extend_continuation_for_entry(
    c: &mut UnitContinuation,
    modules: &[RuntimeModule<'_>],
    entry: usize,
    package_versions: &BTreeMap<String, String>,
    callables: Option<&mut Vec<ClosedCallable>>,
) -> Result<(bool, bool), String> {
    let entry_module = modules[entry].module;
    let bindings_changed = c.context.runtime_callable_bindings != entry_module.runtime_callable_bindings;
    let callables_changed = refresh_entry_context(Arc::make_mut(&mut c.context), entry_module);
    let additions = continuation_inputs(&c.source_context, &c.context, &c.owners, modules, entry)?;
    let added_context = !additions.modules.is_empty();
    if added_context {
        let addition_source_files = source_file_index(&additions.modules, &additions.files)?;
        let PlanContexts {
            source_context,
            context,
            template_references,
            nominal_instances,
            nominal_signatures,
            ..
        } = plan_contexts_parallel(
            additions.modules.clone(),
            &additions.sources,
            &additions.files,
            plan_index(additions.entry),
            false,
            &addition_source_files,
            package_versions,
            &c.context,
            &c.template_constructors,
            &c.program.recorded,
            callables,
        )?;
        Arc::make_mut(&mut c.program.nominal_signatures).extend(nominal_signatures);
        extend_continuation_context(
            Arc::make_mut(&mut c.source_context),
            Arc::make_mut(&mut c.context),
            Arc::make_mut(&mut c.template_constructors),
            &mut c.owners,
            &mut c.sources,
            &mut c.files,
            &mut c.template_references,
            &mut c.nominal_instances,
            additions,
            source_context,
            context,
            template_references,
            nominal_instances,
        )?;
    }
    if bindings_changed || callables_changed || added_context {
        c.program.runtime = Arc::new(RuntimeDeclarations::new(&c.context));
    }
    Ok((added_context, callables_changed))
}

/// Extend the constructor authority and index with the continued context, and rebuild the body index, unions and
/// intrinsic layouts when the context or its callables changed or a suspended instance pass grew the layout inputs.
/// Linkage-only batches change runtime scopes without changing the inputs these layouts consumed. Returns how many
/// unions were retained before this batch.
fn refresh_continuation_layouts(
    c: &mut UnitContinuation,
    source_files: &BTreeMap<String, String>,
    package_versions: &BTreeMap<String, String>,
    context_changed: bool,
) -> Result<usize, String> {
    extend_constructor_authority(
        Arc::make_mut(&mut c.template_constructors),
        source_files,
        package_versions,
    );
    extend_constructor_index(Arc::make_mut(&mut c.constructors), &c.context.nominal_declarations);
    extend_enum_index(Arc::make_mut(&mut c.constructors), &c.context.enum_declarations);
    extend_generic_constructor_arities(Arc::make_mut(&mut c.constructors), &c.template_constructors);
    extend_constructor_authority(Arc::make_mut(&mut c.constructors), source_files, package_versions);
    let retained_union_count = c.unions.len();
    if context_changed || c.layout_inputs_grew {
        extend_body_index(&mut c.program.body_indices, &c.context)?;
        extend_unions(&mut c.unions, &c.context);
        c.intrinsic_layouts = intrinsic_declarations(
            &c.constructors,
            &c.context,
            &c.program.body_indices,
            &c.entry_file,
            std::mem::take(&mut c.intrinsic_layouts),
            "continuation",
            Some(&mut c.closed_carrier_signatures),
            &c.program.recorded,
        )?;
    }
    Ok(retained_union_count)
}

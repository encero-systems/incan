// Finish the native plan after checked module readers close. Included by `lowering.rs`.

/// The remaining layout and native publication inputs after the last ordinary or generic frame.
pub struct ReadyUnit {
    kind: String,
    context: Arc<BodyIrModule>,
    constructors: Arc<ConstructorIndex>,
    retained_constructors: Arc<ConstructorIndex>,
    body_indices: BodyIndex,
    runtime: Arc<RuntimeDeclarations>,
    recorded: Arc<crate::RecordedLayouts>,
    publication: Option<LibrarySource>,
    entry_owner: String,
    entry_file: String,
    intrinsics: Vec<EnumDeclaration>,
    inventories: Inventories,
    statics: Vec<StaticCell>,
    retained_nominals: Vec<NominalInstance>,
    original_nominal_count: usize,
}

/// Source-side inputs that still have library publication readers after frames close.
struct LibrarySource {
    template_constructors: Arc<ConstructorIndex>,
    source_context: Arc<BodyIrModule>,
    template_references: Vec<String>,
    open_native_callables: bool,
    body_positions: Vec<usize>,
    retained_program: ProgramContext,
}

/// Drain every frame the checked unit demands. A ready unit will neither read checked modules nor demand runtime again.
fn close_unit_frames(finishing: Finishing<'_>, kind: &str, trace: bool) -> Result<UnitAttempt, crate::LoweringError> {
    let original_nominal_count = finishing.context.nominal_declarations.len();
    trace_lowering(trace, "generic instances");
    let instance_work = planning_stage("settle_governed_instances");
    let (finishing, instance_cells) = match finishing.lower_generic_instances(original_nominal_count)? {
        Ok(lowered) => lowered,
        Err((retry, requests)) => return Ok(UnitAttempt::NeedsRuntime(retry, requests)),
    };
    drop(instance_work);
    let Finishing {
        template_constructors,
        constructors,
        source_context,
        template_references,
        context,
        program: retained_program,
        entry_owner,
        entry_file,
        intrinsics,
        closed_carrier_signatures,
        inventories,
        emitted_frames,
        mut statics,
        retained_nominals,
        owners,
        sources,
        files,
        unions,
        products,
    } = finishing;
    // Generic instances have closed. Only library publication still needs the source templates and frame positions.
    let signatures = planning_stage("release_closed_carrier_signatures");
    drop((closed_carrier_signatures, owners, sources, files, unions, products));
    drop(signatures);
    let retained_constructors = retained_program.constructors.clone();
    let body_indices = retained_program.body_indices.clone();
    let runtime = Arc::clone(&retained_program.runtime);
    let recorded = Arc::clone(&retained_program.recorded);
    let publication = (kind == "library").then_some(LibrarySource {
        template_constructors,
        source_context,
        template_references,
        open_native_callables: false,
        body_positions: emitted_frames.body_positions,
        retained_program,
    });
    drop(emitted_frames.positions);
    statics.extend(instance_cells);
    Ok(UnitAttempt::Ready(ReadyUnit {
        kind: kind.to_owned(),
        context,
        constructors,
        retained_constructors,
        body_indices,
        runtime,
        recorded,
        publication,
        entry_owner,
        entry_file,
        intrinsics,
        inventories,
        statics,
        retained_nominals,
        original_nominal_count,
    }))
}

impl ReadyUnit {
    /// Retain the defining Loaf's open native layouts even when the selected nominal has no methods.
    pub fn enable_open_native_layouts(&mut self) {
        if let Some(publication) = &mut self.publication {
            publication.open_native_callables = true;
        }
    }

    /// Append the defining Loaf's checked open frames before folding its native layout tables.
    pub fn publish_open_callables(
        &mut self,
        declarations: &BTreeMap<CanonicalSymbolId, crate::OpenDeclaration>,
        source_traits: &BTreeMap<CanonicalSymbolId, crate::OpenSourceTrait>,
        modules: &[BodyIrModule],
        sources: &[String],
        files: &[String],
    ) -> Result<BTreeMap<CanonicalSymbolId, String>, String> {
        let Some(publication) = &self.publication else {
            return Ok(BTreeMap::new());
        };
        crate::open_callables::publish(
            declarations,
            source_traits,
            &publication.template_constructors,
            modules,
            &publication.source_context,
            &self.context,
            &publication.retained_program,
            sources,
            files,
            &mut self.intrinsics,
            &mut self.inventories,
        )
    }

    /// Complete layouts and publish native exports from the owned frame results and layout facts.
    pub fn finish(
        self,
        tests: &[String],
        linked_static_exports: &BTreeMap<CanonicalSymbolId, LinkedStaticAccessors>,
        published: &mut Vec<NativeUnionDeclaration>,
    ) -> Result<Option<Plan>, crate::LoweringError> {
        let Self {
            kind,
            mut context,
            constructors,
            retained_constructors,
            body_indices,
            runtime,
            recorded,
            publication,
            entry_owner,
            entry_file,
            mut intrinsics,
            mut inventories,
            statics,
            retained_nominals,
            original_nominal_count,
        } = self;
        let kind = kind.as_str();
        if context.nominal_declarations.len() != original_nominal_count {
            let _layouts = planning_stage("join_late_model_layouts");
            let unions = collect_unions(&context);
            let facts = LayoutFacts::from_module(&context, &retained_constructors, &unions)?;
            inventories.models = lower_model_declarations(
                &retained_constructors,
                &context,
                &entry_file,
                &mut intrinsics,
                &retained_nominals,
                kind == "library",
                0,
                &facts,
            )?;
        }
        let zip_carriers =
            runtime_zip_carriers(&retained_constructors, &context, &body_indices, &runtime, &intrinsics)?;
        drop((retained_constructors, runtime));
        // Closed frames keep their native layouts. Source readers use the original declaration inventory.
        Arc::make_mut(&mut context)
            .nominal_declarations
            .truncate(original_nominal_count);
        validate_futures(&constructors, &context, &intrinsics, &recorded)?;
        drop(recorded);
        let entries = PlanEntries::select(&context, &body_indices, &entry_owner, kind, tests)?;
        drop(body_indices);

        // ---- Completed publication ----
        let sources_count = inventories.enums.len();
        let (exports, templates, enum_templates) = match publication {
            Some(LibrarySource {
                template_constructors,
                source_context,
                template_references,
                open_native_callables,
                body_positions,
                retained_program,
            }) => {
                publish_local_layouts(&mut inventories.models, &mut inventories.enums);
                LibraryPublication {
                    template_constructors,
                    constructors,
                    source_context,
                    context,
                    template_references,
                    open_native_callables,
                    retained_nominals,
                    retained_program,
                    body_positions,
                    intrinsics: &intrinsics,
                    entry_file: &entry_file,
                    linked_static_exports,
                }
                .publish(&mut inventories, published)?
            }
            None => {
                drop((retained_nominals, constructors, context));
                (Vec::new(), Vec::new(), Vec::new())
            }
        };
        if kind == "library" {
            publish_local_layouts(&mut [], &mut intrinsics);
        }
        inventories.enums.extend(intrinsics);
        let planned = completed_plan(
            entries,
            &entry_file,
            inventories,
            statics,
            exports,
            templates,
            enum_templates,
            zip_carriers,
            sources_count,
        )?;
        Ok(planned)
    }
}

impl Finishing<'_> {
    /// Lower the generic instances the preserved ordinary frames demand. When they need runtime declarations, return
    /// the attempt as a continuation with its state from before them restored.
    fn lower_generic_instances(
        mut self,
        original_nominal_count: usize,
    ) -> Result<Result<(Self, Vec<StaticCell>), (UnitContinuation, Vec<RuntimeRequirement>)>, crate::LoweringError>
    {
        let snapshot = RetrySnapshot::take(&self.inventories, &self.intrinsics);
        let mut instance_cells: Vec<StaticCell> = Vec::new();
        let mut instances = std::mem::take(&mut self.inventories.instances);
        let retention = lower_instances(
            &self.template_constructors,
            Arc::make_mut(&mut self.context),
            &self.source_context,
            &mut self.program,
            &mut instances,
            &self.unions,
            &self.sources,
            &self.files,
            &self.owners,
            &mut self.inventories,
            &mut self.intrinsics,
            &mut self.retained_nominals,
            &mut instance_cells,
            self.products.as_ref(),
        )?;
        let RuntimeRetention::NeedsRuntime(requests) = retention else {
            // A completed attempt releases the retry-only snapshot before it assembles the published plan.
            return Ok(Ok((self, instance_cells)));
        };
        self.inventories.instances = instances;
        let layout_inputs_grew = self.context.nominal_declarations.len() != original_nominal_count;
        let (inventories, intrinsic_layouts) = snapshot.restore(std::mem::take(&mut self.inventories));
        self.inventories = inventories;
        self.intrinsics = intrinsic_layouts;
        let mut retry = self.into_continuation();
        retry.layout_inputs_grew = layout_inputs_grew;
        Ok(Err((retry, requests)))
    }
}

/// What a library unit's completed plan reads to publish its generic templates, exports and native unions.
struct LibraryPublication<'a> {
    template_constructors: Arc<ConstructorIndex>,
    constructors: Arc<ConstructorIndex>,
    source_context: Arc<BodyIrModule>,
    context: Arc<BodyIrModule>,
    template_references: Vec<String>,
    open_native_callables: bool,
    retained_nominals: Vec<NominalInstance>,
    retained_program: ProgramContext,
    body_positions: Vec<usize>,
    intrinsics: &'a [EnumDeclaration],
    entry_file: &'a str,
    linked_static_exports: &'a BTreeMap<CanonicalSymbolId, LinkedStaticAccessors>,
}

/// Checked source and closed layout inputs needed to declare a library's native templates and public names.
struct LibraryDeclarationInputs<'a> {
    constructors: &'a ConstructorIndex,
    source: &'a BodyIrModule,
    closed: &'a BodyIrModule,
    references: &'a [String],
    instances: &'a [NominalInstance],
    open_native_callables: bool,
    bodies: &'a [usize],
    intrinsics: &'a [EnumDeclaration],
    file: &'a str,
}

/// Native library items declared without opening the checked statements they may implement.
#[derive(Default)]
struct LibraryDeclarations {
    exports: Vec<PlanExport>,
    models: Vec<GenericModelDeclaration>,
    enums: Vec<GenericEnumDeclaration>,
}

impl LibraryDeclarationInputs<'_> {
    /// Resolve generic layouts and canonical public names while preserving the source-produced layout order.
    fn declare(self, layouts: &mut [EnumDeclaration]) -> Result<LibraryDeclarations, String> {
        let models = generic_models(
            self.constructors,
            self.source,
            self.references,
            self.instances,
            self.open_native_callables,
            self.file,
        )?;
        let enums = generic_enums(
            self.constructors,
            self.source,
            self.closed,
            layouts,
            self.intrinsics,
            self.file,
        )?;
        let exports = loaf_exports(self.closed, self.bodies, self.source, &models, &enums);
        Ok(LibraryDeclarations { exports, models, enums })
    }
}

impl LibraryPublication<'_> {
    /// The library's exports with its static accessors, and its generic model and enum templates; its native
    /// unions go to `published`.
    fn publish(
        self,
        inventories: &mut Inventories,
        published: &mut Vec<NativeUnionDeclaration>,
    ) -> Result<
        (
            Vec<PlanExport>,
            Vec<GenericModelDeclaration>,
            Vec<GenericEnumDeclaration>,
        ),
        String,
    > {
        let LibraryDeclarations {
            mut exports,
            models,
            enums,
        } = LibraryDeclarationInputs {
            constructors: &self.template_constructors,
            source: &self.source_context,
            closed: &self.context,
            references: &self.template_references,
            instances: &self.retained_nominals,
            open_native_callables: self.open_native_callables,
            bodies: &self.body_positions,
            intrinsics: self.intrinsics,
            file: self.entry_file,
        }
        .declare(&mut inventories.enums)?;
        exports.append(&mut inventories.open_exports);
        drop((
            self.template_references,
            self.retained_nominals,
            self.template_constructors,
            self.body_positions,
            self.source_context,
        ));
        publish_static_accessors(
            &self.retained_program,
            self.linked_static_exports,
            self.entry_file,
            inventories,
            &mut exports,
        )?;
        drop(self.retained_program);
        publish_unions(&self.constructors, &self.context, &self.intrinsics, published)?;
        Ok((exports, models, enums))
    }
}

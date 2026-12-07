// Finish the native plan after checked module readers close. Included by `lowering.rs`.

/// The remaining layout and native publication inputs after the last ordinary or generic frame.
pub struct ReadyUnit {
    kind: String,
    context: Arc<BodyIrModule>,
    constructors: Arc<ConstructorIndex>,
    retained_constructors: Arc<ConstructorIndex>,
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
    body_positions: Vec<usize>,
    retained_program: ProgramContext,
}

/// Drain every frame the checked unit demands. A ready unit will neither read checked modules nor demand runtime again.
fn close_unit_frames(finishing: Finishing, kind: &str, trace: bool) -> Result<UnitAttempt, crate::LoweringError> {
    let original_nominal_count = finishing.context.nominal_declarations.len();
    trace_lowering(trace, "generic instances");
    let (finishing, instance_cells) = match finishing.lower_generic_instances(original_nominal_count)? {
        Ok(lowered) => lowered,
        Err((retry, requests)) => return Ok(UnitAttempt::NeedsRuntime(retry, requests)),
    };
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
    drop((closed_carrier_signatures, owners, sources, files, unions, products));
    let retained_constructors = retained_program.constructors.clone();
    let recorded = Arc::clone(&retained_program.recorded);
    let publication = (kind == "library").then_some(LibrarySource {
        template_constructors,
        source_context,
        template_references,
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
            let unions = collect_unions(&context);
            let facts = LayoutFacts::from_module(&context, &unions)?;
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
        let zip_carriers = runtime_zip_carriers(&retained_constructors, &context, &intrinsics)?;
        drop(retained_constructors);
        // Closed frames keep their native layouts. Source readers use the original declaration inventory.
        Arc::make_mut(&mut context)
            .nominal_declarations
            .truncate(original_nominal_count);
        let sources_count = inventories.enums.len();
        let selection = match publication {
            Some(LibrarySource {
                template_constructors,
                source_context,
                template_references,
                body_positions,
                retained_program,
            }) => {
                // Library publication reads the original carrier positions while updating the folded output layouts.
                inventories.enums.extend(intrinsics.iter().cloned());
                CompletionSelection::Library(LibraryPublication {
                    template_constructors,
                    constructors,
                    source_context,
                    context,
                    template_references,
                    retained_nominals,
                    retained_program,
                    body_positions,
                    intrinsics,
                    entry_file: &entry_file,
                    linked_static_exports,
                })
            }
            None => {
                drop(retained_nominals);
                let futures = validate_futures(&constructors, &context, &intrinsics, &recorded);
                drop(constructors);
                inventories.enums.extend(intrinsics);
                let entries = select_entries(&context, &entry_owner, kind, tests, &inventories, Some(sources_count));
                drop(context);
                CompletionSelection::Entries { futures, entries }
            }
        };
        fold_completed_inventories(&mut inventories, sources_count)?;

        // ---- Completed publication ----
        let (exports, templates, enum_templates, entries) = match selection {
            CompletionSelection::Library(library) => {
                publish_local_layouts(&mut inventories.models, &mut inventories.enums);
                validate_futures(&library.constructors, &library.context, &library.intrinsics, &recorded)?;
                let context = Arc::clone(&library.context);
                let (exports, templates, enum_templates) = library.publish(&mut inventories, published)?;
                let entries = select_entries(&context, &entry_owner, kind, tests, &inventories, None)?;
                (exports, templates, enum_templates, entries)
            }
            CompletionSelection::Entries { futures, entries } => {
                futures?;
                (Vec::new(), Vec::new(), Vec::new(), entries?)
            }
        };
        let Some(entries) = entries else {
            return Ok(None);
        };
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
        Ok(Some(planned))
    }
}

/// Programs and test units carry only entry and coroutine results through carrier folding. A library also needs
/// its specialized context until its exports and generic layouts have been published.
#[allow(clippy::large_enum_variant)]
enum CompletionSelection<'a> {
    Library(LibraryPublication<'a>),
    Entries {
        futures: Result<(), String>,
        entries: Result<Option<PlanEntries>, String>,
    },
}

impl Finishing {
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
    retained_nominals: Vec<NominalInstance>,
    retained_program: ProgramContext,
    body_positions: Vec<usize>,
    intrinsics: Vec<EnumDeclaration>,
    entry_file: &'a str,
    linked_static_exports: &'a BTreeMap<CanonicalSymbolId, LinkedStaticAccessors>,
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
        let templates = generic_models(
            &self.template_constructors,
            &self.source_context,
            &self.template_references,
            &self.retained_nominals,
            self.entry_file,
        )?;
        drop((self.template_references, self.retained_nominals));
        let enum_templates = generic_enums(
            &self.template_constructors,
            &self.source_context,
            &self.context,
            &mut inventories.enums,
            &self.intrinsics,
            self.entry_file,
        )?;
        drop(self.template_constructors);
        let mut exports = loaf_exports(
            &self.context,
            &self.body_positions,
            &self.source_context,
            &templates,
            &enum_templates,
        );
        drop((self.body_positions, self.source_context));
        publish_static_accessors(
            &self.retained_program,
            self.linked_static_exports,
            self.entry_file,
            inventories,
            &mut exports,
        )?;
        drop(self.retained_program);
        publish_unions(&self.constructors, &self.context, &self.intrinsics, published)?;
        Ok((exports, templates, enum_templates))
    }
}

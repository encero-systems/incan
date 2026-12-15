//! The rustc driver callbacks that declare planned items and verify the compilation.

use super::rustc_queries::{active_plan, take_active_plan};
use super::{
    Arc, Callbacks, FAILURE, FileName, Input, Plan, PlanReader, SYNTHETIC_SOURCE_NAME, Sources, TyCtxt,
    add_source_backed_declarations, ast, completed_codegen, declarations, install_active_plan,
    instantiate_generic_externals, interface, mir_built, native_alias_type, native_bridge_items,
    native_function_signature, native_roots, native_static_items, refuse, verify_library_argument_profiles,
    verify_library_enum, verify_library_layouts, verify_planned_clone_bounds,
};

/// Move the current reader's original external signatures to the metadata-refined Plan.
fn replace_plan(tcx: TyCtxt<'_>, active: Arc<PlanReader>, plan: Plan) -> Arc<PlanReader> {
    drop(active);
    let previous = match take_active_plan() {
        Ok(reader) => reader,
        Err(error) => tcx.dcx().fatal(error.to_string()),
    };
    let reader = Arc::new(previous.with_plan(plan));
    if let Err(error) = install_active_plan(Arc::clone(&reader)) {
        tcx.dcx().fatal(error.to_string());
    }
    reader
}

impl Callbacks {
    /// Declare checked callables before their program entries, retaining typed function-span failures across fatal
    /// errors. A program groups callables into fixed modules by stable compiler definition identity: rustc forms
    /// codegen units per module without repartitioning unrelated definitions as files or declaration counts change.
    pub(super) fn declare_callables(
        &self,
        compiler: &interface::Compiler,
        krate: &mut ast::Crate,
        sources: &Sources<'_>,
        plan: &PlanReader,
    ) {
        let mut grouped: std::collections::BTreeMap<usize, Vec<Box<ast::Item>>> = std::collections::BTreeMap::new();
        for function in &plan.functions {
            let span = match sources.span(&function.span) {
                Ok(span) => span,
                Err(error) => {
                    let message = error.to_string();
                    if let Ok(mut failure) = FAILURE.lock() {
                        *failure = Some(error);
                    }
                    compiler.sess.dcx().fatal(message);
                }
            };
            let lifted = match crate::closures::constructor(function)
                .map(|(name, _)| plan.function(name))
                .transpose()
            {
                Ok(lifted) => lifted.flatten(),
                Err(error) => compiler.sess.dcx().fatal(error.to_string()),
            };
            let mut item = match declarations::function(plan, function, lifted.as_deref(), span) {
                Ok(item) => item,
                Err(error) => compiler.sess.dcx().fatal(error.to_string()),
            };
            if let Some(owner) = &function.open_owner {
                item.attrs.extend(owner.default_docs.iter().map(|doc| {
                    crate::native_attributes::doc_attribute(&compiler.sess.psess.attr_id_generator, doc, span)
                }));
                match crate::open_methods::declaration(item, function, span) {
                    Ok(implementation) => krate.items.push(implementation),
                    Err(error) => compiler.sess.dcx().fatal(error.to_string()),
                }
                continue;
            }
            if !function.open_parameters.is_empty()
                && !plan
                    .exports
                    .iter()
                    .any(|export| export.path.strip_prefix("crate::") == Some(&function.name))
            {
                item.vis = crate::ast_build::inherited(span);
            }
            if !function.attributes.is_empty() {
                item.attrs.extend(crate::native_attributes::attributes(
                    &compiler.sess.psess.attr_id_generator,
                    function,
                    span,
                ));
                item.tokens = Some(crate::native_attributes::function_tokens(plan, function, span));
            }
            if plan.tests.contains(&function.name) {
                item.attrs.push(crate::test_unit::attribute(
                    &compiler.sess.psess.attr_id_generator,
                    span,
                ));
            }
            if self.partition {
                grouped
                    .entry(plan.function_partition(&function.name))
                    .or_default()
                    .push(item);
            } else {
                krate.items.push(item);
            }
        }
        for (partition, items) in grouped {
            krate
                .items
                .extend(declarations::partition_module(partition, items, krate.spans.inner_span));
        }
        if !plan.programs.is_empty() {
            krate
                .items
                .push(match crate::program_entries::dispatcher(plan, krate.spans.inner_span) {
                    Ok(item) => item,
                    Err(error) => compiler.sess.dcx().fatal(error.to_string()),
                });
        }
    }

    /// Declare compiler-owned bridges before publishing the library's public root names.
    pub(super) fn declare_bridges_and_exports(
        &self,
        compiler: &interface::Compiler,
        krate: &mut ast::Crate,
        plan: &Plan,
    ) {
        match native_bridge_items(plan, krate.spans.inner_span) {
            Ok(items) => krate.items.extend(items),
            Err(error) => compiler.sess.dcx().fatal(error.to_string()),
        }
        // A library unit re-exports its public names at the crate root (see `library_exports`).
        match crate::library_exports::items(
            plan,
            &self.library_facades,
            &compiler.sess.psess.attr_id_generator,
            krate.spans.inner_span,
        ) {
            Ok(items) => krate.items.extend(items),
            Err(error) => compiler.sess.dcx().fatal(error.to_string()),
        }
    }

    /// Declare static storage before gathering the native roots required by every declaration already emitted.
    pub(super) fn declare_storage_and_externs(
        &self,
        compiler: &interface::Compiler,
        krate: &mut ast::Crate,
        sources: &Sources<'_>,
        plan: &Plan,
    ) -> std::collections::BTreeSet<&'static str> {
        match native_static_items(plan, sources) {
            Ok(items) => krate.items.extend(items),
            Err(error) => compiler.sess.dcx().fatal(error.to_string()),
        }
        let mut roots = native_roots(plan);
        let declaration_roots = crate::native_crates::declaration_roots(krate);
        roots.extend(declaration_roots.iter().copied());
        // A root re-export names its item's own crate, declared here as a callee's crate is (see `library_exports`).
        roots.extend(
            self.library_facades
                .iter()
                .filter_map(crate::library_exports::LibraryFacade::native_root),
        );
        // `std` is already declared by the prelude injection; a second `extern crate std;` would collide with it.
        for root in roots
            .into_iter()
            .chain(self.shared.iter().map(String::as_str))
            .filter(|root| !matches!(*root, "std" | "crate"))
        {
            krate
                .items
                .push(declarations::external_crate(root, krate.spans.inner_span));
        }
        declaration_roots
    }

    /// Select the native bindings a registered dependency or an emitted procedural macro can resolve.
    fn select_macro_reach(
        &mut self,
        compiler: &interface::Compiler,
        krate: &ast::Crate,
        plan: &Plan,
        declared: std::collections::BTreeSet<&str>,
    ) -> Option<crate::native_macro_reach::NativeMacroReach> {
        let selection = self.macro_selection.take()?;
        let mut roots = native_roots(plan);
        roots.extend(declared);
        roots.extend(
            self.library_facades
                .iter()
                .filter_map(crate::library_exports::LibraryFacade::native_root),
        );
        // An external macro can emit a path to any exact binding this invocation supplies. Registration alone has
        // no such authored expansion, so ordinary units keep the narrower declaration roots.
        let attributes = crate::native_crates::macro_attribute_roots(krate);
        let expands_macros = selection
            .externs
            .iter()
            .any(|(name, _)| attributes.iter().any(|root| root.as_str() == name));
        let artifacts = selection
            .externs
            .iter()
            .filter(|(name, _)| expands_macros || roots.contains(name.as_str()))
            .map(|(_, path)| path.clone());
        let reach = crate::native_macro_reach::NativeMacroReach::select(
            artifacts,
            &selection.externs,
            &selection.search,
            &selection.sysroot,
            &selection.host,
        )
        .unwrap_or_else(|error| compiler.sess.dcx().fatal(error));
        (!reach.macros.is_empty()).then_some(reach)
    }
}

impl rustc_driver::Callbacks for Callbacks {
    /// Install the source-free root and the MIR query override. `INCAN_NATIVE_TIMING` opts into rustc's phase timings
    /// into the trace sink without enabling unstable command-line options or changing compilation policy.
    /// The source map owns one filename copied from the plan's shared file handle.
    fn config(&mut self, config: &mut interface::Config) {
        if config
            .opts
            .unstable_opts
            .threads
            .take()
            .is_some_and(|threads| threads > 1)
        {
            rustc_session::EarlyDiagCtxt::new(config.opts.error_format)
                .early_fatal("Incan requires a serial native front end (-Z threads above 1 is unsupported)");
        }
        let callable_bridge = self
            .reader
            .as_ref()
            .is_some_and(|reader| crate::native_callable_traits::needed(reader.plan()));
        let reader = self.reader.take();
        config.psess_created = Some(Box::new(move |session| {
            let Some(reader) = reader else {
                session.dcx().fatal("native session has no unclaimed plan reader");
            };
            if let Err(error) = install_active_plan(reader) {
                session.dcx().fatal(error.to_string());
            }
        }));
        self.timing.mark("rustc_options");
        let mut search = std::mem::take(&mut self.search);
        config
            .opts
            .search_paths
            .retain(|path| !search.iter().any(|held| held.kind == path.kind && held.dir == path.dir));
        search.append(&mut config.opts.search_paths);
        config.opts.search_paths = search;
        if !self.features.is_empty() || callable_bridge {
            // Written features come from the unit. A checked callable bridge can also authorize its generated ABI.
            config.opts.unstable_features = rustc_feature::UnstableFeatures::Allow;
        }
        self.timing.configure(config);
        if config.opts.incremental.is_some() && super::query_report::requested().is_some() {
            config.opts.unstable_opts.query_dep_graph = true;
        }
        crate::cross_target::configure(config);
        completed_codegen::install(config, self.completed_objects.take(), self.development);
        config.input = Input::Str {
            name: FileName::Custom(SYNTHETIC_SOURCE_NAME.to_owned()),
            input: String::new(),
        };
        config.override_queries = Some(|session, providers| {
            crate::native_timing::provide_codegen(providers);
            providers.queries.mir_built = mir_built;
            providers.queries.type_of = native_alias_type;
            providers.queries.fn_sig = native_function_signature;
            if session.opts.optimize == rustc_session::config::OptLevel::Aggressive
                && session
                    .opts
                    .crate_types
                    .contains(&rustc_session::config::CrateType::Rlib)
            {
                providers.queries.cross_crate_inlinable = super::library_inlining::cross_crate_inlinable;
            }
        });
    }

    /// Add source-backed layouts, callable signatures, public bridges, and external crates in dependency order.
    /// Structural slice owners use the implicit standard core crate rather than introducing another extern.
    fn after_crate_root_parsing(
        &mut self,
        compiler: &interface::Compiler,
        krate: &mut ast::Crate,
    ) -> rustc_driver::Compilation {
        self.timing.mark("rustc_session");
        let sources = Sources::new(compiler.sess.source_map());
        let plan = active_plan().unwrap_or_else(|error| compiler.sess.dcx().fatal(error.to_string()));

        // ---- Declared and generated unstable features ----
        let callable_features = if crate::native_callable_traits::needed(plan.plan()) {
            crate::native_callable_traits::FEATURES
        } else {
            &[]
        };
        let features = std::mem::take(&mut self.features);
        for feature in features
            .iter()
            .map(String::as_str)
            .chain(callable_features.iter().copied())
        {
            krate.attrs.push(ast::attr::mk_attr_nested_word(
                &compiler.sess.psess.attr_id_generator,
                ast::AttrStyle::Inner,
                ast::Safety::Default,
                rustc_span::sym::feature,
                rustc_span::Symbol::intern(&feature),
                krate.spans.inner_span,
            ));
        }

        // ---- Source-backed native declarations ----
        if let Err(error) =
            add_source_backed_declarations(&plan, &sources, &compiler.sess.psess.attr_id_generator, krate)
        {
            compiler.sess.dcx().fatal(error.to_string());
        }
        for item in &mut krate.items {
            let ast::ItemKind::TyAlias(alias) = &item.kind else {
                continue;
            };
            if let Some(input) = plan.alias_input(alias.ident.name.as_str()) {
                item.attrs.push(super::query_inputs::attribute(
                    &compiler.sess.psess.attr_id_generator,
                    input.fingerprint(),
                    item.span,
                ));
            }
        }
        krate.items.extend(
            plan.query_inputs
                .declaration(&compiler.sess.psess.attr_id_generator, krate.spans.inner_span),
        );

        // ---- Callable declarations and canonical entries ----
        self.declare_callables(compiler, krate, &sources, &plan);

        // ---- Compiler-owned bridges and public library names ----
        self.declare_bridges_and_exports(compiler, krate, &plan);

        // ---- Computed storage and exact native crate roots ----
        let declared = self.declare_storage_and_externs(compiler, krate, &sources, &plan);
        let deferred = self.select_macro_reach(compiler, krate, &plan, declared);
        drop(plan);
        drop(std::mem::take(&mut self.library_facades));
        drop(std::mem::take(&mut self.shared));
        self.timing.mark("incan_declarations");
        if let Some(reach) = deferred {
            let reader = match take_active_plan() {
                Ok(reader) => reader,
                Err(error) => compiler.sess.dcx().fatal(error.to_string()),
            };
            self.deferred = Some((reach, reader.into_plan()));
            rustc_driver::Compilation::Stop
        } else {
            rustc_driver::Compilation::Continue
        }
    }

    /// Verify external signatures and synthesized clone bounds against native metadata before building planned MIR.
    fn after_expansion(&mut self, _compiler: &interface::Compiler, tcx: TyCtxt<'_>) -> rustc_driver::Compilation {
        self.verify_after_expansion(tcx);
        rustc_driver::Compilation::Continue
    }

    /// Finish the optional Plan census and allow allocator reuse of retired frames before code generation.
    /// Development builds also snapshot the dynamic library generations the linked executable will require.
    fn after_analysis(&mut self, _compiler: &interface::Compiler, tcx: TyCtxt<'_>) -> rustc_driver::Compilation {
        self.timing.mark("rustc_analysis");
        match std::mem::replace(&mut self.plan_census, Ok(None)) {
            Ok(Some(census)) => {
                if let Err(error) = census.write(tcx) {
                    tcx.dcx().fatal(error);
                }
            }
            Ok(None) => {}
            Err(error) => tcx.dcx().fatal(error),
        }
        {
            let plan = match active_plan() {
                Ok(plan) => plan,
                Err(error) => tcx.dcx().fatal(error.to_string()),
            };
            if let Err(error) = super::query_report::write(tcx, &plan) {
                tcx.dcx().fatal(format!("cannot write native query report: {error}"));
            }
        }
        if tracing::enabled!(target: "incan::invocation", tracing::Level::TRACE) {
            let frames = active_plan().and_then(|plan| plan.remaining_mir());
            match frames {
                Ok((frames, locals, blocks)) => {
                    tracing::trace!(target: "incan::invocation", frames, locals, blocks, "remaining native executable frames")
                }
                Err(error) => tcx.dcx().fatal(error.to_string()),
            }
        }
        incan_platform_clock::release_free_heap();
        self.timing.mark("native_mir_heap_released");
        if self.development {
            self.loaded = match crate::native_shared::loaded(tcx) {
                Ok(loaded) => loaded,
                Err(error) => tcx.dcx().fatal(error.to_string()),
            };
        }
        self.timing.mark("dynamic_library_snapshot");
        crate::native_timing::record_front_end(self.rustc_started.elapsed());
        self.codegen_started = Some(std::time::Instant::now());
        rustc_driver::Compilation::Continue
    }
}

impl Callbacks {
    /// Verify the native plan after all source declarations and compiler-owned helper identities are settled.
    pub(super) fn verify_after_expansion(&mut self, tcx: TyCtxt<'_>) {
        self.timing.mark("rustc_expansion");
        crate::native_crates::bind_extern_crates(tcx);
        self.external_verification.begin_session();
        let mut plan = active_plan().unwrap_or_else(|error| tcx.dcx().fatal(error.to_string()));
        if let Err(error) = verify_library_argument_profiles(tcx, &plan, &mut self.external_verification) {
            refuse(tcx, error);
        }
        match instantiate_generic_externals(tcx, &plan) {
            Ok(Some(refined)) => plan = replace_plan(tcx, plan, refined),
            Ok(None) => {}
            Err(error) => refuse(tcx, error),
        }
        match verify_library_layouts(tcx, &plan, &mut self.external_verification) {
            Ok(Some(refined)) => plan = replace_plan(tcx, plan, refined),
            Ok(None) => {}
            Err(error) => refuse(tcx, error),
        }
        for value in plan.enums.iter().filter(|value| !value.library_item.is_empty()) {
            if let Err(error) = verify_library_enum(tcx, value, &mut self.external_verification) {
                refuse(tcx, error);
            }
        }
        if let Err(error) = crate::cloneable_closures::verify_captures(tcx, &plan, &mut self.external_verification) {
            refuse(tcx, error);
        }
        if let Err(error) = crate::statics::verify_method_results(tcx, &plan) {
            refuse(tcx, error);
        }
        if let Err(error) = verify_planned_clone_bounds(tcx, &plan, &mut self.external_verification) {
            refuse(tcx, error);
        }
        let externals = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::verify_native_externals",
        )
        .entered();
        let mut reused = 0;
        for external in &plan.externals {
            match self.external_verification.verify(tcx, external) {
                Ok(lent) => reused += usize::from(lent),
                Err(error) => refuse(tcx, error),
            }
        }
        tracing::trace!(target: "incan::invocation", reused, fresh = plan.externals.len() - reused, "native external verification");
        drop(externals);
        self.timing.mark("incan_native_verification");
        self.plan_census = crate::native_plan_report::capture(&plan);
        let owners = plan.mir_owners(tcx);
        drop(plan);
        let mut reader = match take_active_plan() {
            Ok(reader) => reader,
            Err(error) => tcx.dcx().fatal(error.to_string()),
        };
        reader.prepare_mir(owners);
        if let Err(error) = install_active_plan(Arc::new(reader)) {
            tcx.dcx().fatal(error.to_string());
        }
        self.timing.mark("native_mir_readers_ready");
    }
}

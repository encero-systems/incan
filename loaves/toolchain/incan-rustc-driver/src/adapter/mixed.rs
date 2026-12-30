//! One rustc session for an authored Rust root and a checked Incan native plan.

use super::{Arc, Callbacks, DriverError, Plan, PlanReader, TyCtxt, late_hir, rustc_queries};
use crate::identity::DriverIdentity;
use crate::rust_source_scope::SourceScope;
use incan_frontend::rust_abi_cache::RustAbiCache;
use rustc_ast as ast;
use rustc_hir::def::DefKind;
use rustc_hir::def_id::{CRATE_DEF_ID, LocalDefId};
use rustc_interface::interface::{Compiler, Config};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// The one shared wire model stays typed through native intake; paths resolve at their actual native consumers.
pub(crate) use internal_models::MixedRustRequest as MixedRustSource;

/// Read one current request from the prepared output grant, without rediscovering authored inputs.
pub(crate) fn read_mixed_request(path: &Path) -> Result<MixedRustSource, String> {
    internal_models::decode_mixed_rust_request(&crate::frontend::native_request_bytes(path)?)
}

/// Fixed inputs for the unified native unit. The finished Incan plan must use these same externs and output kind.
pub(crate) struct MixedInputs<'a> {
    pub(crate) source: MixedRustSource,
    pub(crate) project: &'a Path,
    pub(crate) output: &'a Path,
    pub(crate) identity: &'a DriverIdentity,
    pub(crate) externs: &'a [(String, PathBuf)],
    pub(crate) search: &'a [PathBuf],
    pub(crate) args: &'a [String],
    pub(crate) access: &'a incan_driver::unit::ToolchainAccess,
    pub(crate) kind: incan_driver::unit::UnitKind,
    pub(crate) overflow: bool,
}

/// Native declarations admitted before expansion, together with the Incan source collection's Rust demands.
pub(crate) struct MixedDeclarations {
    pub(crate) written: crate::rust_imports::MixedWrittenDeclarations,
    pub(crate) requests: BTreeSet<String>,
    /// The checked files that own the written declarations in a debug Loaf.
    pub(crate) debug_sources: Option<crate::spans::MixedDebugSources>,
}

/// A checked body plan and the same authenticated plan inputs used by the standalone adapter.
pub(crate) struct MixedBodies {
    pub(crate) checked: super::CheckedNativeCompilation,
    pub(crate) report: Option<PathBuf>,
    pub(crate) products: Option<PathBuf>,
    pub(crate) staging: Option<tempfile::TempDir>,
    pub(crate) source_texts: std::collections::BTreeMap<String, String>,
    pub(crate) native_documentation: Arc<crate::spans::NativeDocumentation>,
    pub(crate) published_sources: Arc<crate::spans::PublishedSources>,
    pub(crate) archive: Option<MixedArchive>,
}

/// Archive inputs retained from the checked continuation until its joined declarations settle.
pub(crate) struct MixedArchive {
    pub(crate) request: crate::library_native_reuse::Request,
    pub(crate) arguments: Vec<String>,
    pub(crate) target: String,
    pub(crate) output: PathBuf,
    pub(crate) facades: Vec<crate::library_exports::LibraryFacade>,
}

/// The immutable rustc invocation surviving the handoff from source intake to the body continuation.
pub(crate) struct MixedCompiler {
    args: Vec<String>,
    name: String,
    scope: SourceScope,
    features: Vec<String>,
    search: Vec<rustc_session::search_paths::SearchPath>,
    kind: incan_driver::unit::UnitKind,
    project: PathBuf,
    graph: Option<PathBuf>,
    environment: std::collections::BTreeMap<String, String>,
    extern_names: BTreeSet<String>,
    analysis_only: bool,
    diagnostics: Option<super::CollectedDiagnostics>,
}

impl MixedCompiler {
    /// Validate root admission and public output names, then derive native arguments with the authored Rust input.
    pub(crate) fn prepare(inputs: MixedInputs<'_>) -> Result<Self, DriverError> {
        if !inputs.source.analysis_only {
            super::output_file_name(inputs.output)?;
        }
        let scope = SourceScope::new(inputs.project, Path::new(&inputs.source.root))
            .map_err(|error| DriverError::Invocation(error.to_string()))?;
        let mut args = super::compilation_arguments(
            &inputs.source.name,
            inputs.output,
            inputs.identity,
            inputs.kind,
            inputs.overflow,
            inputs.externs,
            &inputs.source.edition,
            &inputs.source.source,
        );
        args.extend(inputs.source.arguments);
        args.extend_from_slice(inputs.args);
        if let Some(dependencies) = &inputs.source.dependencies {
            args.push(format!("--emit=link,dep-info={}", dependencies));
        }
        super::append_native_linkage(&mut args, &[], inputs.identity, None, inputs.access.links_sysroot())?;
        let graph = inputs.source.graph.map(PathBuf::from).or_else(|| {
            if inputs.source.analysis_only {
                return None;
            }
            inputs
                .output
                .file_name()
                .and_then(|name| name.to_str())
                .map(|name| inputs.output.with_file_name(format!("{name}.rust.incngraph")))
        });
        if let Some(output) = &graph {
            super::output_file_name(output)?;
        }
        Ok(Self {
            args,
            name: inputs.source.name,
            scope,
            kind: inputs.kind,
            features: super::declared_features(inputs.access)?,
            search: crate::native_search::dependencies(inputs.externs, inputs.search),
            project: inputs.project.to_path_buf(),
            environment: inputs
                .source
                .environment
                .into_iter()
                .map(|binding| (binding.name, binding.value))
                .collect(),
            extern_names: inputs.externs.iter().map(|(name, _)| name.clone()).collect(),
            graph,
            analysis_only: inputs.source.analysis_only,
            diagnostics: None,
        })
    }

    /// Attach this check's diagnostic collector to the emitter of its single native session. Builds leave it absent.
    pub(crate) fn collect_diagnostics(&mut self, diagnostics: super::CollectedDiagnostics) {
        self.diagnostics = Some(diagnostics);
    }

    /// Run resolution, the Incan body continuation, analysis, and linking in one pinned session. The continuation
    /// may keep publication work to finish once the native artifact exists.
    pub(crate) fn compile(
        self,
        declarations: MixedDeclarations,
        finish: impl FnOnce(Arc<RustAbiCache>) -> Result<MixedBodies, String> + Send,
    ) -> Result<Option<crate::library_native_reuse::Prepared>, DriverError> {
        rustc_queries::ensure_no_active_plan()?;
        let mut lease = super::COMPILATION.lock().map_err(|_| DriverError::State)?;
        let mut callback = Mixed {
            scope: self.scope,
            kind: self.kind,
            declarations,
            finish: Some(finish),
            refusal: None,
            native: Callbacks {
                features: self.features,
                library_facades: Arc::default(),
                search: self.search,
                shared: Vec::new(),
                development: false,
                loaded: Vec::new(),
                timing: crate::native_timing::Timing::requested(),
                rustc_started: std::time::Instant::now(),
                codegen_started: None,
                completed_objects: None,
                partition: false,
                reader: None,
                requirements: Default::default(),
                plan_report: None,
                external_verification: std::mem::take(&mut *lease),
                macro_selection: None,
                deferred: None,
                native_trace: None,
            },
            capture: None,
            staging: None,
            debug_sources: Default::default(),
            archive_reused: false,
            archive_receipt: None,
            project: self.project,
            graph: self.graph,
            observation: None,
            environment: self.environment,
            extern_names: self.extern_names,
            analysis_only: self.analysis_only,
            diagnostics: self.diagnostics,
        };
        *super::FAILURE.lock().map_err(|_| DriverError::State)? = None;
        let _locations = super::native_caller_locations::Scope::begin();
        crate::native_crates::release_extern_crates();
        let result = rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(&self.args, &mut callback));
        crate::native_crates::release_extern_crates();
        *lease = std::mem::take(&mut callback.native.external_verification);
        if let Some(error) = super::FAILURE.lock().map_err(|_| DriverError::State)?.take() {
            return Err(DriverError::Plan(error));
        }
        if let Some(error) = callback.refusal {
            return Err(DriverError::Invocation(error));
        }
        result.map_err(|_| DriverError::Compilation)?;
        if !callback.analysis_only && !callback.archive_reused {
            super::record_native_codegen(&self.name, callback.kind);
        }
        if let Some(observation) = callback.observation {
            observation
                .publish()
                .map_err(|error| DriverError::Invocation(error.to_string()))?;
        }
        Ok(callback.archive_receipt)
    }
}

struct Mixed<F> {
    scope: SourceScope,
    kind: incan_driver::unit::UnitKind,
    declarations: MixedDeclarations,
    finish: Option<F>,
    refusal: Option<String>,
    native: Callbacks,
    capture: Option<crate::spans::CapturedSourceScope>,
    staging: Option<tempfile::TempDir>,
    debug_sources: std::collections::BTreeMap<String, rustc_span::StableSourceFileId>,
    archive_reused: bool,
    archive_receipt: Option<crate::library_native_reuse::Prepared>,
    project: PathBuf,
    graph: Option<PathBuf>,
    observation: Option<crate::rust_codegraph::StagedObservation>,
    environment: std::collections::BTreeMap<String, String>,
    extern_names: BTreeSet<String>,
    analysis_only: bool,
    diagnostics: Option<super::CollectedDiagnostics>,
}

impl<F> rustc_driver::Callbacks for Mixed<F>
where
    F: FnOnce(Arc<RustAbiCache>) -> Result<MixedBodies, String>,
{
    /// Keep the authored Rust root and install the plan queries only for this native unit.
    fn config(&mut self, config: &mut Config) {
        super::authored_diagnostics::configure(config, self.diagnostics.take());
        config.opts.unstable_opts.threads = None;
        config.file_loader = Some(Box::new(self.scope.clone()));
        config.opts.logical_env.extend(std::mem::take(&mut self.environment));
        config.opts.search_paths.append(&mut self.native.search);
        if !self.native.features.is_empty() {
            config.opts.unstable_features = rustc_feature::UnstableFeatures::Allow;
        }
        crate::cross_target::configure(config);
        if !self.analysis_only {
            super::completed_codegen::install(config, None, false, false);
        }
        config.override_queries = Some(|session, providers| {
            // Every session counts a caller location's column in characters; only a supported one keeps cells to bind.
            providers.hooks.const_caller_location = super::native_caller_locations::caller_location;
            providers.queries.lower_to_hir = late_hir::lower_to_hir;
            providers.queries.hir_crate_items = crate::rust_facts::hir_crate_items;
            providers.queries.typeck_root = crate::rust_facts::typeck_root;
            providers.queries.local_trait_impls = super::late_clone_groups::local_trait_impls;
            providers.queries.analysis = super::late_clone_groups::analysis;
            providers.queries.fn_sig = rustc_queries::native_function_signature;
            providers.queries.mir_built = rustc_queries::mir_built;
        });
    }

    /// Insert the written declarations into the Rust crate before expansion and resolution run.
    fn after_crate_root_parsing(&mut self, compiler: &Compiler, krate: &mut ast::Crate) -> rustc_driver::Compilation {
        if !self.analysis_only && super::native_caller_locations::supported(&compiler.sess) {
            super::native_caller_locations::declare(&compiler.sess, krate);
        }
        let debug = self
            .declarations
            .debug_sources
            .take()
            .map(|sources| sources.register(compiler.sess.source_map()))
            .transpose()
            .unwrap_or_else(|error| compiler.sess.dcx().fatal(error.to_string()));
        if let Err(error) = crate::declarations::mixed_items(
            krate,
            &self.declarations.written.plan,
            &compiler.sess.psess.attr_id_generator,
            debug.as_ref().map(|sources| &sources.declarations),
        ) {
            compiler.sess.dcx().fatal(error.to_string());
        }
        if let Some(debug) = debug {
            self.debug_sources = debug.files;
        }
        let roots = self
            .declarations
            .requests
            .iter()
            .filter_map(|path| path.split("::").next())
            .chain(["incan_native_runtime", "incan_std_primitives"])
            .filter(|root| self.extern_names.contains(*root))
            .collect::<BTreeSet<_>>();
        for root in roots {
            krate
                .items
                .push(crate::declarations::external_crate(root, krate.spans.inner_span));
        }
        rustc_driver::Compilation::Continue
    }

    /// Use the resolved headers to check the Incan bodies and complete the private HIR inventory.
    fn after_expansion(&mut self, _: &Compiler, tcx: TyCtxt<'_>) -> rustc_driver::Compilation {
        crate::rust_source_reach::verify(tcx, &self.scope);
        if let Err(reason) = self.settle(tcx) {
            self.refusal = Some(reason);
            return rustc_driver::Compilation::Stop;
        }
        self.native.verify_after_expansion(tcx);
        rustc_driver::Compilation::Continue
    }

    /// Run the ordinary native plan observer after both languages pass rustc analysis.
    fn after_analysis(&mut self, compiler: &Compiler, tcx: TyCtxt<'_>) -> rustc_driver::Compilation {
        crate::lowered_call_check::verify(tcx);
        if let Some(output) = &self.graph {
            match crate::rust_codegraph::stage_mixed(tcx, &self.project, output) {
                Ok(observation) => self.observation = Some(observation),
                Err(reason) => {
                    self.refusal = Some(reason);
                    return rustc_driver::Compilation::Stop;
                }
            }
        }
        if self.analysis_only || self.archive_reused {
            rustc_driver::Compilation::Stop
        } else {
            self.native.after_analysis(compiler, tcx)
        }
    }
}

impl<F> Mixed<F>
where
    F: FnOnce(Arc<RustAbiCache>) -> Result<MixedBodies, String>,
{
    /// Match the written declarations against the final native plan. Only helper declarations may arrive late.
    fn settle(&mut self, tcx: TyCtxt<'_>) -> Result<(), String> {
        self.declarations.written.require_settled(tcx)?;
        let module = resolved_root(tcx, crate::declarations::GENERATED_MODULE, DefKind::Mod)?;
        let early = self
            .declarations
            .written
            .plan
            .functions
            .iter()
            .map(|function| Ok((function.name.clone(), resolved_root(tcx, &function.name, DefKind::Fn)?)))
            .collect::<Result<HashMap<_, _>, String>>()?;
        let models = resolve_written_models(tcx, &self.declarations.written.plan)?;
        let bindings = late_hir::Bindings::new(module, early, models.0, models.1);
        let headers =
            crate::rust_facts::local_headers(tcx, &self.declarations.requests, &bindings.early_definitions())?;
        let name = tcx.crate_name(rustc_hir::def_id::LOCAL_CRATE).to_string();
        let headers = RustAbiCache::from_facts(&name, &headers).map_err(|error| error.to_string())?;
        let finish = self.finish.take().ok_or("the mixed body phase already ran")?;
        let bodies = finish(Arc::new(headers))?;
        let (plan, requirements) =
            bodies
                .checked
                .into_mixed_reader(self.kind, bodies.report.as_deref(), bodies.products.as_deref())?;
        compare_declarations(&self.declarations.written.plan, &plan)?;
        let positions = crate::spans::native_positions(&bodies.native_documentation, &bodies.published_sources);
        if let Some(mut archive) = bodies.archive {
            let metadata =
                crate::native_plan_report::library_metadata(&archive.target, &mut archive.arguments, || {
                    incan_mir_plan_native::with_native_positions(&positions, || plan.library_digest(&self.project))
                })?;
            if let Some(metadata) = metadata {
                let receipt = archive.request.prepare(
                    &archive.output,
                    &self.project,
                    &archive.arguments[metadata],
                    &archive.facades,
                    &bodies.source_texts,
                    &bodies.native_documentation,
                )?;
                self.archive_reused = receipt.reused;
                self.archive_receipt = Some(receipt);
            }
        }
        self.native.requirements = requirements;
        self.staging = bodies.staging;
        let debug = !self.debug_sources.is_empty();
        self.capture = Some(crate::spans::captured_source_scope(
            crate::spans::CapturedSourceInput {
                texts: bodies.source_texts,
                documentation: bodies.native_documentation,
                published: bodies.published_sources,
                native_positions: std::sync::OnceLock::from(positions),
                registered: std::mem::take(&mut self.debug_sources),
                ..Default::default()
            },
            crate::spans::CapturedSourceNames::Diagnostics,
        )?);
        bindings.complete(tcx, &plan, debug)?;
        rustc_queries::install_active_plan(Arc::new(plan)).map_err(|error| error.to_string())
    }
}

/// Select the reasoned-about local owner from rustc's resolved module, refusing a cfg-removed declaration.
fn resolved_root(tcx: TyCtxt<'_>, name: &str, kind: DefKind) -> Result<LocalDefId, String> {
    resolved_child(tcx, CRATE_DEF_ID, name, kind)
}

/// Read a resolved local declaration without fixing the HIR inventory.
fn resolved_child(tcx: TyCtxt<'_>, module: LocalDefId, name: &str, kind: DefKind) -> Result<LocalDefId, String> {
    tcx.module_children_local(module)
        .iter()
        .filter(|child| child.ident.name.as_str() == name)
        .filter_map(|child| child.res.opt_def_id())
        .find(|def| tcx.def_kind(*def) == kind)
        .and_then(|def| def.as_local())
        .ok_or_else(|| format!("mixed crate resolved no local declaration `{name}`"))
}

/// Bind a written model's native layout and remember each Incan-owned name excluded from the Rust facet.
fn resolve_written_models(
    tcx: TyCtxt<'_>,
    plan: &Plan,
) -> Result<(HashMap<String, LocalDefId>, std::collections::HashSet<LocalDefId>), String> {
    let mut models = HashMap::new();
    let mut owned = std::collections::HashSet::new();
    for model in &plan.models {
        let layout = if model.source_name == model.name {
            resolved_root(tcx, &model.name, DefKind::Struct)?
        } else {
            let module = resolved_root(tcx, &crate::declarations::model_module_name(model), DefKind::Mod)?;
            owned.insert(module);
            owned.insert(resolved_root(tcx, &model.name, DefKind::TyAlias)?);
            resolved_child(tcx, module, &model.source_name, DefKind::Struct)?
        };
        owned.insert(layout);
        models.insert(model.name.clone(), layout);
    }
    Ok((models, owned))
}

/// A body may refine source-owned facts only if Rust's already-resolved callable ABI stays identical.
fn compare_declarations(written: &Plan, checked: &PlanReader) -> Result<(), String> {
    let declarations = checked.declarations_for(checked);
    for declaration in &written.functions {
        let function = declarations
            .function(&declaration.name)
            .ok_or_else(|| format!("Incan declaration `{}` has no checked native body", declaration.name))?;
        if declaration
            .parameters
            .iter()
            .map(|param| &param.ty)
            .ne(function.parameters.iter().map(|param| &param.ty))
            || &declaration.return_type != function.return_type
            || declaration.is_async != function.is_async
            || !function.generic_loans.is_empty()
            || function.retained_result_source >= 0
        {
            return Err(format!(
                "Incan declaration `{}` needs a settled native signature before checking Rust",
                declaration.name
            ));
        }
    }
    for model in checked.models.iter().filter(|model| model.library_item.is_empty()) {
        let early = written
            .models
            .iter()
            .find(|declaration| declaration.name == model.name)
            .ok_or_else(|| format!("Incan model `{}` has no settled written native layout", model.name))?;
        crate::rust_imports::require_mixed_model_layout(early, model)?;
    }
    Ok(())
}

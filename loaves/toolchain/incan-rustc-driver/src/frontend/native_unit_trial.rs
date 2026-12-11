//! Development trial of the ordinary unit entering rustc from checked declaration and body leases.

use std::sync::Arc;

use incan_lowering::{
    CheckedDeclarationAttempt, PreparedOrdinaryFrames, RecordedLayouts, RuntimeInputs, SourceInputs, SpooledExecutables,
};
use incan_mir_plan_native::source_span;
use incan_semantics_core::executable_representation::{CompiledSurfaceBodies, PreparedSurface};

use super::{CheckedSpoolProducts, CheckedUnit, PlanDependencies, StagedCheckedBodies, library_publication};
use crate::adapter::{CheckedNativeInputs, CompilationSession};
use crate::frontend::{
    LoafNativeClosure, LoafSurfaceFragments, UnitCompiled, UnitKind, apply_runtime_requirements, checked_program,
    macro_externs, prepare_native_executable_surface, prepare_runtime_layouts, prepare_runtime_requirements,
    publication_sources, reached_names, report_uncovered_declarations,
};
use crate::library_exports::{FacadeDeclarations, resolve_facades};
use crate::native_declarations::CallableDeclarations;

/// Checked source fragments or the exact library artifacts prepared before the checking process retired.
pub(super) enum NativeSurface {
    Fragments(LoafSurfaceFragments),
    Staged(PreparedSurface),
}

impl NativeSurface {
    /// Move the linked static declarations to the same native roster regardless of process placement.
    fn take_statics(
        &mut self,
    ) -> std::collections::BTreeMap<
        incan_semantics_core::CanonicalSymbolId,
        incan_semantics_core::body_ir::LinkedStaticAccessors,
    > {
        match self {
            Self::Fragments(surface) => std::mem::take(&mut surface.fragments.linked_statics),
            Self::Staged(surface) => std::mem::take(&mut surface.linked_statics),
        }
    }
}

impl CheckedUnit<'_> {
    /// Drive the current checked source and runtime selections through the native declaration route.
    pub(super) fn compile_native_trial(
        mut self,
        arguments: &[String],
    ) -> Result<UnitCompiled, Box<dyn std::error::Error>> {
        let program = &mut self.program;
        let mut recorded = match (&self.dependencies.namespace_pages, &self.dependencies.graph_body_output) {
            (Some(pages), Some(output)) => pages.prepare_layouts(program, &self.project_root, output)?,
            _ => Arc::default(),
        };
        let file = program
            .files
            .get(program.entry)
            .ok_or("selected Body IR entry source is missing")?
            .clone();
        let layouts = incan_lowering::layout_runtime_requirements(&program.modules, file.clone());
        prepare_runtime_layouts(program, layouts)?;
        let fragments = prepare_native_executable_surface(program)?;
        super::native_trial_receipt::install_resident_loaf_receipts(program, Arc::make_mut(&mut recorded))?;
        let mut retained = program
            .retained_namespaces
            .iter()
            .map(|module| module.authored_offset())
            .peekable();
        let outgoing = program.modules[program.own..]
            .iter_mut()
            .zip(&program.sources[program.own..])
            .enumerate()
            .filter_map(|(offset, (module, source))| {
                retained
                    .next_if_eq(&offset)
                    .is_none()
                    .then_some((module, source.as_str()))
            });
        let products = CheckedSpoolProducts::selected(
            &program.cacheable_bodies,
            self.native_products.as_deref(),
            self.dependencies.plan_record_report.is_some(),
        );
        let spool = StagedCheckedBodies::issue(self.output, Arc::make_mut(&mut recorded), outgoing, products)?;
        self.compile_leased_native_trial(
            arguments,
            recorded,
            spool.as_ref().map(|spool| spool.reader.as_ref()),
            fragments.map(NativeSurface::Fragments),
        )
    }

    /// Prepare rustc's declarations from either process's checked leases, then lower exclusively on body demand.
    pub(super) fn compile_leased_native_trial(
        mut self,
        arguments: &[String],
        mut recorded: Arc<RecordedLayouts>,
        spool: Option<&SpooledExecutables<std::fs::File>>,
        mut publication_surface: Option<NativeSurface>,
    ) -> Result<UnitCompiled, Box<dyn std::error::Error>> {
        let program = &mut self.program;
        if self.native_products.is_some() {
            Arc::make_mut(&mut recorded).select_dependencies(Arc::new(PlanDependencies {
                loaves: Arc::clone(&program.dependencies.loaves),
                generations: Default::default(),
            }));
        }
        let file = program
            .files
            .get(program.entry)
            .ok_or("selected Body IR entry source is missing")?
            .clone();
        let linked_static_exports = publication_surface
            .as_mut()
            .map_or_else(Arc::default, |surface| Arc::new(surface.take_statics()));
        let kind = self.kind.as_str();
        let selected = SourceInputs {
            sources: Vec::new(),
            files: program.files.clone(),
            tests: program.tests.iter().map(|test| test.entry.clone()).collect(),
            package_versions: program.dependencies.package_versions.clone(),
            overflow_checks: self.overflow_checks,
            scalar_products: self.native_products.take(),
            scalar_bodies: std::mem::take(&mut program.cacheable_bodies),
            member_owners: Arc::new(std::mem::take(&mut program.member_owners)),
            record_report: self
                .dependencies
                .plan_record_report
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            linked_static_exports,
            recorded_layouts: recorded,
            dependency_diagnostics: Arc::clone(&program.dependencies.diagnostics),
        };
        let mut attempt = PreparedOrdinaryFrames::start_borrowed(
            &program.modules,
            selected,
            &program.sources,
            i64::try_from(program.entry)?,
            kind,
        )?;
        let (mut frames, tables) = loop {
            match attempt {
                CheckedDeclarationAttempt::Ready(ready) => break *ready,
                CheckedDeclarationAttempt::NeedsRuntime(continuation, requests) => {
                    let prepared = prepare_runtime_requirements(program, &program.dependencies.loaves, &requests)?;
                    let selected = apply_runtime_requirements(program, &requests, prepared)?;
                    attempt = continuation.resume(&RuntimeInputs {
                        modules: &program.modules,
                        sources: &program.sources,
                        files: &program.files,
                        selected: Some(&selected),
                        entry: program.entry,
                        kind,
                        package_versions: &program.dependencies.package_versions,
                        dependency_diagnostics: &program.dependencies.diagnostics,
                    })?;
                }
            }
        };
        if self.kind == UnitKind::Program
            && let Some(selection) = self.selection.take()
        {
            frames.select_plan_pages(selection, &tables)?;
        }
        let published_unions = if program.manifest.is_some() {
            frames.published_unions()?
        } else {
            Vec::new()
        };
        let native = CheckedNativeInputs::prepare(frames, tables, source_span(&file, 1, 1))?
            .ok_or("checked source has no program entry")?
            .into_compilation()?;
        let (declarations, callables, requirements) = native.declarations();
        let surface = publication_surface
            .zip(program.manifest.as_ref())
            .map(|(surface, manifest)| {
                let surface = match surface {
                    NativeSurface::Fragments(fragments) => fragments,
                    NativeSurface::Staged(surface) => return Ok(surface),
                };
                let sources = publication_sources(program, &self.project_root);
                let native_export = |identity: &incan_semantics_core::CanonicalSymbolId| {
                    let name = incan_semantics_core::encode_incan_symbol_identity(identity);
                    declarations.exports.iter().any(|export| export.name == name)
                };
                let surface = surface
                    .encode(
                        manifest,
                        true,
                        native_export,
                        &sources,
                        CompiledSurfaceBodies {
                            modules: &program.modules[program.own..],
                            archived: &|body| match spool {
                                Some(spool) => spool.encoded_callable(body),
                                None => Ok(None),
                            },
                        },
                    )
                    .map_err(|why| why.to_string())?;
                report_uncovered_declarations(manifest, &surface, &sources);
                Ok::<_, String>(surface)
            })
            .transpose()?;
        let native_facades = FacadeDeclarations::new(
            declarations.into(),
            CallableDeclarations::Headers(callables),
            &declarations.exports,
        );
        let library_facades = resolve_facades(&native_facades, program.manifest.as_ref())?;
        let dependencies = self.dependencies;
        let externs = crate::native_crates::link_externs(
            requirements,
            &library_facades,
            &dependencies.externs,
            &self.loaves,
            &reached_names(program),
            &dependencies.anchors,
        )?;
        let closure = |manifest: &crate::frontend::LibraryManifest| LoafNativeClosure {
            externs: externs.clone(),
            search: std::mem::take(&mut self.published_search),
            macro_externs: macro_externs(manifest, &dependencies.externs, &self.loaf_links),
        };
        let publication = library_publication(
            program,
            published_unions,
            self.output,
            surface,
            &dependencies.anchors,
            closure,
        )?;
        let tests = (self.kind == UnitKind::Test)
            .then(|| crate::test_unit::report(&program.tests, &declarations.tests))
            .transpose()?;
        let body_evaluations = program.body_evaluations;
        let captured_texts = native_source_texts(program);
        checked_program::return_retained_namespaces(program, &dependencies.graph_body_records);
        dependencies.graph_body_records.settle_namespace_retention();
        drop(self.program);
        let mut rustc_args = dependencies.rustc_args;
        rustc_args.extend(crate::foreign::clove_link_arguments(
            &requirements.foreign,
            &self.cloves,
        )?);
        let products = dependencies
            .plan_record_products
            .as_ref()
            .map(|records| records.root.as_path());
        let predecessor = products.map(|directory| directory.join(crate::adapter::PREDECESSOR_LOCATOR));
        native.compile_products(
            CompilationSession {
                crate_name: &arguments[1],
                output: self.output,
                identity: &self.identity,
                externs: &externs,
                dependency_search_paths: &dependencies.directories,
                rustc_args: &rustc_args,
                access: &self.access,
                shared_store: dependencies.shared_native.as_deref(),
                installed: &dependencies.installed_native,
                kind: self.kind,
                overflow_checks: self.overflow_checks,
                library_facades,
                plan_record_report: dependencies.plan_record_report.as_deref(),
                previous_link_locator: predecessor.as_deref(),
                captured_sources: self.captured_sources,
                captured_texts,
            },
            products,
        )?;
        if let Some(tests) = tests {
            std::fs::write(self.output.with_extension("tests.json"), serde_json::to_vec(&tests)?)?;
        }
        if let Some((directory, publication)) = publication {
            publication.write(&directory)?;
        }
        if let Some(report) = dependencies.compile_body_count_report
            && let Err(reason) = crate::checked_body_counts::publish_provider(&report, &arguments[0], body_evaluations)
        {
            tracing::warn!(target: "incan::invocation", %reason, "provider body tally unavailable");
        }
        incan_frontend::loaf_index::settle_retained_loaves(true);
        Ok(UnitCompiled::InProcess)
    }
}

/// Move authored checked source into rustc's source map, including units without a separately captured directory.
fn native_source_texts(program: &mut crate::frontend::CheckedProgram) -> std::collections::BTreeMap<String, String> {
    let mut captured = checked_program::take_captured_texts(program);
    for (file, source) in program.files.iter().zip(&mut program.sources).skip(program.own) {
        captured.entry(file.clone()).or_insert_with(|| std::mem::take(source));
    }
    captured
}

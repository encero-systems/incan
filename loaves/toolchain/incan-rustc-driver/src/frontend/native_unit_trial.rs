//! Development trial of the ordinary unit entering rustc from checked declaration and body leases.

use std::sync::Arc;

use incan_driver::loaf_publication::{LoafPublicationStage, StagedLoafPublication};

use incan_lowering::{
    CheckedDeclarationAttempt, NativeFrameStores, PreparedOrdinaryFrames, RecordedLayouts, RuntimeInputs, SourceInputs,
    SpooledExecutables,
};
use incan_mir_plan_native::source_span;
use incan_semantics_core::executable_representation::{CompiledSurfaceBodies, PreparedSurface};

use super::native_body_inputs::PreparedBodyInputs;
use super::native_positioned_handoff::{PositionedNativeHandoff, publish_companions, stage_descriptor};
use super::{
    AuthoredSpoolInput, CheckedSpoolProducts, CheckedUnit, PlanDependencies, StagedCheckedBodies, library_publication,
};
use crate::adapter::{CheckedNativeCompilation, CheckedNativeInputs, CompilationSession, NativePlacement};
use crate::frontend::{
    LoafNativeClosure, LoafSurfaceFragments, UnitCompiled, UnitKind, apply_runtime_requirements, checked_program,
    macro_externs, prepare_native_executable_surface, prepare_runtime_layouts, prepare_runtime_requirements,
    publication_sources, reached_names, report_uncovered_declarations,
};
use crate::library_exports::{FacadeDeclarations, resolve_facades};
use crate::native_declarations::CallableDeclarations;
use std::path::PathBuf;

/// Keep the checked reader, selected outputs, and exact native bindings together until rustc takes custody.
pub(super) struct PreparedCheckedNative {
    pub(super) native: CheckedNativeCompilation,
    pub(super) report: Option<PathBuf>,
    pub(super) products: Option<crate::rustc_process::PlanRecordProducts>,
    pub(super) count_report: Option<PathBuf>,
    directories: Vec<PathBuf>,
    pub(super) rustc_args: Vec<String>,
    shared_native: Option<PathBuf>,
    installed_native: crate::native_shared::InstalledNative,
    pub(super) publication: Option<StagedLoafPublication>,
    pub(super) captured_texts: std::collections::BTreeMap<String, String>,
    pub(super) native_documentation: Arc<crate::spans::NativeDocumentation>,
    pub(super) staging: Option<tempfile::TempDir>,
    body_inputs: PreparedBodyInputs,
    tests: Option<serde_json::Value>,
    capabilities: Option<Vec<incan_semantics_core::authority::CapabilityGrantDeclaration>>,
    externs: Vec<(String, PathBuf)>,
    pub(super) library_facades: Vec<crate::library_exports::LibraryFacade>,
    pub(super) body_evaluations: usize,
}

#[cfg(test)]
impl PreparedCheckedNative {
    /// Exercise the worker's native and checked-body admission against the fixture's sealed extents.
    pub(super) fn reopen_fixture_transfer(
        self,
        output: &std::path::Path,
    ) -> Result<(CheckedNativeCompilation, tempfile::TempDir), Box<dyn std::error::Error>> {
        let stage = prepare_handoff_directory(output, self.staging)?;
        let directory = stage.path();
        let native = self.native.stage(directory)?;
        let bodies = self.body_inputs.stage(directory)?;
        let layouts = bodies.bind(directory, &directory.join("checked-frames"))?;
        Ok((native.open(directory, layouts, None)?, stage))
    }
}

impl CheckedUnit<'_> {
    /// Drive the current checked source and runtime selections through the native declaration route.
    pub(super) fn compile_native_trial(
        mut self,
        arguments: &[String],
        description: &[u8],
        hands_off: Option<&dyn Fn() -> bool>,
    ) -> Result<UnitCompiled, Box<dyn std::error::Error>> {
        let prepared = self.prepare_checked_native(arguments)?;
        let placement = if hands_off.is_some_and(|retire| retire()) {
            NativePlacement::Retiring
        } else {
            NativePlacement::Local
        };
        self.compile_prepared(arguments, prepared, placement, description)
    }

    /// Issue the resident checked body lease used by both ordinary and mixed rustc.
    pub(super) fn prepare_checked_native(
        &mut self,
        arguments: &[String],
    ) -> Result<PreparedCheckedNative, Box<dyn std::error::Error>> {
        let program = &mut self.program;
        let (mut recorded, namespaces) =
            match (&self.dependencies.namespace_pages, &self.dependencies.graph_body_output) {
                (Some(pages), Some(output)) => {
                    let (selected, namespaces) = pages.prepare_leased_layouts(program, &self.project_root, output)?;
                    (selected, Some(namespaces))
                }
                _ => (Arc::default(), None),
            };
        let file = program
            .files
            .get(program.entry)
            .ok_or("selected Body IR entry source is missing")?
            .clone();
        let layouts = incan_lowering::layout_runtime_requirements(&program.modules, file.clone());
        prepare_runtime_layouts(program, layouts)?;
        let fragments = prepare_native_executable_surface(program)?;
        let published = crate::frontend::native_loaf_receipt::install_resident_loaf_receipts(
            program,
            Arc::make_mut(&mut recorded),
        )?;
        let mut retained = program
            .retained_namespaces
            .iter()
            .map(|module| module.authored_offset())
            .peekable();
        let outgoing = program.modules[program.own..]
            .iter_mut()
            .zip(&program.sources[program.own..])
            .enumerate()
            .map(|(offset, (module, source))| AuthoredSpoolInput {
                module,
                source,
                keep_resident: retained.next_if_eq(&offset).is_some(),
            });
        let products = CheckedSpoolProducts::selected(
            &program.cacheable_bodies,
            self.native_products.as_deref(),
            self.dependencies.plan_record_report.is_some(),
        );
        let spool = StagedCheckedBodies::issue(self.output, Arc::make_mut(&mut recorded), outgoing, products)?;
        let mut prepared = self.prepare_leased_native_trial(arguments, recorded, spool.as_ref(), fragments)?;
        if let Some(spool) = spool {
            prepared.staging = Some(spool.directory);
            prepared.body_inputs.spool = Some(spool.receipt);
        }
        prepared.body_inputs.namespace = namespaces;
        prepared.body_inputs.published = published;
        Ok(prepared)
    }

    /// Settle the checked declarations once, then leave all executable demand to the native reader.
    fn prepare_leased_native_trial(
        &mut self,
        arguments: &[String],
        recorded: Arc<RecordedLayouts>,
        spool: Option<&StagedCheckedBodies>,
        mut publication_surface: Option<LoafSurfaceFragments>,
    ) -> Result<PreparedCheckedNative, Box<dyn std::error::Error>> {
        // rustc reuses this unit's MIR from its previous build under the same reports, so the frames' headers join it.
        // A library compiled without records only reports what it did, and keeps nothing for a next build.
        let keeps_state = self.kind != UnitKind::Library || self.dependencies.plan_record_products.is_some();
        let incremental = self
            .dependencies
            .plan_record_report
            .as_deref()
            .filter(|_| self.overflow_checks && keeps_state)
            .map(|report| crate::adapter::native_state_directory(report, &arguments[1], &self.identity.toolchain))
            .transpose()?
            .flatten();
        let TrialDeclarations {
            native,
            published_unions,
            layouts: recorded,
            loaves,
            product_dependencies,
        } = self.prepare_trial_declarations(
            recorded,
            publication_surface.as_mut(),
            &NativeFrameStores {
                staging: spool.map(|spool| spool.directory.path().to_owned()),
                incremental,
            },
        )?;
        self.timing.mark("native_declarations_prepared");
        let program = &mut self.program;
        let (declarations, callables, requirements) = native.declarations();
        let surface = stage_trial_publication(
            program,
            self.output,
            &self.project_root,
            publication_surface,
            declarations,
            spool.map(|spool| spool.reader.as_ref()),
        )?;
        let native_facades = FacadeDeclarations::new(
            declarations.into(),
            CallableDeclarations::Headers(callables),
            &declarations.exports,
        );
        let library_facades =
            resolve_facades(&native_facades, program.manifest.as_ref(), &program.dependencies.loaves)?;
        let dependencies = &mut self.dependencies;
        let externs = crate::native_crates::link_externs(
            requirements,
            &library_facades,
            &dependencies.externs,
            &self.loaves,
            &reached_names(program),
            &dependencies.anchors,
            self.mixed_name.as_deref(),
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
            &self.project_root,
            closure,
        )?;
        let tests = (self.kind == UnitKind::Test)
            .then(|| crate::test_unit::report(&program.tests, &declarations.tests))
            .transpose()?;
        let body_evaluations = program.body_evaluations;
        if let Some(documentation) = program.signature_documentation.take() {
            let directory = self.output.parent().ok_or("native output has no staging directory")?;
            crate::frontend::signature_documentation::write(directory, Some(&documentation))?;
        }
        let captured_texts = native_source_texts(program);
        let native_documentation = Arc::new(std::mem::take(&mut program.native_documentation));
        let capabilities = (self.kind != UnitKind::Library).then(|| std::mem::take(&mut program.capabilities));
        if publication.is_none() {
            checked_program::return_retained_namespaces(program, &dependencies.graph_body_records);
        }
        dependencies.graph_body_records.settle_namespace_retention();
        drop(std::mem::take(&mut dependencies.graph_body_records));
        drop(dependencies.namespace_pages.take());
        drop(std::mem::take(&mut program.modules));
        incan_platform_clock::release_free_heap();
        dependencies.rustc_args.extend(crate::foreign::clove_link_arguments(
            &requirements.foreign,
            &self.cloves,
        )?);
        Ok(PreparedCheckedNative {
            native,
            report: dependencies.plan_record_report.take(),
            products: dependencies.plan_record_products.take(),
            count_report: dependencies.compile_body_count_report.take(),
            directories: std::mem::take(&mut dependencies.directories),
            rustc_args: std::mem::take(&mut dependencies.rustc_args),
            shared_native: dependencies.shared_native.take(),
            installed_native: std::mem::take(&mut dependencies.installed_native),
            publication,
            captured_texts,
            native_documentation,
            staging: None,
            body_inputs: PreparedBodyInputs {
                layouts: recorded,
                loaves,
                namespace: None,
                published: Default::default(),
                spool: None,
                dependencies: product_dependencies,
            },
            tests,
            capabilities,
            externs,
            library_facades,
            body_evaluations,
        })
    }

    /// Select declaration frames and settle their exact runtime requirements before opening rustc.
    fn prepare_trial_declarations(
        &mut self,
        mut recorded: Arc<RecordedLayouts>,
        publication_surface: Option<&mut LoafSurfaceFragments>,
        stores: &NativeFrameStores,
    ) -> Result<TrialDeclarations, Box<dyn std::error::Error>> {
        if let Some(activation) = self.dependencies.caller_activation.take() {
            let manifest = self
                .program
                .manifest
                .as_ref()
                .ok_or("caller activation requires checked declarations")?;
            self.dependencies.open_native_callables = activation.select(manifest, self.mixed_name.is_some())?;
        }
        let program = &mut self.program;
        let product_dependencies = self
            .native_products
            .is_some()
            .then(|| Arc::new(PlanDependencies::new(&program.dependencies.loaves)));
        if let Some(dependencies) = &product_dependencies {
            Arc::make_mut(&mut recorded).select_dependencies(dependencies.clone());
        }
        let loaves = Arc::clone(&program.dependencies.loaves);
        let file = program
            .files
            .get(program.entry)
            .ok_or("selected Body IR entry source is missing")?
            .clone();
        let linked_static_exports = publication_surface.map_or_else(Arc::default, |surface| {
            Arc::new(std::mem::take(&mut surface.fragments.linked_statics))
        });
        let kind = self.kind.as_str();
        let selected = SourceInputs {
            sources: Vec::new(),
            files: program.files.clone(),
            tests: program.tests.iter().map(|test| test.entry.clone()).collect(),
            package_versions: program.dependencies.package_versions.clone(),
            overflow_checks: self.overflow_checks,
            scalar_products: self.native_products.take(),
            scalar_bodies: std::mem::take(&mut program.cacheable_bodies),
            linked_native_crates: self.dependencies.externs.iter().map(|(name, _)| name.clone()).collect(),
            open_native_layouts: self.dependencies.open_native_callables,
            member_owners: Arc::new(std::mem::take(&mut program.member_owners)),
            record_report: self
                .dependencies
                .plan_record_report
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            linked_static_exports,
            recorded_layouts: Arc::clone(&recorded),
            dependency_diagnostics: Arc::clone(&program.dependencies.diagnostics),
        };
        let mut attempt = PreparedOrdinaryFrames::start_borrowed(
            &program.modules,
            selected,
            &program.sources,
            stores,
            i64::try_from(program.entry)?,
            kind,
        )?;
        let (mut frames, mut tables) = loop {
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
        let mut open_callables = crate::rust_caller_open::OpenCallables::select(
            program.manifest.as_ref(),
            self.dependencies.open_native_callables,
        );
        let authored = program.own..;
        open_callables.prepare_native(
            &mut frames,
            &mut tables,
            &program.modules[authored.clone()],
            &program.sources[authored.clone()],
            &program.files[authored],
        )?;
        open_callables.finish(program.manifest.as_mut());
        let published_unions = if program.manifest.is_some() {
            frames.published_unions()?
        } else {
            Vec::new()
        };
        let native = CheckedNativeInputs::prepare(frames, tables, source_span(&file, 1, 1))?
            .ok_or_else(|| self.receipt.missing_entrypoint(&self.source_path))?
            .into_compilation()?;
        let (declarations, callables, requirements) = native.declarations();
        let surface = publication_surface
            .zip(program.manifest.as_ref())
            .map(|(surface, manifest)| {
                let directory = self.output.parent().ok_or("library output has no directory")?;
                let mut stage = LoafPublicationStage::new(directory).map_err(|why| why.to_string())?;
                let surface = match surface {
                    NativeSurface::Staged(surface) => surface,
                    NativeSurface::Fragments(fragments) => {
                        let authored = program.own..;
                        let sources = publication_sources(
                            &program.modules[authored.clone()],
                            &program.files[authored.clone()],
                            &program.sources[authored.clone()],
                            &self.project_root,
                        );
                        let native_exports: std::collections::BTreeMap<_, _> = declarations
                            .exports
                            .iter()
                            .filter_map(|export| Some((export.declaration.as_ref()?, export.name.as_str())))
                            .collect();
                        let native_export =
                            |identity: &incan_semantics_core::CanonicalSymbolId| native_exports.get(identity).copied();
                        let surface = stage
                            .encode_checked_archive(&manifest.name, |archive| {
                                fragments.encode(
                                    manifest,
                                    true,
                                    native_export,
                                    &sources,
                                    CompiledSurfaceBodies {
                                        modules: &program.modules[authored],
                                        archived: &|body| match spool {
                                            Some(spool) => spool.encoded_callable(body),
                                            None => Ok(None),
                                        },
                                    },
                                    archive,
                                )
                            })
                            .map_err(|why| why.to_string())?;
                        report_uncovered_declarations(manifest, &surface, &sources);
                        surface
                    }
                };
                Ok::<_, String>((surface, stage))
            })
            .transpose()?;
        let native_facades = FacadeDeclarations::new(
            declarations.into(),
            CallableDeclarations::Headers(callables),
            &declarations.exports,
        );
        let library_facades =
            resolve_facades(&native_facades, program.manifest.as_ref(), &program.dependencies.loaves)?;
        let dependencies = &mut self.dependencies;
        let externs = crate::native_crates::link_externs(
            requirements,
            &library_facades,
            &dependencies.externs,
            &self.loaves,
            &reached_names(program),
            &dependencies.anchors,
            self.mixed_name.as_deref(),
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
            &self.project_root,
            closure,
        )?;
        let tests = (self.kind == UnitKind::Test)
            .then(|| crate::test_unit::report(&program.tests, &declarations.tests))
            .transpose()?;
        let body_evaluations = program.body_evaluations;
        if let Some(documentation) = program.signature_documentation.take() {
            let directory = self.output.parent().ok_or("native output has no staging directory")?;
            crate::frontend::signature_documentation::write(directory, Some(&documentation))?;
        }
        let captured_texts = native_source_texts(program);
        let native_documentation = Arc::new(std::mem::take(&mut program.native_documentation));
        let capabilities = (self.kind != UnitKind::Library).then(|| std::mem::take(&mut program.capabilities));
        if publication.is_none() {
            checked_program::return_retained_namespaces(program, &dependencies.graph_body_records);
        }
        dependencies.graph_body_records.settle_namespace_retention();
        drop(std::mem::take(&mut dependencies.graph_body_records));
        drop(dependencies.namespace_pages.take());
        drop(std::mem::take(&mut program.modules));
        incan_platform_clock::release_free_heap();
        dependencies.rustc_args.extend(crate::foreign::clove_link_arguments(
            &requirements.foreign,
            &self.cloves,
        )?);
        Ok(PreparedCheckedNative {
            native,
            published_unions,
            layouts: recorded,
            loaves,
            product_dependencies,
        })
    }

    /// Run rustc and publish companion outputs after the native reader successfully finishes.
    fn compile_prepared(
        mut self,
        arguments: &[String],
        mut prepared: PreparedCheckedNative,
        placement: NativePlacement<'_>,
        description: &[u8],
    ) -> Result<UnitCompiled, Box<dyn std::error::Error>> {
        let mut source_paths = std::mem::take(&mut self.program.files);
        source_paths.retain(|file| std::path::Path::new(file).is_absolute());
        drop(self.program);
        self.timing.mark("checked_program_released");
        let records = prepared.products.as_ref().map(|records| records.root.as_path());
        let predecessor = records.map(|directory| directory.join(crate::adapter::PREDECESSOR_LOCATOR));
        let library_facades = Arc::new(std::mem::take(&mut prepared.library_facades));
        let mut archive_receipt = None;
        let archive_reuse =
            self.dependencies
                .native_library_reuse
                .take()
                .map(|request| crate::adapter::NativeArchiveReuse {
                    request,
                    prepared: &mut archive_receipt,
                });
        let deferred = prepared.native.compile_at(
            CompilationSession {
                crate_name: &arguments[1],
                output: self.output,
                identity: &self.identity,
                externs: &prepared.externs,
                dependency_search_paths: &prepared.directories,
                rustc_args: &prepared.rustc_args,
                access: &self.access,
                shared_store: prepared.shared_native.as_deref(),
                installed: &prepared.installed_native,
                kind: self.kind,
                archive_reuse,
                overflow_checks: self.overflow_checks,
                library_facades: Arc::clone(&library_facades),
                plan_record_report: prepared.report.as_deref(),
                previous_link_locator: predecessor.as_deref(),
                captured: crate::spans::CapturedSourceInput {
                    directory: self.captured_sources.clone(),
                    texts: std::mem::take(&mut prepared.captured_texts),
                    documentation: Arc::clone(&prepared.native_documentation),
                    ..Default::default()
                },
                project_root: &self.project_root,
                toolchain_root: self.dependencies.anchors.toolchain.as_deref(),
            },
            records,
            placement,
        )?;
        if let Some(reach) = deferred {
            return DeferredTrial {
                output: self.output,
                arguments,
                identity: &self.identity,
                access: &self.access,
                project: &self.project_root,
                source_paths: &source_paths,
                capture: self.captured_sources.as_deref(),
                kind: self.kind,
                overflow_checks: self.overflow_checks,
            }
            .issue(prepared, library_facades, archive_receipt, reach, description);
        }
        publish_companions(
            self.output,
            prepared.tests.as_ref().map(serde_json::to_vec).transpose()?,
            prepared.capabilities.as_ref().map(serde_json::to_vec).transpose()?,
        )?;
        if let Some(receipt) = archive_receipt {
            receipt.write(self.output)?;
        }
        if let Some(publication) = prepared.publication {
            publication.publish(self.output.parent().ok_or("native publication has no directory")?)?;
        }
        if let Some(report) = prepared.count_report
            && let Err(reason) =
                crate::checked_body_counts::publish_provider(&report, &arguments[0], prepared.body_evaluations)
        {
            tracing::warn!(target: "incan::invocation", %reason, "provider body tally unavailable");
        }
        incan_frontend::loaf_index::settle_retained_loaves(true);
        Ok(UnitCompiled::InProcess)
    }
}

/// The already selected source and native output authority a deferred trial carries into its worker.
struct DeferredTrial<'a> {
    output: &'a std::path::Path,
    arguments: &'a [String],
    identity: &'a crate::identity::DriverIdentity,
    access: &'a incan_driver::unit::ToolchainAccess,
    project: &'a std::path::Path,
    source_paths: &'a [String],
    capture: Option<&'a std::path::Path>,
    kind: UnitKind,
    overflow_checks: bool,
}

impl DeferredTrial<'_> {
    /// Issue the positioned receipt and bind it to the reached native macros or detached staging owner.
    fn issue(
        self,
        prepared: PreparedCheckedNative,
        library_facades: Arc<Vec<crate::library_exports::LibraryFacade>>,
        archive_receipt: Option<crate::library_native_reuse::Prepared>,
        reach: crate::native_macro_reach::NativeMacroReach,
        description: &[u8],
    ) -> Result<UnitCompiled, Box<dyn std::error::Error>> {
        let PreparedCheckedNative {
            native,
            report,
            products,
            count_report,
            directories,
            rustc_args,
            shared_native,
            installed_native,
            publication,
            native_documentation,
            staging,
            body_inputs,
            tests,
            capabilities,
            externs,
            body_evaluations,
            ..
        } = prepared;
        let arguments = self.arguments;
        let records = products.as_ref().map(|records| records.root.as_path());
        let roots = native.declarations().2.roots().collect();
        let packet = self.output.with_extension("rustc-handoff");
        let staging = prepare_handoff_directory(self.output, staging)?;
        let linked_archives = crate::foreign::linked_archives(&native.declarations().2.foreign, &rustc_args);
        let macro_receipt = crate::rustc_process::MacroHandoff {
            packet: &packet,
            checked_stage: Some(staging.path()),
            roots,
            source_paths: self.source_paths,
            kind: self.kind,
            externs: &externs,
            directories: &directories,
            installed: &installed_native,
            shared_store: shared_native.as_deref(),
            output: self.output,
            unit: &arguments[1],
            project: self.project,
            captured_sources: self.capture,
            plan_record_report: report.as_deref(),
            plan_record_products: records,
            body_count_report: count_report.as_deref(),
            rustc_args: &rustc_args,
            linked_archives: &linked_archives,
            publication: publication.as_ref(),
        };
        let governed = !reach.macros.is_empty();
        let handoff = PositionedNativeHandoff {
            descriptor: stage_descriptor(staging.path(), description)?,
            arguments: arguments.to_vec(),
            native: native.stage(staging.path())?,
            bodies: body_inputs.stage(staging.path())?,
            // This serialization borrows the selected invocation below until the macro proof settles.
            externs: externs.clone(),
            directories: directories.clone(),
            rustc_args: rustc_args.clone(),
            access: self.access.clone(),
            shared_native: shared_native.clone(),
            installed: installed_native.clone(),
            kind: self.kind,
            overflow_checks: self.overflow_checks,
            facades: Arc::try_unwrap(library_facades).map_err(|_| "native facades still have a live reader")?,
            report: report.clone(),
            products: products.clone(),
            capture: self.capture.map(std::path::Path::to_path_buf),
            native_documentation: Arc::try_unwrap(native_documentation)
                .map_err(|_| "native source documentation still has a live reader")?,
            project_root: self.project.to_path_buf(),
            staging: staging.path().to_owned(),
            governed,
            tests: tests.as_ref().map(serde_json::to_vec).transpose()?,
            capabilities: capabilities.as_ref().map(serde_json::to_vec).transpose()?,
            publication: publication.as_ref(),
            archive_receipt: archive_receipt.as_ref(),
            checked_sources: crate::spans::checked_texts()?,
            body_count: count_report.clone().map(|report| (report, body_evaluations)),
        };
        let bytes = handoff.write(&packet)?;
        let completion = if governed {
            macro_receipt.write(self.identity, &reach, bytes)
        } else {
            super::native_positioned_handoff::publish_detached_staging(&packet, staging.path(), bytes)
        };
        if let Err(error) = completion {
            let _ = std::fs::remove_file(&packet);
            return Err(error);
        }
        let _ = staging.keep();
        if let Some(publication) = publication {
            publication.transfer();
        }
        Ok(UnitCompiled::HandedOff(packet))
    }
}

/// The settled native declaration and runtime inputs needed by a checked trial's publication phase.
struct TrialDeclarations {
    native: CheckedNativeCompilation,
    published_unions: Vec<incan_semantics_core::body_ir::NativeUnionDeclaration>,
    layouts: Arc<RecordedLayouts>,
    loaves: Arc<incan_frontend::loaf_index::LoafIndex>,
    product_dependencies: Option<Arc<PlanDependencies>>,
}

/// Stage the selected library surface while its authored bodies and exact native declarations remain available.
fn stage_trial_publication(
    program: &mut crate::frontend::CheckedProgram,
    output: &std::path::Path,
    project: &std::path::Path,
    publication_surface: Option<LoafSurfaceFragments>,
    declarations: &crate::plan::Plan,
    spool: Option<&SpooledExecutables<std::fs::File>>,
) -> Result<Option<(PreparedSurface, LoafPublicationStage)>, String> {
    publication_surface
        .zip(program.manifest.as_ref())
        .map(|(fragments, manifest)| {
            let directory = output.parent().ok_or("library output has no directory")?;
            let mut stage = LoafPublicationStage::new(directory).map_err(|why| why.to_string())?;
            let authored = program.own..;
            let modules = std::mem::take(&mut program.modules).split_off(program.own);
            let sources = publication_sources(
                &modules,
                &program.files[authored.clone()],
                &program.sources[authored.clone()],
                project,
            );
            let native_exports: std::collections::BTreeMap<_, _> = declarations
                .exports
                .iter()
                .filter_map(|export| Some((export.declaration.as_ref()?, export.name.as_str())))
                .collect();
            let native_export =
                |identity: &incan_semantics_core::CanonicalSymbolId| native_exports.get(identity).copied();
            let surface = stage
                .encode_checked_archive(&manifest.name, |archive| {
                    fragments.encode(
                        manifest,
                        true,
                        native_export,
                        &sources,
                        CompiledSurfaceBodies {
                            modules: &modules,
                            archived: &|body| match spool {
                                Some(spool) => spool.encoded_callable(body),
                                None => Ok(None),
                            },
                        },
                        archive,
                    )
                })
                .map_err(|why| why.to_string())?;
            report_uncovered_declarations(manifest, &surface, &sources);
            Ok::<_, String>((surface, stage))
        })
        .transpose()
}

/// Keep the request's existing checked spool beside the new native declarations and recipes.
fn prepare_handoff_directory(
    output: &std::path::Path,
    staging: Option<tempfile::TempDir>,
) -> Result<tempfile::TempDir, std::io::Error> {
    if let Some(staging) = staging {
        return Ok(staging);
    }
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    tempfile::Builder::new().prefix("checked-unit-").tempdir_in(parent)
}

/// Move authored checked source into rustc's source map, including units without a separately captured directory.
fn native_source_texts(program: &mut crate::frontend::CheckedProgram) -> std::collections::BTreeMap<String, String> {
    let mut captured = checked_program::take_captured_texts(program);
    for (file, source) in program.files.iter().zip(&mut program.sources).skip(program.own) {
        captured.entry(file.clone()).or_insert_with(|| std::mem::take(source));
    }
    captured
}

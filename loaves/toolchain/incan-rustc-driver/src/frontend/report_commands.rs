// Report commands for checked graph products, settled dependency closures, and source interfaces.
// Included by `frontend.rs`.

/// Check a unit through the build's checking, publishing the checked output a build's checking publishes when the
/// dependencies ask for it, and stop before lowering. Returns the check's presentation and the bodies it restored or
/// checked. A library check publishes its checking output when checking ends.
///
/// With `entry`, a module of the unit, the check reports and fails only on diagnostics in the modules that entry
/// reaches. A declared program selection requires main, while a module selection does not. Every module is still
/// checked. A declared program that selected test dependencies still checks authored program source, not generated test
/// case entries. With `document`, the report carries the editor document of the unit's root module.
///
/// A unit with its own Rust crate is checked in the rustc session its build uses, `sysroot`'s, which supplies the
/// crate's signatures and analyzes its bodies too.
pub(crate) fn check_through_build(
    mut unit: UnitDescription,
    mut dependencies: Dependencies,
    sysroot: &Path,
    resident: bool,
    entry: Option<check_observation::CheckSelection>,
    document: bool,
    document_module: Option<PathBuf>,
) -> Result<(incan_driver::check::CheckOutput, incan_driver::check::CheckedBodies), Box<dyn std::error::Error>> {
    let _trace = tracing::trace_span!(target: "incan::invocation", "incan_driver::check_pipeline").entered();
    if dependencies.library {
        unit.kind = UnitKind::Library;
    }
    // A script declaration selects program semantics even when its filename selected the test dependency environment.
    if unit.kind == UnitKind::Test && matches!(&entry, Some(check_observation::CheckSelection::Program(_))) {
        unit.kind = UnitKind::Program;
    }
    let observation = check_observation::CheckObservation::new(entry, document, document_module);
    if let Some(source) = dependencies.mixed_rust.take() {
        return unit_compilation::check_mixed(unit, dependencies, sysroot, resident, source, observation);
    }
    let project_root = unit.project_root.clone();
    let rust = dependencies.rust_facts();
    let checked = check_compilation_source(
        unit,
        rust,
        resident,
        RefusalReceipt(None),
        dependencies.graph_body_records(),
        dependencies.graph_body_output.clone(),
        false,
        None,
        None,
        Some(observation),
    );
    let checked_source = match checked.result {
        Ok(checked_program::CheckedProduct::Check(mut planning)) => {
            if let (Some(pages), Some(output), Some(planning)) = (
                &dependencies.namespace_pages,
                &dependencies.graph_body_output,
                planning.as_mut(),
            ) {
                let written = pages.publish_checked_layouts(planning, &project_root, output)?;
                tracing::debug!(target: "incan::invocation", written, "incan_driver::checked_planning_companions");
            }
            Ok(())
        }
        Ok(checked_program::CheckedProduct::Program(_)) => return Err("a check prepared an executable program".into()),
        Err(failure) => Err(failure),
    };
    checked_report(checked_source, checked.observation.unwrap_or_default())
}

/// The presentation of a finished check and the bodies it restored or checked: what `checked` ended with, held
/// against the entry and editor document its observation was asked for.
fn checked_report(
    checked: Result<(), CheckFailure>,
    observation: check_observation::CheckObservation,
) -> Result<(incan_driver::check::CheckOutput, incan_driver::check::CheckedBodies), Box<dyn std::error::Error>> {
    checked_report_with_native(checked, observation, Vec::new(), None)
}

/// Join the authored native diagnostics to the Incan report once the shared session has ended. The ordinary Rust
/// emitter already printed these diagnostics; only the structured report is extended here.
fn checked_report_with_native(
    checked: Result<(), CheckFailure>,
    mut observation: check_observation::CheckObservation,
    native: Vec<incan_frontend::diagnostics::StableDiagnostic>,
    mut native_failure: Option<String>,
) -> Result<(incan_driver::check::CheckOutput, incan_driver::check::CheckedBodies), Box<dyn std::error::Error>> {
    use incan_driver::check::{CheckOutput, DiagnosticReport};

    let bodies = std::mem::take(&mut observation.bodies);
    let report = match checked {
        Ok(()) => {
            let mut warnings = std::mem::take(&mut observation.warnings);
            observation.retain_reported(&mut warnings);
            if observation.missing_entry {
                return missing_program_entry_check(&mut observation, bodies, warnings, native, native_failure);
            }
            DiagnosticReport::passed(&warnings, bodies)
        }
        Err(CheckFailure::Diagnostics(mut failure)) => {
            observation.retain_reported(&mut failure.diagnostics);
            observation.retain_reported(&mut failure.warnings);
            if failure.diagnostics.is_empty() {
                if observation.missing_entry {
                    return missing_program_entry_check(
                        &mut observation,
                        bodies,
                        failure.warnings,
                        native,
                        native_failure,
                    );
                }
                DiagnosticReport::passed(&failure.warnings, bodies)
            } else {
                DiagnosticReport::refused(*failure, bodies)
            }
        }
        Err(CheckFailure::Refused(message)) if native.is_empty() => {
            return Ok((CheckOutput::refused(message, 1, Vec::new()), bodies));
        }
        Err(CheckFailure::Refused(message)) => {
            native_failure.get_or_insert(message);
            DiagnosticReport::passed(&observation.warnings, bodies)
        }
    };
    let report = report
        .with_native_diagnostics(native, native_failure)
        .with_editor_document(observation.editor_document.take());
    let output = report.presentation(Vec::new())?;
    Ok((output, report.into_bodies()))
}

/// Report a missing declared entry through the ordinary diagnostic envelope, preserving the build's human wording.
/// The absent function has no source span; the selected module owns the diagnostic at its start.
fn missing_program_entry_check(
    observation: &mut check_observation::CheckObservation,
    bodies: incan_driver::check::CheckedBodies,
    warnings: Vec<incan_driver::diagnostics::CliDiagnostic>,
    native: Vec<incan_frontend::diagnostics::StableDiagnostic>,
    native_failure: Option<String>,
) -> Result<(incan_driver::check::CheckOutput, incan_driver::check::CheckedBodies), Box<dyn std::error::Error>> {
    use incan_driver::check::DiagnosticReport;
    use incan_frontend::diagnostics::{CompileError, DiagnosticPhase};

    let message = MissingProgramEntry.to_string();
    let mut failure = CliDiagnosticFailure::single(
        observation
            .selected_path()
            .ok_or("missing entry refusal has no selected source")?
            .to_string_lossy(),
        "",
        CompileError::new(message.clone(), Default::default()),
        DiagnosticPhase::Typecheck,
    );
    failure.warnings = warnings;
    let report = DiagnosticReport::refused(failure, bodies)
        .with_native_diagnostics(native, native_failure)
        .with_editor_document(observation.editor_document.take());
    let mut output = report.presentation(Vec::new())?;
    output.human_message = Some(message);
    Ok((output, report.into_bodies()))
}

/// Print the unit's settled dependency closure. Checking and planning run exactly as for compilation, so the report
/// names the closure a build of the same description links; nothing is generated or published.
pub fn dependency_report(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [unit_path, sysroot, options @ ..] = arguments else {
        return Err("usage: --dependencies UNIT SYSROOT [--library]".into());
    };
    crate::identity::verify(Path::new(sysroot))?;
    let mut unit = UnitDescription::read(Path::new(unit_path)).map_err(|error| error.message)?;
    let _linked_crates = unit.enter_linked_crates();
    let dependencies = dependencies(&unit, options)?;
    if dependencies.library {
        unit.kind = UnitKind::Library;
    }
    let (kind, source, project_root) = (unit.kind, unit.source.clone(), unit.project_root.clone());
    let overflow_checks = unit.profile != "release";
    let rust = dependencies.rust_facts();
    let receipt = RefusalReceipt(None);
    let loaves = unit.loaves.clone();
    let mut program = check_compilation_source(
        unit,
        rust,
        false,
        receipt.clone(),
        dependencies.graph_body_records(),
        dependencies.graph_body_output,
        dependencies.collect_codegraph,
        None,
        None,
        None,
    )
    .result?
    .into_program()?;
    let linked_static_exports = prepare_native_executable_surface(&program)?
        .map_or_else(Arc::default, |surface| Arc::new(surface.fragments.linked_statics));
    let plan = lower_compilation_plan(
        &mut program,
        kind,
        overflow_checks,
        &source,
        &receipt,
        &loaves,
        &mut Vec::new(),
        &linked_static_exports,
        None,
        Arc::default(),
        None,
        &mut PlanAdmissions::default(),
        &dependencies.graph_body_records,
        &dependencies.externs,
        &mut crate::rust_caller_open::OpenCallables::default(),
    )?;
    let native_runtime = native_runtime_operations(&plan, &program.dependencies.origins);
    // The dependency inspection's roots come from checked source and final planning, independently of the
    // storage reads of the measured build. Preserve canonical identities (including overloads) for replay.
    if tracing::enabled!(target: "incan::invocation", tracing::Level::TRACE) {
        let mut roots = 0usize;
        for identity in program
            .dependencies
            .requested
            .difference(&program.dependencies.checked_local)
        {
            let SymbolOrigin::Package { library, .. } = &identity.origin else {
                continue;
            };
            let runtime = match program.dependencies.origins.get(identity) {
                Some(RootOrigin::Runtime { path, .. }) => path.as_str(),
                _ => "",
            };
            tracing::trace!(
                target: "incan::invocation", phase = "dependency_root", source = %source.display(), loaf = %library,
                identity = %incan_semantics_core::encode_checked_declaration_identity(identity), runtime,
            );
            roots += 1;
        }
        tracing::trace!(target: "incan::invocation", phase = "dependency_roots_complete", source = %source.display(), roots);
    }
    // A runtime operation's site is shown with its column in characters, read from its file's checked text.
    let sources = program
        .files
        .iter()
        .cloned()
        .zip(program.sources.iter().map(String::as_str))
        .collect();
    print!(
        "{}",
        crate::dependency_report::render(
            &program.dependencies.package,
            kind,
            &program.reached_loaves,
            &program.dependencies.origins,
            &native_runtime,
            &project_root,
            &sources,
        )
    );
    Ok(())
}

/// The runtime functions a plan calls natively, each with the earliest site that calls it. A runtime operation that
/// entered a runtime declaration is already a reached root; the Rust runtime publishes none, so its calls appear here.
fn native_runtime_operations(
    plan: &crate::plan::Plan,
    origins: &BTreeMap<CanonicalSymbolId, RootOrigin>,
) -> BTreeMap<String, RootOrigin> {
    let entered: BTreeSet<&str> = origins
        .values()
        .filter_map(|origin| match origin {
            RootOrigin::Runtime { path, .. } => Some(path.as_str()),
            _ => None,
        })
        .collect();
    let mut sites: BTreeMap<&str, (String, i64, i64)> = BTreeMap::new();
    for external in &plan.externals {
        let path = external.path.as_str();
        if !path.starts_with("incan_native_runtime::") || entered.contains(path) {
            continue;
        }
        let site = (external.span.file.to_string(), external.span.line, external.span.column);
        match sites.get_mut(path) {
            Some(kept) if site < *kept => *kept = site,
            Some(_) => {}
            None => {
                sites.insert(path, site);
            }
        }
    }
    sites
        .into_iter()
        .map(|(path, (file, line, column))| {
            let origin = RootOrigin::Runtime {
                path: path.to_owned(),
                file,
                line,
                column,
            };
            (path.to_owned(), origin)
        })
        .collect()
}

/// The names of the packages the checked declaration closure reaches.
fn reached_names(program: &CheckedProgram) -> BTreeSet<String> {
    program.reached_loaves.keys().cloned().collect()
}

/// Publish checked declarations and governed bodies before a library's native artifact exists. This uses the same
/// source-to-Body-IR pass and publication as compilation, but provides no compiled callable or native layout. It
/// breaks source dependency cycles such as the runtime's standard trait bounds without importing a prior runtime.
/// Consumers that require the provider's compiled crate still refuse until ordinary compilation supplies it.
/// An explicit checked metadata request writes the declaration and graph report before Body IR or native preparation.
pub fn source_interface(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    crate::native_timing::observe_frontend(false);
    let [unit_path, sysroot, directory, options @ ..] = arguments else {
        return Err(
            "usage: --source-interface UNIT SYSROOT DIRECTORY [--checked-metadata] [--toolchain-root DIR] [--bakery-root DIR]".into(),
        );
    };
    let unit_path = Path::new(unit_path);
    let directory = Path::new(directory);
    let (checked_metadata, options) = match options {
        [flag, rest @ ..] if flag == "--checked-metadata" => (true, rest),
        _ => (false, options),
    };

    // ---- Checking inputs without an existing native publication ----
    crate::identity::verify(Path::new(sysroot))?;
    let unit = UnitDescription::read(unit_path).map_err(|error| error.message)?;
    let _linked_crates = unit.enter_linked_crates();
    if unit.kind != UnitKind::Library {
        return Err("a source interface requires a library unit".into());
    }
    let library = directory.join(format!("lib{}.rlib", unit.native_crate));
    if library.exists() {
        return Err("a source interface cannot replace a compiled library's publication".into());
    }
    let dependencies = dependencies(&unit, options)?;
    let rust = dependencies.rust_facts();
    if checked_metadata {
        let inspection = dependencies.inspection;
        let report = incan_frontend::compiler_stack::run_on_compiler_stack(move || {
            checked_program::checked_source_metadata(&unit, &rust, inspection)
        })?;
        return write_checked_source_interface(directory, report);
    }
    let loaf_links = unit.loaves.iter().map(|loaf| loaf.native_crate.clone()).collect();
    let mut closure = LoafNativeClosure {
        externs: dependencies.externs,
        search: unit.own_search.clone(),
        macro_externs: Vec::new(),
    };

    // ---- Checked source and governed publication ----
    let program = incan_frontend::compiler_stack::run_on_compiler_stack(move || {
        checked_modules(
            &unit,
            &rust,
            false,
            &RefusalReceipt(None),
            dependencies.graph_body_records,
            None,
            true,
            dependencies.inspection,
        )
    })?;
    let manifest = program
        .manifest
        .ok_or("a checked source interface requires a library manifest")?;
    closure.macro_externs = macro_externs(&manifest, &closure.externs, &loaf_links);
    std::fs::create_dir_all(directory)?;
    write_loaf(
        directory,
        manifest,
        &program.modules[program.own..],
        &closure,
        &dependencies.anchors,
        program.graph.as_deref(),
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

/// Print the established public metadata JSON view from an already published typed checked interface.
/// No source is checked and no private metadata sidecar is written by this report.
pub fn source_metadata_report(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;

    let [manifest] = arguments else {
        return Err("usage: --source-metadata-report MANIFEST".into());
    };
    let report = incan_frontend::library_manifest::compiler_records::source_metadata_report(Path::new(manifest))?;
    std::io::stdout().lock().write_all(&report)?;
    Ok(())
}

/// Write the checked graph and declared library records, with the manifest as the last publication.
fn write_checked_source_interface(
    directory: &Path,
    report: checked_program::CheckedSourceMetadata,
) -> Result<(), Box<dyn std::error::Error>> {
    let stem = incan_loaf_names::artifact_stem(&report.manifest.name);
    std::fs::create_dir_all(directory)?;
    std::fs::write(directory.join(format!("{stem}.incngraph")), report.graph)?;
    report
        .manifest
        .write_checked_interface(&directory.join(format!("{stem}.incnlib")))?;
    Ok(())
}

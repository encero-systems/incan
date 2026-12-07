// Report commands for checked graph products, settled dependency closures, and source interfaces.
// Included by `frontend.rs`.

/// Publish the ordinary program checker's products without planning or compiling the executable again.
pub(crate) fn publish_checked_program(
    unit: UnitDescription,
    dependencies: Dependencies,
    sysroot: &Path,
    resident: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    if unit.kind != UnitKind::Program || dependencies.library {
        return Err("checked graph output requires a program unit".into());
    }
    let _trace = tracing::trace_span!(target: "incan::invocation", "incan_driver::check_pipeline").entered();
    let rust = dependencies.rust_facts(&unit, sysroot);
    let mut program = check_compilation_source(
        unit,
        rust,
        resident,
        RefusalReceipt(None),
        dependencies.graph_body_records(),
        dependencies.graph_body_output,
        false,
    )?;
    checked_program::return_retained_namespaces(&mut program, &dependencies.graph_body_records);
    dependencies.graph_body_records.settle_namespace_retention();
    Ok(())
}

/// Print the unit's settled dependency closure. Checking and planning run exactly as for compilation, so the report
/// names the closure a build of the same description links; nothing is generated or published.
pub fn dependency_report(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [unit_path, sysroot, options @ ..] = arguments else {
        return Err("usage: --dependencies UNIT SYSROOT [--library]".into());
    };
    crate::identity::verify(Path::new(sysroot))?;
    let mut unit = UnitDescription::read(Path::new(unit_path)).map_err(|error| error.message)?;
    let dependencies = dependencies(&unit, options)?;
    if dependencies.library {
        unit.kind = UnitKind::Library;
    }
    let (kind, source, project_root) = (unit.kind, unit.source.clone(), unit.project_root.clone());
    let overflow_checks = unit.profile != "release";
    let rust = dependencies.rust_facts(&unit, Path::new(sysroot));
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
    )?;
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
        &mut RuntimePlanRecords::default(),
        &mut PlanAdmissions::default(),
        &dependencies.graph_body_records,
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
                identity = %incan_semantics_core::encode_incan_symbol_identity(identity), runtime,
            );
            roots += 1;
        }
        tracing::trace!(target: "incan::invocation", phase = "dependency_roots_complete", source = %source.display(), roots);
    }
    print!(
        "{}",
        crate::dependency_report::render(
            &program.dependencies.package,
            kind,
            &program.reached_loaves,
            &program.dependencies.origins,
            &native_runtime,
            &project_root,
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
    if let [flag, finalization @ ..] = options
        && flag == "--finalize-checked-metadata"
    {
        let [export_digest, payload] = finalization else {
            return Err("--finalize-checked-metadata requires EXPORT_DIGEST PAYLOAD".into());
        };
        return finalize_checked_source_interface(unit_path, directory, export_digest, Path::new(payload));
    }
    let (checked_metadata, export_digest, options) = match options {
        [flag, claim, digest, rest @ ..] if flag == "--checked-metadata" && claim == "--export-digest" => {
            (true, Some(digest.as_str()), rest)
        }
        [flag, rest @ ..] if flag == "--checked-metadata" => (true, None, rest),
        _ => (false, None, options),
    };

    // ---- Checking inputs without an existing native publication ----
    crate::identity::verify(Path::new(sysroot))?;
    let (unit, export) = if let Some(digest) = export_digest {
        let described = std::fs::read(unit_path)?;
        let unit = UnitDescription::parse(&described, unit_path).map_err(|error| error.message)?;
        let export = CheckedVocabularyOrigin::from_description(&unit, &described, digest)?;
        (unit, Some(export))
    } else {
        (UnitDescription::read(unit_path).map_err(|error| error.message)?, None)
    };
    if unit.kind != UnitKind::Library {
        return Err("a source interface requires a library unit".into());
    }
    let library = directory.join(format!("lib{}.rlib", native_crate_name(&unit.package)));
    if library.exists() {
        return Err("a source interface cannot replace a compiled library's publication".into());
    }
    let dependencies = dependencies(&unit, options)?;
    let rust = dependencies.rust_facts(&unit, Path::new(sysroot));
    if checked_metadata {
        let inspection = dependencies.inspection;
        let report = incan_frontend::compiler_stack::run_on_compiler_stack(move || {
            checked_program::checked_source_metadata(&unit, &rust, inspection)
        })?;
        return write_checked_source_interface(directory, report, export);
    }
    let loaf_links = unit.loaves.iter().map(|loaf| native_crate_name(&loaf.name)).collect();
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

/// Write the checked report under its normal metadata names, with the manifest as the last publication.
fn write_checked_source_interface(
    directory: &Path,
    report: checked_program::CheckedSourceMetadata,
    export: Option<CheckedVocabularyOrigin>,
) -> Result<(), Box<dyn std::error::Error>> {
    let stem = incan_loaf_names::artifact_stem(&report.manifest.name);
    let manifest = report.manifest.to_json_string()?;
    let vocabulary = if let Some(origin) = export {
        if report.manifest.name != origin.provider || report.manifest.vocab.is_some() {
            return Err("checked vocabulary report does not match the source-only provider manifest".into());
        }
        serde_json::to_vec(&CheckedVocabularyExport {
            origin,
            manifest_sha256: hex::encode(Sha256::digest(manifest.as_bytes())),
            registration: report.vocabulary,
        })?
    } else {
        serde_json::to_vec(&report.vocabulary)?
    };
    std::fs::create_dir_all(directory)?;
    std::fs::write(directory.join("checked-vocabulary.json"), vocabulary)?;
    std::fs::write(directory.join(format!("{stem}.incngraph")), report.graph)?;
    std::fs::write(directory.join(format!("{stem}.incnlib")), manifest)?;
    Ok(())
}

/// Bind the source report to the selected provider and to the exact unit bytes that checked it.
#[derive(serde::Deserialize, serde::Serialize)]
struct CheckedVocabularyOrigin {
    entry: String,
    provider: String,
    export_digest: String,
    unit_sha256: String,
}

impl CheckedVocabularyOrigin {
    /// Capture the strict dependency claim before checked-source analysis consumes its unit.
    fn from_description(unit: &UnitDescription, bytes: &[u8], digest: &str) -> Result<Self, String> {
        if unit.vocab.is_some() || unit.vocabulary {
            return Err("a checked vocabulary export cannot use a native registration".into());
        }
        let entry = unit
            .vocab_entry
            .as_deref()
            .and_then(Path::to_str)
            .ok_or("a checked vocabulary export requires its canonical entry")?;
        if !incan_worker_host_native::valid_digest(digest) {
            return Err("checked vocabulary export digest must be a lowercase SHA-256 digest".into());
        }
        Ok(Self {
            entry: entry.to_owned(),
            provider: unit.package.clone(),
            export_digest: digest.to_owned(),
            unit_sha256: hex::encode(Sha256::digest(bytes)),
        })
    }
}

/// A private checked report and the pre-projection manifest it is allowed to complete.
#[derive(serde::Deserialize, serde::Serialize)]
struct CheckedVocabularyExport<Registration> {
    origin: CheckedVocabularyOrigin,
    manifest_sha256: String,
    registration: Registration,
}

/// The authored projection and the exact checked report bytes it consumed.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckedVocabularyProjection {
    report_sha256: String,
    metadata: serde_json::Value,
}

/// Validate and attach one authored parser payload to the matched private manifest before Oven seals it.
fn finalize_checked_source_interface(
    unit: &Path,
    directory: &Path,
    export_digest: &str,
    payload: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let projection: CheckedVocabularyProjection = serde_json::from_slice(&std::fs::read(payload)?)?;
    let report = std::fs::read(directory.join("checked-vocabulary.json"))?;
    if hex::encode(Sha256::digest(&report)) != projection.report_sha256 {
        return Err("checked vocabulary projection belongs to a different source report".into());
    }
    let report: CheckedVocabularyExport<Option<serde::de::IgnoredAny>> = serde_json::from_slice(&report)?;
    let origin = report.origin;
    if origin.export_digest != export_digest || origin.unit_sha256 != hex::encode(Sha256::digest(std::fs::read(unit)?))
    {
        return Err("checked vocabulary report belongs to a different export".into());
    }
    if report.registration.is_none() {
        return Err("checked vocabulary report has no eligible registration".into());
    }
    let library = directory.join(format!("lib{}.rlib", native_crate_name(&origin.provider)));
    if library.exists() {
        return Err("a source interface cannot replace a compiled library's publication".into());
    }
    let stem = incan_loaf_names::artifact_stem(&origin.provider);
    let path = directory.join(format!("{stem}.incnlib"));
    let content = std::fs::read_to_string(&path)?;
    if hex::encode(Sha256::digest(content.as_bytes())) != report.manifest_sha256 {
        return Err("checked vocabulary report belongs to a different private manifest".into());
    }
    let mut manifest = LibraryManifest::from_json_str(&content)?;
    if manifest.name != origin.provider || manifest.vocab.is_some() {
        return Err("checked vocabulary report does not match the source-only provider manifest".into());
    }
    manifest.vocab = Some(
        incan_driver::loaf_publication::checked_source_vocab_exports(
            origin.entry,
            origin.provider,
            origin.export_digest,
            projection.metadata,
        )
        .map_err(|error| error.message)?,
    );
    let content = manifest.to_json_string()?;
    let mut pending = tempfile::NamedTempFile::new_in(directory)?;
    std::io::Write::write_all(pending.as_file_mut(), content.as_bytes())?;
    pending.persist(path)?;
    Ok(())
}

//! Module collection: from an entrypoint to the ordered set of parsed modules a command compiles, with the import
//! graph that fixes their order.
//!
//! Collection reads the program's own source files only; every other module it imports belongs to a compiled Loaf.
//! Dependencies are sorted before dependents so typechecking sees imported types resolved.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use incan_lang::lang::conventions::{ENTRYPOINT_NAME, RESERVED_COMPILER_NAME_PREFIX};
use incan_lang::lang::standard_packages::StandardPackageNamespacePolicy;
use incan_lang::lang::stdlib;

use crate::diagnostics::{CliDiagnosticFailure, render_module_warnings};
use crate::error::CliResult;
use crate::session::CompilationSession;
use crate::sources::{read_captured_source, read_source_for_diagnostics};
use crate::unit::UnitKind;
use incan_frontend::ast::{Declaration, ImportKind, ImportPath, Program};
use incan_frontend::module::{
    MissingSourceModule, SourceModuleImportResolution, SourceModuleRef, canonicalize_source_module_segments,
    logical_module_segments_from_file, logical_source_import_candidates, resolve_program_source_imports,
    resolve_source_module_import_from_source_file, resolve_standard_source_module, self_import_diagnostic_message,
};
use incan_frontend::parsed_module::ParsedModule;
use incan_frontend::{diagnostics, typechecker};

mod library_seeds;

pub use library_seeds::library_source_seeds;

/// Collect one source graph through an already-resolved compilation session, preserving the entry's logical module
/// identity (see [`entry_module_segments`]).
pub fn collect_modules_detailed_with_session(
    path: PathBuf,
    session: &CompilationSession,
) -> Result<Vec<ParsedModule>, CliDiagnosticFailure> {
    let _invocation =
        tracing::trace_span!(target: "incan::invocation", "incan_driver::collect_modules", input = %path.display())
            .entered();
    let path_segments = entry_module_segments(session, &path);
    collect_modules_detailed_with_session_at_path(path, session, path_segments)
}

/// The logical module identity of a command's entry file.
///
/// The entry and its neighbors outside the source root have their own internal namespace. Use the same
/// project-relative directories for both so sibling imports retain their scope, and keep `crate` paths in the source
/// root's namespace even when the entry and the imported module have the same filename.
pub fn entry_module_segments(session: &CompilationSession, path: &Path) -> Vec<String> {
    logical_module_segments_from_file(&session.source_root, path)
        .unwrap_or_else(|| alternate_module_segments(session, path, &[ENTRYPOINT_NAME.to_string()]))
}

/// Name a file with no source-root module path, retaining its directory within the project where available.
fn alternate_module_segments(session: &CompilationSession, path: &Path, fallback: &[String]) -> Vec<String> {
    let segments = logical_module_segments_from_file(&session.unit().project_root, path)
        .or_else(|| {
            path.parent()
                .and_then(|directory| logical_module_segments_from_file(directory, path))
        })
        .filter(|segments| !segments.is_empty());
    let mut qualified = vec![RESERVED_COMPILER_NAME_PREFIX.to_string()];
    qualified.extend_from_slice(segments.as_deref().unwrap_or(fallback));
    qualified
}

/// Collect one source graph while preserving the caller-proven logical identity of its entry module.
///
/// Directory-wide tooling may analyze every source file as a temporary graph root. Such a file still owns its
/// source-root-relative module identity; treating each temporary root as `main` would mint different canonical
/// identities depending on traversal order.
pub fn collect_modules_detailed_with_session_at_path(
    path: PathBuf,
    session: &CompilationSession,
    path_segments: Vec<String>,
) -> Result<Vec<ParsedModule>, CliDiagnosticFailure> {
    collect_document_modules(path, session, path_segments, &HashMap::new())
}

/// Collect an editor document's source graph: the document under its source-root-relative identity, with every
/// module that has an unsaved buffer in `open_sources` read from that buffer instead of its file.
pub fn collect_document_modules(
    path: PathBuf,
    session: &CompilationSession,
    path_segments: Vec<String>,
    open_sources: &HashMap<PathBuf, String>,
) -> Result<Vec<ParsedModule>, CliDiagnosticFailure> {
    let module_name = path_segments.join("_");
    collect_modules_detailed_from_seeds(
        path.clone(),
        session,
        vec![(path.to_string_lossy().to_string(), module_name, path_segments)],
        open_sources,
        &mut SourceGraphReads::default(),
    )
}

/// The files one source graph's collection read and the paths its import resolution looked for and found absent.
///
/// Together they are everything the collection depends on: the same file contents and the same absent paths collect
/// the same graph, so a build's identity may cover them instead of every file under the source root.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SourceGraphReads {
    /// Each source file read, in reading order.
    pub read: Vec<PathBuf>,
    /// Each absent path an import looked for, in lookup order; repeated lookups are kept once.
    pub absent: Vec<PathBuf>,
    /// What each file read contributed to the collection, in reading order.
    pub surfaces: Vec<SourceFileSurface>,
}

/// What one source file contributes to its graph's collection: the module file each of its imports resolves to, in
/// import order, and every path those lookups probed and found absent, in lookup order. Another generation of the file
/// with the same surface (and the same Rust crate requests) collects the same graph, so a graph whose edited files kept
/// their surfaces need not be collected again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFileSurface {
    /// The file, as the collection named it.
    pub path: PathBuf,
    /// The module file each of its imports resolves to, in import order.
    pub modules: Vec<PathBuf>,
    /// Each absent path its imports' lookups probed, in lookup order.
    pub absent: Vec<PathBuf>,
}

/// Collect a command entry's source graph with what it reads and probes, keeping those when collection refuses: a
/// refusal is as much a function of those inputs as a graph is, so creating a missing module must reach it. The
/// collected modules are the ones [`collect_modules_detailed_with_session`] collects for the same entry.
pub fn collect_source_graph_reads(
    path: PathBuf,
    session: &CompilationSession,
) -> (SourceGraphReads, Result<Vec<ParsedModule>, CliDiagnosticFailure>) {
    let path_segments = entry_module_segments(session, &path);
    let module_name = path_segments.join("_");
    let mut reads = SourceGraphReads::default();
    let collected = collect_modules_detailed_from_seeds(
        path.clone(),
        session,
        vec![(path.to_string_lossy().to_string(), module_name, path_segments)],
        &HashMap::new(),
        &mut reads,
    );
    (reads, collected)
}

/// Collect one source file of a graph as that graph's collection would now: its surface and its parsed module. A file
/// the collection would refuse (it cannot be read or parsed, it imports itself, or an import names no module) is
/// refused here the same way.
pub fn source_file_surface(
    path: PathBuf,
    session: &CompilationSession,
) -> Result<(SourceFileSurface, ParsedModule), CliDiagnosticFailure> {
    let path_segments = entry_module_segments(session, &path);
    let module_name = path_segments.join("_");
    let file_path = path.to_string_lossy().to_string();
    let base_dir = path.parent().unwrap_or(Path::new("."));
    let collected = collect_file(
        &file_path,
        module_name,
        path_segments,
        session,
        base_dir,
        &HashMap::new(),
        &mut SourceGraphReads::default(),
    )?;
    Ok((collected.surface, collected.module))
}

/// Collect every authored source module for library publication, including modules not imported by `src/lib.incn`.
pub fn collect_library_modules_detailed_with_session(
    path: PathBuf,
    session: &CompilationSession,
) -> Result<Vec<ParsedModule>, CliDiagnosticFailure> {
    collect_library_modules_detailed_with_vocabulary_source(path, session, None)
}

/// Collect the library through the same source graph, including a selected vocabulary registration if supplied.
///
/// Source inspection can include the declared vocabulary entry in its API report.
pub fn collect_library_modules_detailed_with_vocabulary_source(
    path: PathBuf,
    session: &CompilationSession,
    selected_vocabulary_source: Option<&Path>,
) -> Result<Vec<ParsedModule>, CliDiagnosticFailure> {
    let seeds = library_source_seeds(&path, session, selected_vocabulary_source).map_err(CliDiagnosticFailure::from)?;
    let entry_path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let seeds = seeds
        .into_iter()
        .map(|(source_file, module_name, path_segments)| {
            (source_file.to_string_lossy().to_string(), module_name, path_segments)
        })
        .collect();
    let mut modules = collect_modules_detailed_from_seeds(
        path.clone(),
        session,
        seeds,
        &HashMap::new(),
        &mut SourceGraphReads::default(),
    )?;
    if let Some(entry_index) = modules.iter().position(|module| {
        module
            .file_path
            .canonicalize()
            .unwrap_or_else(|_| module.file_path.clone())
            == entry_path
    }) {
        let entry = modules.remove(entry_index);
        modules.push(entry);
    }
    Ok(modules)
}

/// Return whether a root `main.incn` or `lib.incn` is the package entrypoint not selected by this build.
fn is_unselected_package_entrypoint(source_root: &Path, source_file: &Path, selected_entrypoint: &Path) -> bool {
    let canonical_source_root = source_root.canonicalize().unwrap_or_else(|_| source_root.to_path_buf());
    let canonical_source_file = source_file.canonicalize().unwrap_or_else(|_| source_file.to_path_buf());
    if canonical_source_file == selected_entrypoint || canonical_source_file.parent() != Some(&canonical_source_root) {
        return false;
    }
    canonical_source_file
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| matches!(stem, "lib" | "main"))
}

/// Key one source file by identity rather than by the spelling used to reach it.
///
/// Module collection dedupes visited files, records dependency edges, and correlates the topological sort by a
/// string key. The resolver already supplies the physical key for each resolved import. Explicit seeds need the
/// same observation so a cycle that returns to the target of a symlinked entry still reaches the entry once (#1557).
///
/// A path that cannot be canonicalized keeps its spelling, which is the only identity it has; the file is read next
/// and reports the real failure. A module's [`ParsedModule::file_path`] keeps the spelling it was reached by, so
/// callers that located the entry themselves can still find it by the path they passed in. The test runner's
/// collector keys its edges with this function, which uses the same physical observation as module collection.
pub(crate) fn source_identity_key(path: &str) -> String {
    canonical_source_identity(path).unwrap_or_else(|| path.to_owned())
}

#[cfg(test)]
thread_local! {
    /// Exact physical observations by this test thread, independent of tracing's process-wide callsite interest.
    static SOURCE_IDENTITY_QUERIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Make one physical observation. Callers can preserve the authored spelling when no canonical path is available.
fn canonical_source_identity(path: &str) -> Option<String> {
    #[cfg(test)]
    SOURCE_IDENTITY_QUERIES.with(|queries| queries.set(queries.get() + 1));
    let _invocation =
        tracing::trace_span!(target: "incan::invocation", "incan_driver::source_identity_key", input = path).entered();
    fs::canonicalize(path)
        .ok()
        .map(|canonical| canonical.to_string_lossy().into_owned())
}

/// Reuse an observed import target or record the physical identity of an explicit seed.
fn observe_source_identity(path: &str, observed: &mut HashMap<String, String>) -> (String, bool) {
    if let Some(identity) = observed.get(path) {
        return (identity.clone(), true);
    }
    let Some(identity) = canonical_source_identity(path) else {
        return (path.to_owned(), false);
    };
    observed.insert(path.to_owned(), identity.clone());
    (identity, false)
}

/// Collect one source graph from explicit seed modules through an already-resolved compilation session.
///
/// Seeds are `(file path, module name, module segments)` triples. Each file is parsed once, its imports are resolved
/// into further seeds, and the resulting edges drive a topological sort so a module is always parsed before the
/// modules that depend on it. A `std.*` import is another Loaf's module, except one of a standard package's own
/// roots, which names its physical source module. A file with an entry in `open_sources` is read from it.
fn collect_modules_detailed_from_seeds(
    path: PathBuf,
    session: &CompilationSession,
    mut to_process: Vec<(String, String, Vec<String>)>,
    open_sources: &HashMap<PathBuf, String>,
    reads: &mut SourceGraphReads,
) -> Result<Vec<ParsedModule>, CliDiagnosticFailure> {
    let base_dir = path.parent().unwrap_or(Path::new("."));
    let mut modules = Vec::new();
    let mut observed_identities = HashMap::new();
    // Each admitted identity keeps its module's discovery position for ordering.
    let mut id_by_key = HashMap::new();
    let mut dependency_edges: HashMap<String, HashSet<String>> = HashMap::new();
    while let Some((file_path, module_name, path_segments)) = to_process.pop() {
        let (file_key, observed_import) = observe_source_identity(&file_path, &mut observed_identities);
        let std::collections::hash_map::Entry::Vacant(discovery) = id_by_key.entry(file_key.clone()) else {
            continue;
        };
        discovery.insert(modules.len());
        let physical_import_path = (observed_import && file_key != file_path).then(|| PathBuf::from(&file_key));
        let dependencies = dependency_edges.entry(file_key).or_default();

        reads.read.push(PathBuf::from(&file_path));
        let mut collected = collect_file(
            &file_path,
            module_name,
            path_segments,
            session,
            base_dir,
            open_sources,
            reads,
        )?;
        collected.module.physical_import_path = physical_import_path;
        for (resolved, dep_segments) in collected.seeds {
            let dep_path = resolved.file_path.to_string_lossy().into_owned();
            let dep_key = observed_identities
                .entry(dep_path.clone())
                .or_insert_with(|| resolved.physical_path.to_string_lossy().into_owned());
            if !id_by_key.contains_key(dep_key) {
                to_process.push((dep_path, dep_segments.join("_"), dep_segments));
            }
            dependencies.insert(dep_key.clone());
        }
        reads.surfaces.push(collected.surface);
        modules.push(collected.module);
    }

    Ok(order_source_modules(modules, &dependency_edges, &id_by_key))
}

/// One source file as module collection reads it: its parsed module, the collection seed of each module its imports
/// resolve to (in import order) and its surface.
struct CollectedFile {
    module: ParsedModule,
    seeds: Vec<(SourceModuleRef, Vec<String>)>,
    surface: SourceFileSurface,
}

/// One source file's text: the editor's open buffer, else the unit's captured source, else the file on disk. A unit
/// with captured sources records which origin each file came from.
fn collected_source(
    file_path: &str,
    session: &CompilationSession,
    open_sources: &HashMap<PathBuf, String>,
) -> Result<String, CliDiagnosticFailure> {
    let (source, from_capture) = match open_sources.get(Path::new(&file_path)) {
        Some(source) => (source.clone(), false),
        None => {
            let captured = session
                .unit()
                .captured_sources
                .as_deref()
                .map(|directory| read_captured_source(directory, file_path))
                .transpose()?
                .flatten();
            match captured {
                Some(source) => (source, true),
                None => (read_source_for_diagnostics(file_path)?, false),
            }
        }
    };
    if session.unit().captured_sources.is_some() {
        session.record_source_origin(file_path, from_capture)?;
    }
    Ok(source)
}

/// Read, parse and project one source file, respell its project-library imports and resolve each import, adding every
/// absent path a lookup probed to `reads` once. A file that cannot be read or parsed, a self-import and an import of a
/// module no file defines are refused.
fn collect_file(
    file_path: &str,
    module_name: String,
    path_segments: Vec<String>,
    session: &CompilationSession,
    base_dir: &Path,
    open_sources: &HashMap<PathBuf, String>,
    reads: &mut SourceGraphReads,
) -> Result<CollectedFile, CliDiagnosticFailure> {
    let source = collected_source(file_path, session, open_sources)?;
    let file_path_obj = Path::new(&file_path);
    let mut native_trivia = Vec::new();
    let trivia = (session.unit().kind == UnitKind::Library).then_some(&mut native_trivia);
    let (mut ast, gated_exports) = match session
        .parse_source_with_trivia(file_path_obj, &source, true, trivia)
        .and_then(|unprojected| {
            let gated = incan_frontend::library_exports::gated_public_exports(&unprojected, &path_segments);
            session.project_parsed_program(unprojected).map(|ast| (ast, gated))
        }) {
        Ok((a, gated)) => {
            // Surface non-fatal parser warnings immediately, so they reach the user whichever command ran. They
            // are collected for machine-readable reports later, off the retained AST, by the typecheck pass.
            render_module_warnings(&file_path, &source, &a.warnings);
            (a, gated)
        }
        Err(errs) => {
            return Err(CliDiagnosticFailure::from_errors(
                file_path,
                source,
                errs,
                diagnostics::DiagnosticPhase::Parse,
            ));
        }
    };

    let current_base = file_path_obj.parent().unwrap_or(base_dir);
    respell_project_library_imports(&mut ast, current_base, session);
    let mut surface = SourceFileSurface {
        path: PathBuf::from(file_path),
        modules: Vec::new(),
        absent: Vec::new(),
    };
    let mut seeds = Vec::new();
    let mut missing_modules = Vec::new();
    let import_reads =
        tracing::trace_span!(target: "incan::invocation", "incan_driver::collect_file_imports").entered();
    let import_root = source_import_root(session, file_path_obj);
    for mut resolved in resolve_program_source_imports(&ast, current_base, Some(import_root)) {
        let span = resolved.span;
        if let SourceModuleImportResolution::Stdlib { module_path } = &resolved.resolution
            && let Some(module_ref) = own_standard_module(session, module_path, &mut resolved.probed)
        {
            resolved.resolution = SourceModuleImportResolution::Local(module_ref);
        }
        for absent in resolved.probed {
            if !reads.absent.contains(&absent) {
                reads.absent.push(absent.clone());
            }
            surface.absent.push(absent);
        }
        let module_ref = match resolved.resolution {
            SourceModuleImportResolution::Local(module_ref) => module_ref,
            SourceModuleImportResolution::SelfImport {
                module_ref,
                import_path,
                can_use_root_import,
            } => {
                return Err(CliDiagnosticFailure::single(
                    file_path,
                    source,
                    diagnostics::CompileError::new(
                        self_import_diagnostic_message(&module_ref, &import_path, can_use_root_import),
                        span,
                    ),
                    diagnostics::DiagnosticPhase::Typecheck,
                ));
            }
            SourceModuleImportResolution::Missing(missing) => {
                missing_modules.push(missing_module_error(session, &missing, span));
                continue;
            }
            SourceModuleImportResolution::OutsideSourceRoot { spelling } => {
                missing_modules.push(diagnostics::errors::source_module_outside_root(&spelling, span));
                continue;
            }
            SourceModuleImportResolution::Stdlib { .. } | SourceModuleImportResolution::External => continue,
        };
        let dep_segments = if module_ref.in_source_root {
            canonicalize_source_module_segments(&module_ref.path_segments)
        } else {
            alternate_module_segments(session, &module_ref.file_path, &module_ref.path_segments)
        };
        surface.modules.push(module_ref.file_path.clone());
        seeds.push((module_ref, dep_segments));
    }
    drop(import_reads);
    // Every import of a module no file defines is refused here, each once, before checking binds its names.
    if !missing_modules.is_empty() {
        return Err(CliDiagnosticFailure::from_errors(
            file_path,
            source,
            missing_modules,
            diagnostics::DiagnosticPhase::Import,
        ));
    }

    let source_positions = diagnostics::SourcePositionIndex::new(&source);
    Ok(CollectedFile {
        module: ParsedModule {
            name: module_name,
            path_segments,
            file_path: PathBuf::from(file_path),
            physical_import_path: None,
            source_positions,
            document_tokens,
            native_trivia,
            source,
            ast,
            gated_exports,
        },
        seeds,
        surface,
    })
}

/// Generated vocabulary adapters can import an entry outside the authored source root.
/// The entry and its imports still use the same source root as the rest of the Loaf.
fn source_import_root<'a>(session: &'a CompilationSession, source: &Path) -> &'a Path {
    let unit = session.unit();
    if unit.vocabulary
        && source == unit.source
        && unit
            .vocab_entry
            .as_ref()
            .is_some_and(|entry| !unit.project_root.join(entry).starts_with(&session.source_root))
    {
        return &unit.project_root;
    }
    &session.source_root
}

/// Respell each project-local import of a module the project's shared library provides as an import of that
/// library, so the module is linked rather than compiled again. The library provides every source-root module but
/// the excluded ones and the root entry files, as [`library_source_seeds`] selects them. Only the import's kind
/// changes: its span, alias and items stay, so diagnostics and panic locations still name the authored file and line.
fn respell_project_library_imports(ast: &mut Program, base_dir: &Path, session: &CompilationSession) {
    let unit = session.unit();
    let Some(library) = &unit.project_library else {
        return;
    };
    let canonical = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let root = canonical(&session.source_root);
    let entry = canonical(&unit.source);
    let excluded = unit
        .excluded_sources
        .iter()
        .map(|source| canonical(source))
        .collect::<BTreeSet<_>>();
    let current_source_file = ast.source_path.clone().map(PathBuf::from);
    for declaration in &mut ast.declarations {
        let Declaration::Import(import) = &mut declaration.node else {
            continue;
        };
        if !matches!(import.kind, ImportKind::From { .. } | ImportKind::Module(_)) {
            continue;
        }
        let SourceModuleImportResolution::Local(module_ref) = resolve_source_module_import_from_source_file(
            base_dir,
            Some(&session.source_root),
            current_source_file.as_deref(),
            import,
        ) else {
            continue;
        };
        let file = module_ref.physical_path;
        if !file.starts_with(&root)
            || excluded.contains(&file)
            || is_unselected_package_entrypoint(&root, &file, &entry)
        {
            continue;
        }
        let Some(path) = logical_module_segments_from_file(&root, &file) else {
            continue;
        };
        let kind = std::mem::replace(&mut import.kind, ImportKind::Python(String::new()));
        import.kind = match kind {
            ImportKind::From { items, .. } => ImportKind::PubFrom {
                library: library.clone(),
                path,
                items,
            },
            _ => ImportKind::PubLibrary {
                library: library.clone(),
                path,
            },
        };
    }
}

/// The physical source module a standard package's own `std.<root>.…` import names, when the session is that
/// package and the root is one of its own.
fn own_standard_module(
    session: &CompilationSession,
    module_path: &[String],
    probes: &mut Vec<PathBuf>,
) -> Option<SourceModuleRef> {
    let policy = session.own_standard_package()?;
    let root = module_path.get(1)?;
    if !policy.namespace_roots.contains(&root.as_str()) {
        return None;
    }
    resolve_standard_source_module(&session.source_root, &module_path[1..], probes)
}

/// Refuse an import of a source module that no file defines, naming each file that would define it relative to the
/// project root, the way the user sees the project.
fn missing_module_error(
    session: &CompilationSession,
    missing: &MissingSourceModule,
    span: incan_frontend::ast::Span,
) -> diagnostics::CompileError {
    let project_root = &session.unit().project_root;
    let project_root = project_root.canonicalize().unwrap_or_else(|_| project_root.clone());
    let module_files = missing
        .module_files
        .iter()
        .map(|file| {
            file.strip_prefix(&project_root)
                .unwrap_or(file)
                .to_string_lossy()
                .into_owned()
        })
        .collect::<Vec<_>>();
    diagnostics::errors::source_module_not_found(
        &missing.spelling,
        missing.standard_module.as_deref(),
        &module_files,
        span,
    )
}

/// Return modules in stable topological order (dependencies first).
///
/// Discovery traversal uses a stack, which is not guaranteed to produce dependency-safe ordering for siblings. This
/// explicit sort places each module after its direct and transitive dependencies. An import cycle is placed as one
/// unit: its members follow every module the cycle imports, every module that imports a member follows the whole
/// cycle, and the members keep reverse discovery order among themselves, the order stdlib prelude re-export loops rely
/// on. Ties go to the earliest discovered module, so an acyclic graph keeps its discovery order wherever its edges
/// allow.
///
/// `dependency_edges` is keyed by [`source_identity_key`] on both sides, and the module ids built here use the same
/// key, so an edge recorded under a file's canonical path still finds the module that was reached by another
/// spelling.
pub fn topologically_sort_modules(
    modules: Vec<ParsedModule>,
    dependency_edges: &HashMap<String, HashSet<String>>,
) -> CliResult<Vec<ParsedModule>> {
    let id_by_key = modules
        .iter()
        .enumerate()
        .map(|(id, module)| (source_identity_key(&module.file_path.to_string_lossy()), id))
        .collect();
    Ok(order_source_modules(modules, dependency_edges, &id_by_key))
}

/// Order the collected modules using the exact physical identities used when recording the dependency edges.
fn order_source_modules(
    modules: Vec<ParsedModule>,
    dependency_edges: &HashMap<String, HashSet<String>>,
    id_by_key: &HashMap<String, usize>,
) -> Vec<ParsedModule> {
    let _invocation = tracing::trace_span!(
        target: "incan::invocation",
        "incan_driver::order_source_modules",
        modules = modules.len()
    )
    .entered();
    if modules.is_empty() {
        return modules;
    }

    let mut dependencies: Vec<Vec<usize>> = vec![Vec::new(); modules.len()];
    for (module_path, deps) in dependency_edges {
        let Some(&module) = id_by_key.get(module_path) else {
            continue;
        };
        dependencies[module].extend(deps.iter().filter_map(|dep| id_by_key.get(dep).copied()));
    }
    for module_dependencies in &mut dependencies {
        module_dependencies.sort_unstable();
        module_dependencies.dedup();
    }

    // Order the cycles, and the modules outside any cycle, as the nodes of an acyclic graph.
    let components = strongly_connected_components(&dependencies);
    let mut component_of = vec![0usize; modules.len()];
    for (component, members) in components.iter().enumerate() {
        for &member in members {
            component_of[member] = component;
        }
    }
    let mut waiting = vec![0usize; components.len()];
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); components.len()];
    for (module, module_dependencies) in dependencies.iter().enumerate() {
        for &dependency in module_dependencies {
            let (component, imported) = (component_of[module], component_of[dependency]);
            if component != imported {
                waiting[component] += 1;
                dependents[imported].push(component);
            }
        }
    }
    let first_discovered = |component: usize| components[component].iter().copied().min().unwrap_or(usize::MAX);
    let mut ready: BTreeSet<(usize, usize)> = (0..components.len())
        .filter(|&component| waiting[component] == 0)
        .map(|component| (first_discovered(component), component))
        .collect();
    let mut placed = Vec::with_capacity(modules.len());
    while let Some((_, component)) = ready.pop_first() {
        let mut members = components[component].clone();
        members.sort_unstable_by_key(|&member| std::cmp::Reverse(member));
        placed.extend(members);
        for &dependent in &dependents[component] {
            waiting[dependent] -= 1;
            if waiting[dependent] == 0 {
                ready.insert((first_discovered(dependent), dependent));
            }
        }
    }

    let mut slots: Vec<Option<ParsedModule>> = modules.into_iter().map(Some).collect();
    placed.into_iter().filter_map(|id| slots[id].take()).collect()
}

/// The strongly connected components of a dependency graph over ids `0..dependencies.len()`: every import cycle as
/// one component, and every module outside a cycle as a component of its own. Iterative Tarjan, so a deep import
/// chain cannot exhaust the stack.
fn strongly_connected_components(dependencies: &[Vec<usize>]) -> Vec<Vec<usize>> {
    const UNVISITED: usize = usize::MAX;
    let mut index = vec![UNVISITED; dependencies.len()];
    let mut lowlink = vec![0usize; dependencies.len()];
    let mut on_stack = vec![false; dependencies.len()];
    let mut stack = Vec::new();
    let mut components = Vec::new();
    let mut next_index = 0;
    for root in 0..dependencies.len() {
        if index[root] != UNVISITED {
            continue;
        }
        index[root] = next_index;
        lowlink[root] = next_index;
        next_index += 1;
        stack.push(root);
        on_stack[root] = true;
        // Each frame is a module and the position of its next dependency to visit.
        let mut frames = vec![(root, 0usize)];
        while let Some(frame) = frames.last_mut() {
            let node = frame.0;
            if let Some(&dependency) = dependencies[node].get(frame.1) {
                frame.1 += 1;
                if index[dependency] == UNVISITED {
                    index[dependency] = next_index;
                    lowlink[dependency] = next_index;
                    next_index += 1;
                    stack.push(dependency);
                    on_stack[dependency] = true;
                    frames.push((dependency, 0));
                } else if on_stack[dependency] {
                    lowlink[node] = lowlink[node].min(index[dependency]);
                }
                continue;
            }
            frames.pop();
            if let Some(&(parent, _)) = frames.last() {
                lowlink[parent] = lowlink[parent].min(lowlink[node]);
            }
            if lowlink[node] == index[node] {
                let mut component = Vec::new();
                while let Some(member) = stack.pop() {
                    on_stack[member] = false;
                    component.push(member);
                    if member == node {
                        break;
                    }
                }
                components.push(component);
            }
        }
    }
    components
}

/// The other members of each collected module's import cycle, as indexes into `modules`, in index order. A module
/// outside every cycle has none. Edges are the local source imports [`imported_module_deps_for`] follows.
pub fn import_cycle_peers(
    modules: &[ParsedModule],
    own_standard_package: Option<&'static StandardPackageNamespacePolicy>,
) -> Vec<Vec<usize>> {
    SourceModuleImports::new(modules, own_standard_package)
        .cycle_peers()
        .to_vec()
}

/// Direct local imports in the exact order of a collected module graph. Resolve syntax once before walking more
/// than one dependency closure; a consumer's transitive imports must not repeatedly revisit its providers' ASTs.
#[derive(Debug)]
pub struct SourceModuleImports {
    direct: Vec<Vec<usize>>,
    closures: Vec<std::sync::OnceLock<Vec<usize>>>,
    peers: std::sync::OnceLock<Vec<Vec<usize>>>,
}

impl SourceModuleImports {
    /// Resolve the collected modules' local import declarations under this package's namespace policy.
    pub fn new(
        modules: &[ParsedModule],
        own_standard_package: Option<&'static StandardPackageNamespacePolicy>,
    ) -> Self {
        let _span = tracing::trace_span!(
            target: "incan::invocation", "incan_driver::resolve_source_imports", modules = modules.len(),
        )
        .entered();
        let keys = module_key_index(modules);
        let direct = (0..modules.len())
            .map(|index| {
                direct_local_dep_indexes(modules, index, &keys, own_standard_package)
                    .into_iter()
                    .collect()
            })
            .collect();
        Self {
            direct,
            closures: (0..modules.len()).map(|_| std::sync::OnceLock::new()).collect(),
            peers: std::sync::OnceLock::new(),
        }
    }

    /// Borrow direct source edges in the same module order as collection.
    pub(crate) fn direct_edges(&self) -> &[Vec<usize>] {
        &self.direct
    }

    /// Borrow the computed import-cycle peers in stable module order.
    pub fn cycle_peers(&self) -> &[Vec<usize>] {
        self.peers.get_or_init(|| {
            let mut peers = vec![Vec::new(); self.direct.len()];
            for component in strongly_connected_components(&self.direct) {
                for &member in &component {
                    let mut others: Vec<usize> = component.iter().copied().filter(|&peer| peer != member).collect();
                    others.sort_unstable();
                    peers[member] = others;
                }
            }
            peers
        })
    }

    /// Resolve each checked module's full import closure and record its last checker reader in collected order.
    /// An authenticated namespace needs a checker lookup table only when a source check reads it.
    pub(crate) fn checker_dependencies(&self, restored: &[bool]) -> (Vec<&[usize]>, Vec<Option<usize>>) {
        let mut last_readers = vec![None; self.direct.len()];
        let closures = restored
            .iter()
            .enumerate()
            .map(|(index, &restore)| -> &[usize] {
                if restore {
                    return &[];
                }
                let dependencies = self.dependencies(index);
                for &provider in dependencies {
                    last_readers[provider] = Some(index);
                }
                dependencies
            })
            .collect();
        (closures, last_readers)
    }

    /// Borrow one module's transitive local imports in collected order, excluding the requesting module on back edges.
    pub fn dependencies(&self, index: usize) -> &[usize] {
        let Some(cache) = self.closures.get(index) else {
            return &[];
        };
        cache.get_or_init(|| {
            let _span = tracing::trace_span!(
                target: "incan::invocation", "incan_driver::walk_source_imports", module = index,
            )
            .entered();
            reachable_imports(self.direct.len(), index, |module| self.direct[module].iter().copied())
        })
    }
}

/// Build a lookup map from canonical module key (`a_b_c`) to module index in `collect_modules` output.
pub fn module_key_index(modules: &[ParsedModule]) -> HashMap<String, usize> {
    let mut module_idx_by_key: HashMap<String, usize> = HashMap::new();
    for (idx, module) in modules.iter().enumerate() {
        let key = canonicalize_source_module_segments(&module.path_segments).join("_");
        module_idx_by_key.insert(key, idx);
    }
    module_idx_by_key
}

/// Resolve imported source-module dependencies for one collected module using a precomputed module key index.
///
/// Public signatures in a directly imported module may reference types from that module's own imports, so the
/// typechecker needs the transitive source-module dependency closure rather than just the immediate import list. This
/// helper preserves stable module ordering by returning dependencies in collected-module index order. Bare sibling
/// paths and absolute `loaf.*` paths are both local source-module edges and must contribute to the same closure.
///
/// A standard package (`own_standard_package`) also reaches its own modules through their `std.*` spelling. Use this
/// inside per-module loops to avoid rebuilding the module key map on every iteration.
pub fn imported_module_deps_for<'m>(
    modules: &'m [ParsedModule],
    module_index: usize,
    module_idx_by_key: &HashMap<String, usize>,
    own_standard_package: Option<&'static StandardPackageNamespacePolicy>,
) -> Vec<(&'m str, &'m Program)> {
    imported_module_dep_indexes_for(modules, module_index, module_idx_by_key, own_standard_package)
        .into_iter()
        .map(|idx| (modules[idx].name.as_str(), &modules[idx].ast))
        .collect()
}

/// Resolve the collected-module indexes in one module's transitive source dependency closure.
///
/// This is the identity-preserving form of [`imported_module_deps_for`]. Typecheck orchestration uses the indexes to
/// attach immutable provider facts that were built once for each collected module without changing dependency order
/// or collapsing modules that happen to share a short name.
pub fn imported_module_dep_indexes_for(
    modules: &[ParsedModule],
    module_index: usize,
    module_idx_by_key: &HashMap<String, usize>,
    own_standard_package: Option<&'static StandardPackageNamespacePolicy>,
) -> Vec<usize> {
    reachable_imports(modules.len(), module_index, |index| {
        direct_local_dep_indexes(modules, index, module_idx_by_key, own_standard_package).into_iter()
    })
}

/// Walks `direct` edges from `index` and returns every module index it reaches, in ascending order, excluding
/// `index` itself even through a cycle. An out-of-range `index` reaches nothing.
fn reachable_imports<I: Iterator<Item = usize>>(
    module_count: usize,
    index: usize,
    direct: impl Fn(usize) -> I,
) -> Vec<usize> {
    if index >= module_count {
        return Vec::new();
    }
    let mut visited = vec![false; module_count];
    visited[index] = true;
    let mut pending: Vec<_> = direct(index).collect();
    while let Some(dependency) = pending.pop() {
        if !visited[dependency] {
            visited[dependency] = true;
            pending.extend(direct(dependency));
        }
    }
    visited[index] = false;
    visited
        .into_iter()
        .enumerate()
        .filter_map(|(index, used)| used.then_some(index))
        .collect()
}

/// Collect immediate local source dependencies for one collected module from bare and absolute `loaf.*` imports.
/// The owning closure walk supplies the same collected-module index and filters its own back edges.
fn direct_local_dep_indexes(
    modules: &[ParsedModule],
    module_index: usize,
    module_idx_by_key: &HashMap<String, usize>,
    own_standard_package: Option<&'static StandardPackageNamespacePolicy>,
) -> BTreeSet<usize> {
    let mut dep_indexes: BTreeSet<usize> = BTreeSet::new();
    for decl in &modules[module_index].ast.declarations {
        let incan_frontend::ast::Declaration::Import(import) = &decl.node else {
            continue;
        };
        match &import.kind {
            ImportKind::From { module, .. } => {
                if let Some(dep_idx) = resolve_local_dep_index(
                    &modules[module_index].path_segments,
                    module,
                    module_idx_by_key,
                    own_standard_package,
                ) && dep_idx != module_index
                {
                    dep_indexes.insert(dep_idx);
                }
            }
            ImportKind::Module(path) => {
                let dep_idx = resolve_local_dep_index(
                    &modules[module_index].path_segments,
                    path,
                    module_idx_by_key,
                    own_standard_package,
                )
                .or_else(|| {
                    let mut parent_path = path.clone();
                    parent_path.segments.pop();
                    resolve_local_dep_index(
                        &modules[module_index].path_segments,
                        &parent_path,
                        module_idx_by_key,
                        own_standard_package,
                    )
                });
                if let Some(dep_idx) = dep_idx
                    && dep_idx != module_index
                {
                    dep_indexes.insert(dep_idx);
                }
            }
            _ => {}
        }
    }
    dep_indexes
}

/// Resolve one import path to the exact collected source module, including a safe nested-entry fallback.
fn resolve_local_dep_index(
    current_module_path: &[String],
    path: &ImportPath,
    module_idx_by_key: &HashMap<String, usize>,
    own_standard_package: Option<&'static StandardPackageNamespacePolicy>,
) -> Option<usize> {
    let exact = logical_source_import_candidates(current_module_path, path)
        .into_iter()
        .find_map(|candidate| {
            let key = canonicalize_source_module_segments(&candidate).join("_");
            module_idx_by_key.get(&key).copied()
        });
    if exact.is_some() {
        return exact;
    }

    // A standard package writes its public spelling (`std.registry`) for its own physical source module
    // (`registry`); only a root its policy assigns it makes this a source-graph edge.
    if path.parent_levels == 0
        && !path.is_absolute
        && path.segments.first().map(String::as_str) == Some(stdlib::STDLIB_ROOT)
        && own_standard_package.is_some_and(|policy| {
            path.segments
                .get(1)
                .is_some_and(|root| policy.namespace_roots.contains(&root.as_str()))
        })
    {
        let physical_key = canonicalize_source_module_segments(&path.segments[1..]).join("_");
        if let Some(index) = module_idx_by_key.get(&physical_key).copied() {
            return Some(index);
        }
    }
    if path.is_absolute || path.parent_levels > 0 {
        return None;
    }

    // CLI entrypoints retain the synthetic logical name `main` even when their file lives in a nested source
    // directory. The on-disk resolver has already admitted the sibling into this module set; recover that
    // canonical identity only when the bare import suffix identifies exactly one collected module.
    let suffix = canonicalize_source_module_segments(&path.segments).join("_");
    if suffix.is_empty() {
        return None;
    }
    let suffix = format!("_{suffix}");
    let mut matches = module_idx_by_key
        .iter()
        .filter_map(|(key, index)| key.ends_with(&suffix).then_some(*index))
        .collect::<Vec<_>>();
    matches.sort_unstable();
    matches.dedup();
    match matches.as_slice() {
        [index] => Some(*index),
        _ => None,
    }
}

/// Register every collected module's real path segments with a checker before typechecking.
///
/// The dependency cache is keyed by the flattened, underscore-joined module name, which also names the native Rust
/// module and is therefore not injective: `pkg.helpers` and a module literally named `pkg_helpers` flatten to one
/// string. Supplying the true segments lets a canonical identity name the module that answered rather than the
/// spelling that asked. Mirrors the pair `IrCodegen::add_module_with_path_segments` already carries for emission.
pub fn register_module_path_segments(checker: &mut typechecker::TypeChecker, modules: &[ParsedModule]) {
    for module in modules {
        checker.register_dependency_module_path_segments(&module.name, module.path_segments.clone());
    }
}

#[cfg(test)]
mod retained_namespace_tests {
    use super::SourceModuleImports;

    /// The last source reader excludes whole restored modules and includes every member reached through a cycle.
    #[test]
    fn source_checker_demands_transitive_providers_and_partial_cycles_only() {
        // 0 and 1 import one another, 2 imports 1, and 3 is an unrelated source module.
        let direct = vec![vec![1], vec![0], vec![1], vec![]];
        let imports = SourceModuleImports {
            closures: direct.iter().map(|_| std::sync::OnceLock::new()).collect(),
            peers: std::sync::OnceLock::new(),
            direct,
        };
        let (closures, last_readers) = imports.checker_dependencies(&[true, true, false, true]);
        assert_eq!(closures, [vec![], vec![], vec![0, 1], vec![]]);
        assert_eq!(last_readers, [Some(2), Some(2), None, None]);
        let (closures, last_readers) = imports.checker_dependencies(&[false, false, true, true]);
        assert_eq!(closures, [vec![1], vec![0], vec![], vec![]]);
        assert_eq!(last_readers, [Some(1), Some(0), None, None]);
        let (closures, last_readers) = imports.checker_dependencies(&[true; 4]);
        assert!(closures.iter().all(|closure| closure.is_empty()));
        assert_eq!(last_readers, [None; 4]);
    }
}

#[cfg(test)]
mod source_surface_tests {
    use std::collections::HashMap;
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tracing::Subscriber;
    use tracing::span::{Attributes, Id};
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

    use super::{
        SourceFileSurface, collect_document_modules, collect_source_graph_reads, source_file_surface,
        source_identity_key,
    };
    use crate::session::CompilationSession;
    use crate::unit::UnitDescription;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Count actual physical source-identity lookups in just this collection.
    struct SourceIdentityQueries(Arc<AtomicUsize>);

    impl<S: Subscriber> Layer<S> for SourceIdentityQueries {
        fn on_new_span(&self, attributes: &Attributes<'_>, _: &Id, _: Context<'_, S>) {
            if attributes.metadata().name() == "incan_driver::source_identity_key" {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// A program unit whose entry is `src/main.incn` under `project`, reaching no Loaf.
    fn unit(project: &Path) -> Result<UnitDescription, Box<dyn std::error::Error>> {
        Ok(serde_json::from_value(serde_json::json!({
            "schema": "incan.unit/1",
            "source": project.join("src/main.incn"),
            "project_root": project,
            "source_root": project.join("src"),
            "package": "app",
            "version": "0.1.0",
            "profile": "debug",
            "declared_features": [],
            "active_features": [],
            "loaves": [],
            "rust_crates": [],
            "contract_models": [],
            "c_headers": [],
            "externs": [],
            "search": [],
            "rust_abi": [],
        }))?)
    }

    /// The surface a collection recorded for the file named `name`.
    fn recorded<'a>(surfaces: &'a [SourceFileSurface], name: &str) -> Result<&'a SourceFileSurface, String> {
        surfaces
            .iter()
            .find(|surface| surface.path.ends_with(name))
            .ok_or_else(|| format!("the collection recorded no surface for {name}"))
    }

    /// A file's surface is what its graph's collection found for it: the modules its imports resolved to and the paths
    /// their lookups probed. Collecting the one file again finds the same surface, also after an edit that keeps its
    /// imports, and a different one after an edit that changes them.
    #[test]
    fn a_file_s_surface_is_what_its_collection_found_and_survives_a_body_edit() -> TestResult {
        let root = tempfile::tempdir()?;
        let sources = root.path().join("src");
        fs::create_dir_all(&sources)?;
        fs::write(
            sources.join("main.incn"),
            "from helper import value\nfrom helper import value as same_value\n\ndef main() -> None:\n    println(\"one\")\n",
        )?;
        fs::write(sources.join("helper.incn"), "def value() -> int:\n    return 1\n")?;
        fs::write(sources.join("other.incn"), "def thing() -> int:\n    return 0\n")?;
        let unit = unit(root.path())?;
        let session = CompilationSession::for_formatting(&unit).map_err(|error| error.message)?;
        let identity_queries = Arc::new(AtomicUsize::new(0));
        let observer = tracing_subscriber::registry().with(SourceIdentityQueries(Arc::clone(&identity_queries)));
        let (reads, collected) =
            tracing::subscriber::with_default(observer, || collect_source_graph_reads(unit.source.clone(), &session));
        collected.map_err(|failure| failure.render_human())?;
        assert_eq!(reads.surfaces.len(), reads.read.len());
        let helper = recorded(&reads.surfaces, "helper.incn")?.clone();
        let entry = recorded(&reads.surfaces, "main.incn")?;
        assert_eq!(entry.modules.len(), 2);
        assert!(entry.modules[0].ends_with("helper.incn"));
        assert_eq!(entry.modules[0], entry.modules[1]);
        assert!(helper.modules.is_empty());
        let lookups = identity_queries.load(Ordering::Relaxed);
        assert!(
            (1..=reads.read.len()).contains(&lookups),
            "collection read {} distinct sources and queried {lookups} physical identities",
            reads.read.len()
        );
        let collect =
            |path: &Path| source_file_surface(path.to_path_buf(), &session).map_err(|failure| failure.render_human());
        assert_eq!(collect(&helper.path)?.0, helper);
        fs::write(&helper.path, "def value() -> int:\n    return 2\n")?;
        assert_eq!(collect(&helper.path)?.0, helper, "a body edit changed the surface");
        fs::write(
            &helper.path,
            "from other import thing\n\ndef value() -> int:\n    return thing()\n",
        )?;
        let changed = collect(&helper.path)?.0;
        assert_ne!(changed, helper, "a new import kept the surface");
        assert!(changed.modules[0].ends_with("other.incn"));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn an_entry_symlink_keeps_its_spelling_and_canonical_cycle() -> TestResult {
        let root = tempfile::tempdir()?;
        let sources = root.path().join("src");
        fs::create_dir_all(&sources)?;
        let main = sources.join("main.incn");
        let helper = sources.join("helper.incn");
        let entry = sources.join("entry.incn");
        fs::write(
            &main,
            "from helper import value\n\ndef run() -> int:\n    return value()\n",
        )?;
        fs::write(
            &helper,
            "from main import run\n\ndef value() -> int:\n    return run()\n",
        )?;
        std::os::unix::fs::symlink(&main, &entry)?;
        let session = CompilationSession::for_formatting(&unit(root.path())?).map_err(|error| error.message)?;

        let (reads, modules) = collect_source_graph_reads(entry.clone(), &session);
        let modules = modules.map_err(|failure| failure.render_human())?;
        assert_eq!(reads.read, [entry.clone(), helper.clone()]);
        assert_eq!(recorded(&reads.surfaces, "helper.incn")?.modules, [main]);
        assert_eq!(modules.len(), 2);
        assert_eq!(modules[0].file_path, helper);
        assert_eq!(modules[1].file_path, entry);
        assert_eq!(modules[1].path_segments, ["entry"]);
        Ok(())
    }

    #[test]
    fn an_open_document_without_a_file_keeps_its_path_and_missing_read_error() -> TestResult {
        let root = tempfile::tempdir()?;
        let sources = root.path().join("src");
        fs::create_dir_all(&sources)?;
        let entry = sources.join("./virtual.incn");
        assert!(entry.canonicalize().is_err());
        assert_eq!(source_identity_key(&entry.to_string_lossy()), entry.to_string_lossy());
        fs::write(sources.join("helper.incn"), "def value() -> int:\n    return 1\n")?;
        let session = CompilationSession::for_formatting(&unit(root.path())?).map_err(|error| error.message)?;
        let collect = |buffers: &HashMap<_, _>| {
            collect_document_modules(entry.clone(), &session, vec!["virtual".into()], buffers)
        };
        let buffers = HashMap::from([(
            entry.clone(),
            "from helper import value\n\ndef run() -> int:\n    return value()\n".into(),
        )]);
        let modules = collect(&buffers).map_err(|failure| failure.render_human())?;
        assert_eq!(modules.len(), 2);
        assert!(modules[0].file_path.ends_with("helper.incn"));
        assert_eq!(modules[1].file_path.as_os_str(), entry.as_os_str());
        let Err(failure) = collect(&HashMap::new()) else {
            return Err("collection read a missing file with no open buffer".into());
        };
        assert!(failure.render_human().contains("virtual.incn"));
        Ok(())
    }
}

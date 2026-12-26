//! Module collection: from an entrypoint to the ordered set of parsed modules a command compiles, with the import
//! graph that fixes their order.
//!
//! Collection reads the program's own source files only; every other module it imports belongs to a compiled Loaf.
//! Dependencies are sorted before dependents so typechecking sees imported types resolved.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use incan_lang::lang::conventions::{ENTRYPOINT_NAME, RESERVED_COMPILER_NAME_PREFIX};
use incan_lang::lang::standard_packages::StandardPackageNamespacePolicy;
use incan_lang::lang::stdlib;

use crate::diagnostics::{CliDiagnosticFailure, render_module_warnings};
use crate::error::{CliError, CliResult};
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
use incan_loaf_names::{is_unaddressable, physical, physical_or_unresolved, portable};

mod host_declarations;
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

/// Unique unsuccessful lookups in discovery order, retained even if collection returns a diagnostic.
struct AbsentSourcePaths<'a> {
    positions: HashMap<PathBuf, usize>,
    output: &'a mut Vec<PathBuf>,
}

impl<'a> AbsentSourcePaths<'a> {
    /// Own the partially gathered records until this traversal ends.
    fn new(output: &'a mut Vec<PathBuf>) -> Self {
        let mut positions = HashMap::with_capacity(output.len());
        for path in output.drain(..) {
            let position = positions.len();
            positions.entry(path).or_insert(position);
        }
        Self { positions, output }
    }

    /// Record the path's first observation alongside the per-source path that will remain in its surface.
    fn observe(&mut self, path: &Path) {
        if !self.positions.contains_key(path) {
            self.positions.insert(path.to_path_buf(), self.positions.len());
        }
    }
}

impl Drop for AbsentSourcePaths<'_> {
    /// Move the unique paths back into the receipt without sorting them or copying path buffers.
    fn drop(&mut self) {
        self.output.resize_with(self.positions.len(), PathBuf::new);
        for (path, position) in self.positions.drain() {
            self.output[position] = path;
        }
    }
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
        None,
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
    collect_seeded_library(path, session, seeds, &mut SourceGraphReads::default())
}

/// Report library roots and source reads from the same collection that supplies modules to the checker.
/// A failed collection retains the reads and probes made before the diagnostic.
pub fn collect_library_source_graph(
    path: PathBuf,
    session: &CompilationSession,
    selected_vocabulary_source: Option<&Path>,
) -> (
    Vec<PathBuf>,
    SourceGraphReads,
    Result<Vec<ParsedModule>, CliDiagnosticFailure>,
) {
    let seeds = match library_source_seeds(&path, session, selected_vocabulary_source) {
        Ok(seeds) => seeds,
        Err(error) => return (Vec::new(), SourceGraphReads::default(), Err(error.into())),
    };
    let roots = seeds.iter().map(|(file, _, _)| file.clone()).collect();
    let mut reads = SourceGraphReads::default();
    let collected = collect_seeded_library(path, session, seeds, &mut reads);
    (roots, reads, collected)
}

/// Follow imports from the selected roots and preserve the library entry at the checker's final position.
fn collect_seeded_library(
    path: PathBuf,
    session: &CompilationSession,
    seeds: Vec<(PathBuf, String, Vec<String>)>,
    reads: &mut SourceGraphReads,
) -> Result<Vec<ParsedModule>, CliDiagnosticFailure> {
    let entry_path = physical_or_unresolved(&path).map_err(|error| unaddressable_source(&path, &error))?;
    let seeds = seeds
        .into_iter()
        .map(|(file, module_name, path_segments)| (file.to_string_lossy().into_owned(), module_name, path_segments))
        .collect();
    let modules = collect_modules_detailed_from_seeds(path, session, seeds, &HashMap::new(), reads)?;
    entry_last(modules, &entry_path).map_err(|error| unaddressable_source(&entry_path, &error))
}

/// Keep the selected library entry last, as checked library publication expects.
fn entry_last(mut modules: Vec<ParsedModule>, entry_path: &Path) -> std::io::Result<Vec<ParsedModule>> {
    let mut entry_index = None;
    for (index, module) in modules.iter().enumerate() {
        if physical_or_unresolved(&module.file_path)? == entry_path {
            entry_index = Some(index);
            break;
        }
    }
    if let Some(entry_index) = entry_index {
        let entry = modules.remove(entry_index);
        modules.push(entry);
    }
    Ok(modules)
}

/// Return whether a root `lib.incn` is the package's library root and not the entry this build selected. Only the
/// package's library unit holds it, as its root; a program's entry module, `main.incn` included, is an ordinary module.
fn is_unselected_library_root(
    source_root: &Path,
    source_file: &Path,
    selected_entrypoint: &Path,
) -> std::io::Result<bool> {
    let canonical_source_root = physical_or_unresolved(source_root)?;
    let canonical_source_file = physical_or_unresolved(source_file)?;
    if canonical_source_file == selected_entrypoint || canonical_source_file.parent() != Some(&canonical_source_root) {
        return Ok(false);
    }
    Ok(canonical_source_file
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem == "lib"))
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
pub(crate) fn source_identity_key(path: &str) -> std::io::Result<String> {
    Ok(canonical_source_identity(path)?.unwrap_or_else(|| path.to_owned()))
}

#[cfg(test)]
thread_local! {
    /// Exact physical observations by this test thread, independent of tracing's process-wide callsite interest.
    static SOURCE_IDENTITY_QUERIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Make one physical observation. Callers can preserve the authored spelling when no canonical path is available;
/// a path Windows cannot address plainly is refused, never kept.
fn canonical_source_identity(path: &str) -> std::io::Result<Option<String>> {
    #[cfg(test)]
    SOURCE_IDENTITY_QUERIES.with(|queries| queries.set(queries.get() + 1));
    let _invocation =
        tracing::trace_span!(target: "incan::invocation", "incan_driver::source_identity_key", input = path).entered();
    match physical(Path::new(path)) {
        Ok(canonical) => Ok(Some(canonical.to_string_lossy().into_owned())),
        Err(error) if is_unaddressable(&error) => Err(error),
        Err(_) => Ok(None),
    }
}

/// Reuse an observed import target or record the physical identity of an explicit seed.
fn observe_source_identity(path: &str, observed: &mut HashMap<String, String>) -> std::io::Result<(String, bool)> {
    if let Some(identity) = observed.get(path) {
        return Ok((identity.clone(), true));
    }
    let Some(identity) = canonical_source_identity(path)? else {
        return Ok((path.to_owned(), false));
    };
    observed.insert(path.to_owned(), identity.clone());
    Ok((identity, false))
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
    let mut absent = AbsentSourcePaths::new(&mut reads.absent);
    // The host declarations are collected after the seeds' own graphs, so their discovery keeps its order.
    let mut host_probes = Vec::new();
    let host_seeds = host_declarations::host_declaration_seeds(session, &mut host_probes)
        .map_err(|error| unaddressable_source(&path, &error))?;
    host_probes.iter().for_each(|probe| absent.observe(probe));
    to_process.splice(0..0, host_seeds);
    // Each admitted identity keeps its module's discovery position for ordering.
    let mut id_by_key = HashMap::new();
    let mut dependency_edges: HashMap<String, HashSet<String>> = HashMap::new();
    while let Some((file_path, module_name, path_segments)) = to_process.pop() {
        let (file_key, observed_import) = observe_source_identity(&file_path, &mut observed_identities)
            .map_err(|error| unaddressable_source(Path::new(&file_path), &error))?;
        let std::collections::hash_map::Entry::Vacant(discovery) = id_by_key.entry(file_key.clone()) else {
            continue;
        };
        discovery.insert(modules.len());
        let physical_import_path = (observed_import && file_key != file_path).then(|| PathBuf::from(&file_key));
        let dependencies = dependency_edges.entry(file_key).or_default();

        if let Some(root) = library_entry_root(&file_path, &module_name, &path_segments, session) {
            modules.push(root);
            continue;
        }
        reads.read.push(PathBuf::from(&file_path));
        let mut collected = collect_file(
            &file_path,
            module_name,
            path_segments,
            session,
            base_dir,
            open_sources,
            Some(&mut absent),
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

    let modules = order_source_modules(modules, &dependency_edges, &id_by_key);
    session.publish_vocabulary_replies(&path, &modules);
    Ok(modules)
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
    mut absent: Option<&mut AbsentSourcePaths<'_>>,
) -> Result<CollectedFile, CliDiagnosticFailure> {
    let ParsedSource {
        source,
        mut ast,
        document_tokens,
        native_trivia,
        gated_exports,
    } = parse_collected_source(file_path, &path_segments, session, open_sources)?;
    let file_path_obj = Path::new(&file_path);

    let current_base = file_path_obj.parent().unwrap_or(base_dir);
    respell_project_library_imports(&mut ast, current_base, session)
        .map_err(|error| unaddressable_source(file_path_obj, &error))?;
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
            && let Some(found) = own_standard_module(session, module_path, &mut resolved.probed)
        {
            resolved.resolution = match found {
                Ok(module_ref) => SourceModuleImportResolution::Local(module_ref),
                Err(error) => SourceModuleImportResolution::Unaddressable {
                    message: error.to_string(),
                },
            };
        }
        for probe in resolved.probed {
            if let Some(paths) = absent.as_deref_mut() {
                paths.observe(&probe);
            }
            surface.absent.push(probe);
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
            SourceModuleImportResolution::Unaddressable { message } => {
                missing_modules.push(diagnostics::CompileError::new(message, span));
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

/// One parsed source before its imports and physical identity are attached.
struct ParsedSource {
    source: String,
    ast: Program,
    native_trivia: Vec<incan_frontend::ast::Span>,
    document_tokens: Option<std::sync::Arc<Vec<incan_frontend::lexer::Token>>>,
    gated_exports: Vec<incan_frontend::library_manifest::ProviderFactRequirement>,
}

/// Parse one observed source under its compilation session, retaining the native trivia and unprojected export gates.
fn parse_collected_source(
    file_path: &str,
    segments: &[String],
    session: &CompilationSession,
    open_sources: &HashMap<PathBuf, String>,
) -> Result<ParsedSource, CliDiagnosticFailure> {
    let source = collected_source(file_path, session, open_sources)?;
    let mut native_trivia = Vec::new();
    let trivia = (session.unit().kind == UnitKind::Library).then_some(&mut native_trivia);
    let mut document_tokens = session.document_tokens_requested(Path::new(file_path)).then(Vec::new);
    let projected = session
        .parse_source_with_trivia(Path::new(file_path), &source, true, trivia, document_tokens.as_mut())
        .and_then(|parsed| {
            let gated = incan_frontend::library_exports::gated_public_exports(&parsed, segments);
            session.project_parsed_program(parsed).map(|ast| (ast, gated))
        });
    match projected {
        Ok((ast, gated)) => {
            render_module_warnings(file_path, &source, &ast.warnings);
            Ok(ParsedSource {
                source,
                ast,
                native_trivia,
                document_tokens: document_tokens.map(std::sync::Arc::new),
                gated_exports: gated,
            })
        }
        Err(errors) => Err(CliDiagnosticFailure::from_errors(
            file_path,
            source,
            errors,
            diagnostics::DiagnosticPhase::Parse,
        )),
    }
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

/// The generated root of a program whose entry module the project's shared library provides: one import of the
/// entry's `main` from that library module, so the program compiles none of its own source and links the entry the
/// library compiled. The entry file is not read, so an edit of it reaches the program only through the library.
/// [`UnitDescription::library_entry_module`](crate::unit::UnitDescription::library_entry_module) decides which
/// entry qualifies; a unit that selects explicit program entries keeps collecting them.
fn library_entry_root(
    file_path: &str,
    module_name: &str,
    path_segments: &[String],
    session: &CompilationSession,
) -> Option<ParsedModule> {
    let unit = session.unit();
    let path = unit.library_entry_module(Path::new(file_path))?;
    let library = unit.project_library.as_ref()?;
    let import = incan_frontend::ast::ImportDecl {
        visibility: incan_frontend::ast::Visibility::Private,
        kind: ImportKind::PubFrom {
            library: library.clone(),
            path,
            items: vec![incan_frontend::ast::ImportItem {
                name: ENTRYPOINT_NAME.to_string(),
                alias: None,
            }],
        },
        alias: None,
    };
    let span = incan_frontend::ast::Span::default();
    Some(ParsedModule {
        name: module_name.to_owned(),
        path_segments: path_segments.to_vec(),
        file_path: PathBuf::from(file_path),
        physical_import_path: None,
        source_positions: diagnostics::SourcePositionIndex::new(""),
        document_tokens: None,
        native_trivia: Vec::new(),
        source: String::new(),
        ast: Program {
            declarations: vec![incan_frontend::ast::Spanned::new(Declaration::Import(import), span)],
            source_path: Some(file_path.to_owned()),
            ..Program::default()
        },
        gated_exports: Vec::new(),
    })
}

/// Respell each project-local import of a module the project's shared library provides as an import of that
/// library, so the module is linked rather than compiled again. The library provides every source-root module but
/// the excluded ones and a root `lib.incn`, entry modules included, as [`library_source_seeds`] selects them. Only
/// the import's kind changes: its span, alias and items stay, so diagnostics and panic locations still name the
/// authored file and line.
fn respell_project_library_imports(
    ast: &mut Program,
    base_dir: &Path,
    session: &CompilationSession,
) -> std::io::Result<()> {
    let unit = session.unit();
    let Some(library) = &unit.project_library else {
        return Ok(());
    };
    let root = physical_or_unresolved(&session.source_root)?;
    let entry = physical_or_unresolved(&unit.source)?;
    let excluded = unit
        .excluded_sources
        .iter()
        .map(|source| physical_or_unresolved(source))
        .collect::<std::io::Result<BTreeSet<_>>>()?;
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
        if !file.starts_with(&root) || excluded.contains(&file) || is_unselected_library_root(&root, &file, &entry)? {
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
    Ok(())
}

/// The physical source module a standard package's own `std.<root>.…` import names, when the session is that
/// package and the root is one of its own.
fn own_standard_module(
    session: &CompilationSession,
    module_path: &[String],
    probes: &mut Vec<PathBuf>,
) -> Option<std::io::Result<SourceModuleRef>> {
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
    // The root only shortens the file names this refusal shows; a root Windows cannot address plainly shortens
    // nothing, so each file is shown whole.
    let project_root = physical_or_unresolved(project_root).ok();
    let module_files = missing
        .module_files
        .iter()
        .map(|file| {
            let relative = project_root.as_deref().and_then(|root| file.strip_prefix(root).ok());
            portable(relative.unwrap_or(file))
        })
        .collect::<Vec<_>>();
    diagnostics::errors::source_module_not_found(
        &missing.spelling,
        missing.standard_module.as_deref(),
        &module_files,
        span,
    )
}

/// Refuse a source whose path Windows cannot address without the verbatim prefix, naming the component and why.
fn unaddressable_source(path: &Path, error: &std::io::Error) -> CliDiagnosticFailure {
    CliDiagnosticFailure::single(
        path.to_string_lossy(),
        "",
        diagnostics::CompileError::new(error.to_string(), incan_frontend::ast::Span::default()),
        diagnostics::DiagnosticPhase::Import,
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
        .map(|(id, module)| Ok((source_identity_key(&module.file_path.to_string_lossy())?, id)))
        .collect::<std::io::Result<_>>()
        .map_err(|error| CliError::failure(error.to_string()))?;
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
pub(crate) mod source_surface_tests;

#[cfg(test)]
mod host_declarations_tests;

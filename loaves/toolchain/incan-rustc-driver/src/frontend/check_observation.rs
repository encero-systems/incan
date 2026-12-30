//! What a check command learns from the build's checking besides its result: the bodies it restored or checked, and,
//! for a requested entry module, which modules that entry reaches.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use incan_driver::check::CheckedBodies;
use incan_driver::diagnostics::{CliDiagnostic, CliDiagnosticFailure};
use incan_driver::modules::SourceModuleImports;
use incan_driver::session::{CompilationAnalysis, CompilationSession};
use incan_frontend::editor_document::EditorDocument;
use incan_frontend::parsed_module::ParsedModule;
use incan_frontend::typechecker::TypeChecker;

/// The source reach selected by Oven for a check. Only a declared program requires a main entry.
#[derive(Debug)]
pub(crate) enum CheckSelection {
    /// A source module, including an undeclared file named `main.incn`.
    Module(PathBuf),
    /// A program declared by the project.
    Program(PathBuf),
}

impl CheckSelection {
    /// The authored source whose import reach the check reports.
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Module(path) | Self::Program(path) => path,
        }
    }
}

/// One check command's observation of the build's checking.
#[derive(Debug, Default)]
pub(crate) struct CheckObservation {
    /// The project's top-level function bodies, restored from a selected record or checked afresh.
    pub(crate) bodies: CheckedBodies,
    /// Whether the requested program entry has no main function.
    pub(crate) missing_entry: bool,
    /// The warnings of the attempt that completed checking, already shown as they were produced.
    pub(crate) warnings: Vec<CliDiagnostic>,
    /// The selected source reach and its declared entry requirement; `None` reports every module.
    entry: Option<CheckSelection>,
    /// The resolved selected program source, shared only across consumers of this attempt.
    program_source: Option<std::sync::Arc<PathBuf>>,
    /// Once the modules are collected: the entry's module path and the physical files it reaches, itself included.
    reach: Option<(Vec<String>, BTreeSet<PathBuf>)>,
    /// The project root as given and, once resolved, as the file system names it; module paths are physical.
    roots: Option<(PathBuf, Option<PathBuf>)>,
    /// Whether the check reports the editor document of the unit's root module.
    pub(crate) document: bool,
    /// The module whose editor document the check reports instead of the root module's, as an editor opened it: as
    /// given and as the file system names it, since a module path may be either.
    document_module: Option<(PathBuf, Option<PathBuf>)>,
    /// The root module's document as its checker established it, until the check completes it.
    captured: Option<(EditorDocument, PathBuf)>,
    /// The root module's completed editor document.
    pub(crate) editor_document: Option<EditorDocument>,
    /// Whether the unit's own Rust crate is analyzed after its Incan bodies are checked, which reads them lowered.
    pub(crate) analyzes_rust: bool,
}

impl CheckObservation {
    /// An observation that reports what `entry` reaches, or every module without one, and with `document` the editor
    /// document of the unit's root module, or of `document_module` when one is named.
    pub(crate) fn new(entry: Option<CheckSelection>, document: bool, document_module: Option<PathBuf>) -> Self {
        Self {
            entry,
            document,
            document_module: document_module.map(|module| {
                let physical = incan_loaf_names::physical(&module).ok();
                (module, physical)
            }),
            ..Self::default()
        }
    }

    /// Select a library session for a source-module check of program-shaped source. Such a check has no process ABI,
    /// but its Rust crate must still analyze the lowered Incan declarations rather than stop for a missing main.
    /// Library and test units retain their existing native contracts.
    pub(crate) fn native_analysis_kind(&self, kind: incan_driver::unit::UnitKind) -> incan_driver::unit::UnitKind {
        use incan_driver::unit::UnitKind;
        match (&self.entry, kind) {
            (Some(CheckSelection::Module(_)), UnitKind::Program) => UnitKind::Library,
            _ => kind,
        }
    }

    /// Project the selected contract to entry-signature validation. Reuse the physical source already resolved by
    /// reach collection; a missing program source is an invalid attempt, never an implicit library contract.
    pub(crate) fn program_entry_check(&self) -> Result<incan_driver::unit::ProgramEntryCheck, String> {
        use incan_driver::unit::ProgramEntryCheck;
        match &self.entry {
            Some(CheckSelection::Module(_)) => Ok(ProgramEntryCheck::SourceModule),
            Some(CheckSelection::Program(_)) => self
                .program_source
                .as_ref()
                .map(|source| ProgramEntryCheck::Program(std::sync::Arc::clone(source)))
                .ok_or_else(|| "selected program source was not collected".to_owned()),
            None => Ok(ProgramEntryCheck::Selected),
        }
    }

    /// Record actual checker work for every project module, including work outside a requested entry's reach. Capture
    /// the editor document of `root` or the named document module when requested; resolve the project root once.
    pub(crate) fn observe_module(
        &mut self,
        project_root: &Path,
        root: &Path,
        module: &ParsedModule,
        checker: &TypeChecker,
    ) {
        if self.document
            && self.documents(&module.file_path, root)
            && let Some(tokens) = &module.document_tokens
        {
            self.captured = Some((
                incan_frontend::checked_document::editor_document(module, checker, tokens),
                module.file_path.clone(),
            ));
        }
        let roots = project_roots(&mut self.roots, project_root);
        self.bodies.observe(&roots, module, checker);
    }

    /// Account for header-only restoration in the requested entry's reach. An admitted namespace outside that reach
    /// supplies an interface, without standing in for requested body work. Existing parsed declarations supply names;
    /// no checker, interface payload or executable body is materialized for reporting.
    fn observe_restored_modules<'a>(
        &mut self,
        project_root: &Path,
        modules: impl IntoIterator<Item = &'a ParsedModule>,
    ) {
        let reached = self.reach.as_ref().map(|(_, paths)| paths);
        let roots = project_roots(&mut self.roots, project_root);
        for module in modules {
            if reports_restored_namespace(reached, &module.file_path) {
                self.bodies.observe_restored(&roots, module);
            }
        }
    }

    /// Finish an attempt's observations from the pass's actual admitted namespaces and diagnostics. Partial failed
    /// passes count the namespaces they restored too, before publication filters which products may be kept.
    pub(crate) fn complete_attempt(
        &mut self,
        project_root: &Path,
        session: &CompilationSession,
        modules: &[ParsedModule],
        outcome: &Result<CompilationAnalysis, incan_driver::typecheck::TypecheckFailure>,
    ) {
        match outcome {
            Ok(checked) => self.observe_restored_modules(
                project_root,
                modules.iter().filter(|module| {
                    crate::frontend::source_keys::source_key(project_root, &module.file_path)
                        .is_some_and(|source| checked.lowering_namespace_interface(&source).is_some())
                }),
            ),
            Err(failed) => {
                if let Some(partial) = &failed.partial {
                    self.observe_restored_modules(
                        project_root,
                        modules
                            .iter()
                            .zip(&partial.header_admitted)
                            .filter_map(|(module, admitted)| admitted.as_ref().map(|_| module)),
                    );
                }
            }
        }
        self.complete_document(session, modules, outcome.as_ref().map_err(|failed| &failed.failure));
    }

    /// Derive the requested entry's reach from the collected modules and their imports, once per attempt. Refuses an
    /// entry that is not one of the collected modules. Record its main declaration before analysis, since unrelated
    /// module failures may later be filtered from the report.
    pub(crate) fn reach_from(
        &mut self,
        project_root: &Path,
        modules: &[ParsedModule],
        imports: &SourceModuleImports,
    ) -> Result<(), String> {
        let Some(entry) = &self.entry else {
            return Ok(());
        };
        let selected = project_root.join(entry.path());
        let path = incan_loaf_names::physical(&selected)
            .map_err(|error| format!("cannot resolve entry module {}: {error}", selected.display()))?;
        let index = modules
            .iter()
            .position(|module| crate::frontend::source_keys::same_place(&module.file_path, &path))
            .ok_or_else(|| {
                format!(
                    "entry module {} is not a module of the checked unit",
                    entry.path().display()
                )
            })?;
        let mut reached = BTreeSet::from([modules[index].file_path.clone()]);
        reached.extend(
            imports
                .dependencies(index)
                .iter()
                .map(|&dependency| modules[dependency].file_path.clone()),
        );
        self.missing_entry = matches!(entry, CheckSelection::Program(_))
            && !modules[index].ast.declarations.iter().any(|declaration| {
            matches!(&declaration.node, incan_frontend::ast::Declaration::Function(function) if function.name == "main")
        });
        self.program_source = matches!(entry, CheckSelection::Program(_)).then(|| std::sync::Arc::new(path));
        self.reach = Some((modules[index].path_segments.clone(), reached));
        Ok(())
    }

    /// Keep the diagnostics this check reports: all of them without a requested entry, else those in the files it
    /// reaches.
    pub(crate) fn retain_reported(&self, diagnostics: &mut Vec<CliDiagnostic>) {
        if let Some((_, reached)) = &self.reach {
            diagnostics.retain(|diagnostic| reached.contains(Path::new(&diagnostic.file_path)));
        }
    }

    /// The module whose editor document the check reports, if it reports one: the named document module, else `root`.
    pub(crate) fn document_module(&self, root: &Path) -> Option<PathBuf> {
        if !self.document {
            return None;
        }
        Some(match &self.document_module {
            Some((given, _)) => given.clone(),
            None => root.to_path_buf(),
        })
    }

    /// Whether `file` is the module whose editor document the check reports: the named document module, else `root`.
    fn documents(&self, file: &Path, root: &Path) -> bool {
        match &self.document_module {
            Some((given, physical)) => file == given || physical.as_deref() == Some(file),
            None => file == root,
        }
    }

    /// Complete the captured editor document once checking has passed (`checked`) or been refused (`failure`): the
    /// document is the authored one when the refusal names the module it documents.
    pub(crate) fn complete_document(
        &mut self,
        session: &CompilationSession,
        modules: &[ParsedModule],
        outcome: Result<&CompilationAnalysis, &CliDiagnosticFailure>,
    ) {
        let Some((mut document, documented)) = self.captured.take() else {
            return;
        };
        let failed = match outcome {
            Ok(analysis) => {
                if let Some(info) = analysis.type_info_for_path(&documented) {
                    incan_frontend::checked_document::append_stored_callable_previews(
                        &mut document,
                        info,
                        analysis.stored_callable_contracts(),
                        session.loaves(),
                    );
                }
                false
            }
            Err(failure) => failure
                .diagnostics
                .iter()
                .any(|diagnostic| Path::new(&diagnostic.file_path) == documented),
        };
        self.editor_document = Some(incan_driver::check::complete_editor_document(
            document, session, modules, failed,
        ));
    }

    /// The selected module owns a missing-entry diagnostic; an absent selection cannot require an entry.
    pub(crate) fn selected_path(&self) -> Option<&Path> {
        self.entry.as_ref().map(CheckSelection::path)
    }

    /// The module path of the requested entry, once its reach is known.
    pub(crate) fn entry_module(&self) -> Option<&[String]> {
        self.reach.as_ref().map(|(module, _)| module.as_slice())
    }
}

/// Only the requested entry's import reach counts as inferred body restoration; actual checker work is always counted.
fn reports_restored_namespace(reached: Option<&BTreeSet<PathBuf>>, path: &Path) -> bool {
    reached.is_none_or(|paths| paths.contains(path))
}

/// Resolve the project's physical spelling once for this observation, sharing it between checked and restored modules.
/// Returned paths borrow the observation's owned roots, never a transient caller path.
fn project_roots<'a>(roots: &'a mut Option<(PathBuf, Option<PathBuf>)>, project_root: &Path) -> Vec<&'a Path> {
    let (given, resolved) = roots.get_or_insert_with(|| {
        (
            project_root.to_path_buf(),
            incan_loaf_names::physical(project_root).ok(),
        )
    });
    let mut paths = vec![given.as_path()];
    paths.extend(resolved.as_deref());
    paths
}

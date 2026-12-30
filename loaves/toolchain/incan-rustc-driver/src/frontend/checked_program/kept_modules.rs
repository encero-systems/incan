//! Preserve eligible modules from a failed pass so later requests can restore their checking.
//!
//! A module is eligible only when it neither failed nor read a failed module. Checks publish checking pairs; builds
//! also prepare Body IR from that pass. Publication is best effort: refused retention leaves the original diagnostic
//! result unchanged.

use std::sync::Arc;

use incan_driver::diagnostics::{CliDiagnosticFailure, module_file_name};
use incan_driver::modules::SourceModuleImports;
use incan_driver::typecheck::TypecheckedModules;

use super::{
    AnalyzedAttempt, AttemptObservers, AttemptRequest, BTreeSet, BodyPreparation, CompilationSession, PublishedAttempt,
    published_attempt,
};

/// What a failed analysis leaves: its session, its modules and the observers that saw each checked module.
pub(super) struct KeptModules<'a> {
    pub(super) session: CompilationSession,
    pub(super) modules: Vec<incan_frontend::ParsedModule>,
    pub(super) native_documentation: crate::spans::NativeDocumentation,
    pub(super) observers: AttemptObservers,
    pub(super) imports: &'a SourceModuleImports,
    pub(super) entry_path: &'a std::path::Path,
}

impl KeptModules<'_> {
    /// Publish the checked output of the modules that neither failed nor read a failed module. Keeping is best
    /// effort and fails closed: a step that refuses the kept modules publishes nothing, and the check's own failure
    /// is reported either way.
    pub(super) fn publish(
        self,
        request: &AttemptRequest<'_>,
        graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
        collects_codegraph: bool,
        partial: TypecheckedModules,
        failure: &CliDiagnosticFailure,
    ) {
        if !self.observers.graph_body_output.enabled() {
            return;
        }
        let Some(kept) = kept_modules(&self.modules, self.imports, &partial, failure) else {
            return;
        };
        if let Err(reason) = self.publish_kept(request, graph_body_records, collects_codegraph, partial, &kept) {
            tracing::debug!(target: "incan::invocation", %reason, "a failed check kept no checked module");
        }
    }

    /// Publish the kept modules' analysis, preparing executable inputs only for a build.
    fn publish_kept(
        mut self,
        request: &AttemptRequest<'_>,
        graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
        collects_codegraph: bool,
        partial: TypecheckedModules,
        kept: &[bool],
    ) -> Result<(), String> {
        let project_root = &request.unit.project_root;
        let sources = self
            .modules
            .iter()
            .zip(kept)
            .filter(|(_, keep)| **keep)
            .filter_map(|(module, _)| crate::frontend::source_keys::source_key(project_root, &module.file_path))
            .collect::<BTreeSet<_>>();
        self.observers.graph_body_output.retain_modules(&sources);
        let modules = self
            .modules
            .into_iter()
            .zip(kept)
            .filter(|(_, keep)| **keep)
            .map(|(module, _)| module)
            .collect::<Vec<_>>();
        // A library's manifest describes its root; without the root the kept modules publish no manifest.
        let entry = match modules.iter().position(|module| module.file_path == self.entry_path) {
            Some(entry) => entry,
            None => {
                self.observers.publication = None;
                0
            }
        };
        let imports = Arc::new(SourceModuleImports::new(&modules, self.session.own_standard_package()));
        let checked = partial.retain_modules(kept);
        let analysis = self
            .session
            .analysis_from_checked(&modules, imports, collects_codegraph, checked);
        let mut analyzed = AnalyzedAttempt {
            session: self.session,
            modules,
            native_documentation: self.native_documentation,
            tests: Vec::new(),
            observers: self.observers,
            analysis,
            entry,
        };
        if request.stops_after_checking() {
            analyzed
                .session
                .check_analysis_inputs(&analyzed.modules, &mut analyzed.analysis)
                .map_err(|failure| request.receipt.diagnostic(failure).render())?;
            analyzed
                .observers
                .publish_checking(graph_body_records, &analyzed.modules)?;
            return Ok(());
        }
        let BodyPreparation::Ready(inputs) = analyzed.prepare_body_inputs(request).map_err(String::from)? else {
            return Err("the kept modules read a namespace that must be checked again".into());
        };
        match published_attempt(request, graph_body_records, analyzed, inputs, collects_codegraph)
            .map_err(String::from)?
        {
            PublishedAttempt::Published(_) => Ok(()),
            PublishedAttempt::Reopen(_) => {
                Err("the kept modules read an owner that changed or a refused restore".into())
            }
        }
    }
}

/// Which modules a failed pass keeps: those that neither failed nor read, directly or not, a failed module. A
/// module with C bindings is not kept, since the pass verifies its bindings only when every module checks. `None`
/// when a diagnostic names no module of the unit, or when no module is kept.
fn kept_modules(
    modules: &[incan_frontend::ParsedModule],
    imports: &SourceModuleImports,
    partial: &TypecheckedModules,
    failure: &CliDiagnosticFailure,
) -> Option<Vec<bool>> {
    let files = modules.iter().map(module_file_name).collect::<Vec<_>>();
    let mut failed = partial
        .type_infos
        .iter()
        .map(|info| !info.c_abi.bindings.is_empty())
        .collect::<Vec<_>>();
    if failed.len() != modules.len() {
        return None;
    }
    for diagnostic in &failure.diagnostics {
        let module = files.iter().position(|file| *file == diagnostic.file_path)?;
        failed[module] = true;
    }
    // A reader of a failed module fails with it; each round adds readers until none is left.
    let mut changed = true;
    while changed {
        changed = false;
        for module in 0..modules.len() {
            if !failed[module]
                && imports
                    .dependencies(module)
                    .iter()
                    .any(|&dependency| failed[dependency])
            {
                failed[module] = true;
                changed = true;
            }
        }
    }
    let kept = failed.into_iter().map(|failed| !failed).collect::<Vec<_>>();
    kept.iter().any(|keep| *keep).then_some(kept)
}

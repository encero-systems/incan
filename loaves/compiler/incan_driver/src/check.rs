//! Checking one described unit (DD-0008), and the stable diagnostic report it produces.
//!
//! Checking reads imported Loaf artifacts and runs admitted vocabulary expansion before ordinary typechecking.
//! Callers render the returned report; collection, retained expansion errors and checking stay in this driver.
//!
//! A check reuses checked bodies per owner exactly as a build does: the engine's graph-selected records are installed
//! in the session, and the check reports which top-level function bodies it restored and which it checked afresh.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use incan_frontend::checked_document;
use incan_frontend::checker_records::GraphBodyRecords;
use incan_frontend::diagnostics::{self, DiagnosticPhase, StableDiagnostic};
use incan_frontend::editor_document::EditorDocument;
use incan_frontend::parsed_module::ParsedModule;
use incan_frontend::typechecker::TypeChecker;
use incan_loaf_names::{is_unaddressable, physical, portable};
use serde::{Deserialize, Serialize};

use crate::diagnostics::{CliDiagnostic, CliDiagnosticFailure};
use crate::error::{CliError, CliResult};
use crate::modules::{SourceModuleImports, collect_modules_detailed_with_session};
use crate::session::{CompilationSession, RustFactsSetup, imported_rust_paths};
use crate::unit::{UnitDescription, UnitKind};

mod editor_document;
pub use editor_document::{editor_callable_signature, editor_loaves};
#[cfg(test)]
mod editor_document_tests;
#[cfg(test)]
mod library_reach_tests;
#[cfg(test)]
mod rust_record_tests;

/// Schema of the check's body report, the sidecar an engine reads to count a check's body work.
pub const CHECKED_BODIES_SCHEMA: &str = "incan.checked-bodies/1";

/// The top-level function bodies of one check's project modules: restored from a selected record, or checked afresh.
#[derive(Debug, Clone, Default)]
pub struct CheckedBodies {
    /// Each project module, in first-observation order. A module refused before checking contributes nothing.
    pub modules: Vec<ModuleBodies>,
    /// The request's module positions and checked ordinals, preserving distinct overloads without rescanning modules.
    observed_modules: BTreeMap<String, ModuleBodyWork>,
}

/// One immutable module's observation slot and the declarations this request checked in any attempt.
#[derive(Debug, Clone)]
struct ModuleBodyWork {
    position: usize,
    checked: BTreeSet<usize>,
}

/// One project module's top-level function bodies, by name.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ModuleBodies {
    /// The module's source path relative to the project root.
    pub module: String,
    /// Functions whose statements this check checked.
    pub checked: Vec<String>,
    /// Functions whose checked bodies this check restored from a selected record.
    pub reused: Vec<String>,
}

impl CheckedBodies {
    /// Record one checked module's top-level functions. An owner checked by any attempt of this request remains checked
    /// even if a later attempt restores the record the earlier attempt produced.
    pub fn observe(&mut self, project_roots: &[&Path], module: &ParsedModule, checker: &TypeChecker) {
        self.record_module(project_roots, module, |span| checker.restored_body_record(span));
    }

    /// Record the top-level functions of a namespace the compiler actually admitted whole. Offered pages alone do not
    /// authorize this observation, and an earlier fresh check in this request still wins over restoration.
    pub fn observe_restored(&mut self, project_roots: &[&Path], module: &ParsedModule) {
        self.record_module(project_roots, module, |_| true);
    }

    /// Classify the immutable request's declarations once per observation, retaining earlier checked work by ordinal.
    /// Project-relative module identities keep dependencies out of the report and merge repeated attempts.
    fn record_module(
        &mut self,
        project_roots: &[&Path],
        module: &ParsedModule,
        mut restored: impl FnMut(incan_frontend::ast::Span) -> bool,
    ) {
        let Some(relative) = project_roots
            .iter()
            .find_map(|root| module.file_path.strip_prefix(root).ok())
        else {
            return;
        };
        let name = portable(relative);
        let position = self.modules.len();
        let work = self
            .observed_modules
            .entry(name.clone())
            .or_insert_with(|| ModuleBodyWork {
                position,
                checked: BTreeSet::new(),
            });
        let mut bodies = ModuleBodies {
            module: name,
            ..ModuleBodies::default()
        };
        for (ordinal, declaration) in module.ast.declarations.iter().enumerate() {
            if let incan_frontend::ast::Declaration::Function(function) = &declaration.node {
                if !restored(declaration.span) {
                    work.checked.insert(ordinal);
                }
                if work.checked.contains(&ordinal) {
                    bodies.checked.push(function.name.clone());
                } else {
                    bodies.reused.push(function.name.clone());
                }
            }
        }
        match self.modules.get_mut(work.position) {
            Some(known) => *known = bodies,
            None => self.modules.push(bodies),
        }
    }

    /// The `incan.checked-bodies/1` report: totals, then each module's functions.
    pub fn to_json(&self) -> CliResult<String> {
        let checked: usize = self.modules.iter().map(|module| module.checked.len()).sum();
        let reused: usize = self.modules.iter().map(|module| module.reused.len()).sum();
        serde_json::to_string(&serde_json::json!({
            "schema": CHECKED_BODIES_SCHEMA,
            "checked": checked,
            "reused": reused,
            "modules": self.modules,
        }))
        .map_err(|error| CliError::failure(error.to_string()))
    }
}

/// One check's presentation: its typed report as JSON, its human message and its warnings.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckOutput {
    /// Exact public JSON report, absent only when checking failed before producing a diagnostic report.
    pub json: Option<String>,
    /// Original human failure message, separate from the stable public JSON schema.
    pub human_message: Option<String>,
    /// Original command exit status; warnings alone leave this at zero.
    pub exit_code: i32,
    /// Existing formatted warnings, in production order, for this client's stderr only.
    pub warnings: Vec<String>,
    /// Whether unchanged inputs reproduce exactly this outcome: a passing check or one refused by source
    /// diagnostics, never an import, resource or tooling failure.
    pub reproducible: bool,
}

/// Check one unit with the engine's selected body records, capturing the warnings it prints alongside its report.
/// Returns the presentation and the bodies the check restored or checked.
pub fn check_unit(
    unit: &UnitDescription,
    rust: &RustFactsSetup,
    records: GraphBodyRecords,
) -> CliResult<(CheckOutput, CheckedBodies)> {
    check_unit_with_document(unit, rust, records, false)
}

/// Check one unit as [`check_unit`] does. With `document`, the report also carries the editor document of the unit's
/// root module, which is then checked by its own checker even where a namespace header could stand for it.
pub fn check_unit_with_document(
    unit: &UnitDescription,
    rust: &RustFactsSetup,
    records: GraphBodyRecords,
    document: bool,
) -> CliResult<(CheckOutput, CheckedBodies)> {
    let (result, warnings) = crate::diagnostics::capture_warning_output(|| {
        check_report_observed(unit, rust, records, &mut |_, _| {}, document)
    });
    match result {
        Ok(report) => Ok((report.presentation(warnings)?, report.bodies)),
        Err(error) => Ok((
            CheckOutput::refused(error.message, error.exit_code.0, warnings),
            CheckedBodies::default(),
        )),
    }
}

impl CheckOutput {
    /// The presentation of a check that ended before any diagnostic report existed: its message and status, never
    /// reproducible.
    pub fn refused(message: String, exit_code: i32, warnings: Vec<String>) -> Self {
        Self {
            json: None,
            human_message: Some(message),
            exit_code,
            warnings,
            reproducible: false,
        }
    }
}

/// Complete the editor document captured from the root module's checker with what the session that checked it knows;
/// `failed` says the module's own check reported an error, so the document is the authored one.
pub fn complete_editor_document(
    document: EditorDocument,
    session: &CompilationSession,
    modules: &[ParsedModule],
    failed: bool,
) -> EditorDocument {
    editor_document::complete(document, session, modules, failed)
}

/// Schema version for the `incan check` report envelope.
///
/// Deliberately separate from [`incan_frontend::diagnostics::DIAGNOSTIC_SCHEMA_VERSION`], which versions the
/// `StableDiagnostic` payload itself. Version 2 changed only this envelope — `diagnostics` now carries non-fatal
/// warnings alongside errors, so `ok` means "no error-severity diagnostics" rather than "no diagnostics at all".
/// Bumping the payload constant instead would have falsely signaled a payload contract change.
pub(crate) const CHECK_REPORT_SCHEMA_VERSION: u32 = 2;

/// One complete typecheck result, retained independently from CLI rendering so workspace orchestration can emit one
/// coherent machine-readable report for several members.
#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticReport {
    schema_version: u32,
    /// Whether typechecking found no error-severity diagnostics.
    ///
    /// Warnings do not clear this flag: a successful check with warnings reports `ok: true` and a non-empty
    /// `diagnostics` array, mirroring the process exit code.
    ok: bool,
    diagnostics: Vec<StableDiagnostic>,
    #[serde(skip_serializing)]
    human_message: Option<String>,
    /// Whether unchanged inputs reproduce this report; never part of the public JSON report.
    #[serde(skip_serializing)]
    reproducible: bool,
    /// The project's top-level function bodies this check restored or checked; never part of the public JSON report.
    #[serde(skip_serializing)]
    bodies: CheckedBodies,
    /// What the check established about its root module, for the editor: present only when the check was asked for
    /// it and reached that module's checker.
    #[serde(skip_serializing_if = "Option::is_none")]
    editor_document: Option<EditorDocument>,
}

/// Check one unit without rendering the result: its stable diagnostics, warnings included, and whether it passed.
/// `records` are the engine's graph-selected checked bodies; an owner they hold is restored instead of checked.
pub fn check_report(
    unit: &UnitDescription,
    rust: &RustFactsSetup,
    records: GraphBodyRecords,
) -> CliResult<DiagnosticReport> {
    check_report_observed(unit, rust, records, &mut |_, _| {}, false)
}

/// Inspect completed semantic products in the same project and provider environment that performed the check.
/// With `document`, the report carries the root module's editor document.
fn check_report_observed(
    unit: &UnitDescription,
    rust: &RustFactsSetup,
    records: GraphBodyRecords,
    observe: &mut dyn FnMut(&ParsedModule, &TypeChecker),
    document: bool,
) -> CliResult<DiagnosticReport> {
    let _trace = tracing::trace_span!(target: "incan::invocation", "incan_driver::check_pipeline").entered();
    // Opening supplied record sets reads artifacts, so storage failures stay retryable.
    let import_failure = |error: CliError| DiagnosticReport {
        reproducible: false,
        ..diagnostic_report_from_failure(CliDiagnosticFailure::single(
            unit.source.to_string_lossy(),
            "",
            diagnostics::CompileError::new(error.to_string(), incan_frontend::ast::Span::default()),
            diagnostics::DiagnosticPhase::Import,
        ))
    };
    let mut session = match CompilationSession::new(unit).and_then(|session| session.with_rust_facts(rust)) {
        Ok(session) => session,
        Err(error) => return Ok(import_failure(error)),
    };
    if records.ranked_admission().is_some() && unit.graph_rust_demand.is_some() {
        session.capture_rust_lookup_witnesses(&Default::default());
    }
    session.set_graph_body_records(records);
    session.retain_document_tokens(document);
    // A library is checked as it is built: every module of its source root, imported by its root or not, so a check
    // reports what the build would refuse.
    let collected = if unit.kind == UnitKind::Library {
        crate::modules::collect_library_modules_detailed_with_session(unit.source.clone(), &session)
    } else {
        collect_modules_detailed_with_session(unit.source.clone(), &session)
    };
    let modules = match collected {
        Ok(modules) => modules,
        Err(failure) => return Ok(diagnostic_report_from_failure(failure)),
    };
    let rust_paths = imported_rust_paths(&modules);
    if let Err(error) = session.resolve_rust_facts_for(&rust_paths) {
        return Ok(import_failure(error));
    }
    // Module paths are physical; the root is compared as given and resolved, as checked-body publication does.
    let resolved_root = match physical(&unit.project_root) {
        Ok(root) => Some(root),
        Err(error) if is_unaddressable(&error) => return Ok(import_failure(CliError::failure(error.to_string()))),
        Err(_) => None,
    };
    let mut roots = vec![unit.project_root.as_path()];
    roots.extend(resolved_root.as_deref());
    let mut bodies = CheckedBodies::default();
    let imports = Arc::new(SourceModuleImports::new(&modules, session.own_standard_package()));
    let observed = document
        .then(|| modules.iter().position(|module| module.file_path == unit.source))
        .flatten();
    let mut captured = None;
    let typecheck = session
        .typecheck_unit(
            &modules,
            None,
            &imports,
            &mut |module, checker, _| {
                bodies.observe(&roots, module, checker);
                observe(module, checker);
                if observed.is_some_and(|index| std::ptr::eq(module, &modules[index]))
                    && let Some(tokens) = &module.document_tokens
                {
                    captured = Some(checked_document::editor_document(module, checker, tokens));
                }
            },
            crate::typecheck::TypecheckOutput::Diagnostics { observed },
        )
        .and_then(|mut checked| {
            for (module, header) in modules.iter().zip(&checked.header_admitted) {
                if header.is_some() {
                    bodies.observe_restored(&roots, module);
                }
            }
            if let Some(index) = observed
                && let Some(document) = &mut captured
            {
                checked_document::append_stored_callable_previews(
                    document,
                    &checked.type_infos[index],
                    &checked.stored_callable_contracts,
                    session.loaves(),
                );
            }
            let warnings = std::mem::take(&mut checked.warnings);
            let result: Result<(), CliDiagnosticFailure> = (|| {
                session.check_receiver_inheritance(&modules, &checked)?;
                if !checked.callable_inputs.is_empty() {
                    let analysis = session.analysis_from_checked(&modules, imports, false, checked);
                    crate::body_ir::check_callable_inputs(&modules, &analysis, &session)?;
                }
                Ok(())
            })();
            match result {
                Ok(()) => Ok(warnings),
                Err(mut failure) => {
                    failure.warnings = warnings;
                    Err(failure)
                }
            }
        });
    Ok(finish_observed_report(
        typecheck,
        captured.zip(observed),
        &session,
        &modules,
        bodies,
    ))
}

/// Attach observations only after callable and receiver validation end.
fn finish_observed_report(
    typecheck: Result<Vec<CliDiagnostic>, CliDiagnosticFailure>,
    captured: Option<(EditorDocument, usize)>,
    session: &CompilationSession,
    modules: &[ParsedModule],
    bodies: CheckedBodies,
) -> DiagnosticReport {
    let warnings = match &typecheck {
        Ok(warnings) => warnings,
        Err(failure) => &failure.warnings,
    };
    for warning in warnings
        .iter()
        .filter(|warning| warning.phase != DiagnosticPhase::Parse)
    {
        crate::diagnostics::render_module_warnings(
            &warning.file_path,
            &warning.source,
            std::slice::from_ref(&warning.error),
        );
    }
    let editor_document = captured.map(|(captured, index)| {
        let root = modules[index].file_path.as_path();
        let failed = typecheck.as_ref().err().is_some_and(|failure| {
            failure
                .diagnostics
                .iter()
                .any(|diagnostic| Path::new(&diagnostic.file_path) == root)
        });
        editor_document::complete(captured, session, modules, failed)
    });
    let mut report = match typecheck {
        Ok(warnings) => DiagnosticReport {
            schema_version: CHECK_REPORT_SCHEMA_VERSION,
            ok: true,
            diagnostics: stable_diagnostics_from(&warnings),
            human_message: None,
            reproducible: true,
            bodies: CheckedBodies::default(),
            editor_document: None,
        },
        Err(failure) => diagnostic_report_from_failure(failure),
    };
    report.bodies = bodies;
    report.editor_document = editor_document;
    report
}

/// Evaluate one ranked callable with the unit's live declarations and the settled summaries in its read envelope.
pub fn ranked_reader(
    unit: &UnitDescription,
    rust: &RustFactsSetup,
    records: GraphBodyRecords,
    module: &str,
    identity: &str,
    summaries: std::collections::BTreeSet<String>,
) -> CliResult<incan_frontend::checker_records::CheckedOwnerRecordFields> {
    use incan_frontend::checker_records::{CheckedOwnerRecordOutput, checked_ranked_record_output};
    let source = unit.project_root.join(module);
    let mut selected = None;
    let mut statement_entries = 0;
    let exact = records.for_ranked_owner(identity, summaries);
    let report = check_report_observed(
        unit,
        rust,
        exact.clone(),
        &mut |current, checker| {
            statement_entries += checker.check_work().body_local_checks;
            if current.file_path == source {
                selected = Some(checked_ranked_record_output(
                    &current.ast,
                    checker,
                    &current.path_segments,
                    identity,
                ));
            }
        },
        false,
    )?;
    let admission = exact.ranked_admission();
    if !report.ok {
        return Err(CliError::failure(report.human_message.unwrap_or_else(|| {
            format!("ranked checker refused: {:?}", report.diagnostics)
        })));
    }
    if admission != Some((1, false, false)) || statement_entries != 1 {
        return Err(CliError::failure(format!(
            "ranked reader has invalid statement-entry evidence: {admission:?}, {statement_entries} physical body entries"
        )));
    }
    let mut outputs = selected
        .ok_or_else(|| CliError::failure("ranked checker did not visit the certified module"))?
        .map_err(CliError::failure)?;
    if outputs.len() != 1 {
        return Err(CliError::failure("ranked checker did not select one exact callable"));
    }
    match outputs.pop() {
        Some(CheckedOwnerRecordOutput::Value(fields)) if fields.identity == identity => Ok(fields),
        Some(CheckedOwnerRecordOutput::Fallback(refusal)) => Err(CliError::failure(format!(
            "ranked owner is a full-source fallback: {}",
            refusal.reason
        ))),
        _ => Err(CliError::failure(
            "ranked checker did not produce the requested stable identity",
        )),
    }
}

/// Project collected CLI diagnostics into their stable machine-readable form, preserving input order.
///
/// Shared by the success and failure paths so warnings and errors are projected identically — the only thing that
/// distinguishes them in the payload is the `severity` each one already carries.
pub(crate) fn stable_diagnostics_from(collected: &[CliDiagnostic]) -> Vec<StableDiagnostic> {
    collected
        .iter()
        .map(|diagnostic| {
            diagnostics::stable_diagnostic(
                &diagnostic.file_path,
                &diagnostic.source,
                &diagnostic.error,
                diagnostic.phase,
            )
        })
        .collect()
}

impl DiagnosticReport {
    /// The report of a check that passed, with the warnings it gathered and the bodies it observed.
    pub fn passed(warnings: &[CliDiagnostic], bodies: CheckedBodies) -> Self {
        Self {
            schema_version: CHECK_REPORT_SCHEMA_VERSION,
            ok: true,
            diagnostics: stable_diagnostics_from(warnings),
            human_message: None,
            reproducible: true,
            bodies,
            editor_document: None,
        }
    }

    /// The report of a check refused by source diagnostics, with the bodies it observed before the refusal.
    pub fn refused(failure: CliDiagnosticFailure, bodies: CheckedBodies) -> Self {
        Self {
            bodies,
            ..diagnostic_report_from_failure(failure)
        }
    }

    /// Append the native session's diagnostics without changing the report envelope or re-rendering its console
    /// output. Native refusals are never replayable; the mixed source reader has not certified native replay.
    /// `failure` preserves the native invocation's refusal message without rendering its diagnostics twice.
    pub fn with_native_diagnostics(mut self, diagnostics: Vec<StableDiagnostic>, failure: Option<String>) -> Self {
        let source_error = diagnostics.iter().any(|diagnostic| diagnostic.severity == "error");
        self.ok &= failure.is_none() && !source_error;
        self.diagnostics.extend(diagnostics);
        self.reproducible &= failure.is_none() && !source_error;
        if self.human_message.is_none() {
            self.human_message = failure;
        }
        self
    }

    /// This report with the editor document of the unit's root module.
    pub fn with_editor_document(self, editor_document: Option<EditorDocument>) -> Self {
        Self {
            editor_document,
            ..self
        }
    }

    /// The bodies this check restored or checked, which its sidecar reports.
    pub fn into_bodies(self) -> CheckedBodies {
        self.bodies
    }

    /// The command presentation of this report: its JSON text, its human message, its status and `warnings`, the
    /// formatted warnings the check printed.
    pub fn presentation(&self, warnings: Vec<String>) -> CliResult<CheckOutput> {
        Ok(CheckOutput {
            json: Some(serde_json::to_string_pretty(self).map_err(|error| CliError::failure(error.to_string()))?),
            human_message: self.human_message.clone(),
            exit_code: if self.ok { 0 } else { 1 },
            warnings,
            reproducible: self.reproducible,
        })
    }
}

/// Build the machine-readable check report for a failed collection or typecheck pass.
///
/// Reports the failure's errors together with any warnings gathered before it, so a file that has both does not
/// hide the warning behind the error. The human message stays errors-only: warnings were already printed to
/// stderr as they were produced.
fn diagnostic_report_from_failure(failure: CliDiagnosticFailure) -> DiagnosticReport {
    let human_message = failure.render_human();
    // Errors first, then any warnings gathered before the failure, so a file with both reports both.
    let mut diagnostics = stable_diagnostics_from(&failure.diagnostics);
    diagnostics.extend(stable_diagnostics_from(&failure.warnings));
    DiagnosticReport {
        schema_version: CHECK_REPORT_SCHEMA_VERSION,
        ok: false,
        diagnostics,
        human_message: Some(human_message),
        reproducible: failure.reproducible(),
        bodies: CheckedBodies::default(),
        editor_document: None,
    }
}

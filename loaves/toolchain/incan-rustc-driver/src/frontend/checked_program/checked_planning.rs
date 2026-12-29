//! Hand the one checked attempt's owned bodies to planning publication without assembling a native program.

use super::{
    AnalyzedAttempt, AttemptRequest, BodyPreparation, CheckFailure, CheckedAttempt, PublishedAttempt, published_attempt,
};

/// Authored modules and exact source texts still owned by the successful check; dependency bodies are released.
pub(in crate::frontend) struct CheckedPlanning {
    /// Authored modules in the checked attempt's source order; dependency modules are excluded.
    pub(in crate::frontend) modules: Vec<incan_semantics_core::body_ir::BodyIrModule>,
    /// Physical source paths aligned with `modules`.
    pub(in crate::frontend) files: Vec<String>,
    /// Exact captured source texts aligned with `modules`, moved out of the parsed modules.
    pub(in crate::frontend) sources: Vec<String>,
    /// Checked owner identities and witnesses eligible for namespace planning frames.
    pub(in crate::frontend) owners: Vec<(incan_semantics_core::CompilerNodeId, String)>,
}

/// Validate source diagnostics, then publish checking alone or pass this attempt's bodies to its requested companions.
/// No entry completion, native code generation or second analysis occurs on this branch.
pub(super) fn checked_analysis(
    request: &AttemptRequest<'_>,
    records: &incan_frontend::checker_records::GraphBodyRecords,
    mut analyzed: AnalyzedAttempt,
) -> Result<CheckedAttempt, CheckFailure> {
    if !records.publishes_namespace_planning() || request.graph_body_output.is_none() {
        analyzed
            .session
            .check_analysis_inputs(&analyzed.modules, &mut analyzed.analysis)
            .map_err(|failure| request.receipt.diagnostic(failure))?;
        if let Some(observation) = request.observation {
            observation.borrow_mut().warnings = analyzed.analysis.take_warnings();
        }
        analyzed.observers.publish_checking(records, &analyzed.modules)?;
        analyzed
            .session
            .loaves()
            .validate_demands()
            .map_err(|error| error.to_string())?;
        return Ok(CheckedAttempt::Checked(None));
    }
    let inputs = match analyzed.prepare_body_inputs(request)? {
        BodyPreparation::Ready(inputs) => inputs,
        BodyPreparation::ReopenNamespaces(sources) => {
            return Ok(CheckedAttempt::ReopenNamespaces(
                sources,
                analyzed.observers.body_evaluations,
            ));
        }
    };
    match published_attempt(request, records, analyzed, inputs, false)? {
        PublishedAttempt::Reopen(reopened) => Ok(reopened),
        PublishedAttempt::Published(published) => {
            let super::PublishedParts {
                session,
                modules,
                mut program,
                checked,
                ..
            } = *published;
            session.loaves().validate_demands().map_err(|error| error.to_string())?;
            let own = program.loaf_modules;
            Ok(CheckedAttempt::Checked(Some(CheckedPlanning {
                modules: program.bodies.split_off(own),
                files: program.files.split_off(own),
                sources: modules.into_iter().map(|module| module.source).collect(),
                owners: checked.cacheable_bodies,
            })))
        }
    }
}

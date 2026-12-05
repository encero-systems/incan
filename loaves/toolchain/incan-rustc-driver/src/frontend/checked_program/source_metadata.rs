//! Finish the metadata consumer's checked library report before native validation or Body IR.

use std::path::Path;

use incan_driver::inspect::codegraph::collect_checked_unit_codegraph;
use incan_driver::loaf_publication::{CheckedVocabularyReport, PublicationFacts};
use incan_driver::session::{CompilationAnalysis, CompilationSession, RustFactsSetup};
use incan_driver::unit::UnitDescription;
use incan_frontend::library_manifest::LibraryManifest;
use incan_frontend::parsed_module::ParsedModule;

use super::attempt::source_metadata_attempt;
use super::{AttemptRequest, RefusalReceipt};

/// A source interface with checked declarations and graph, without an executable surface.
pub(in crate::frontend) struct CheckedSourceMetadata {
    pub(in crate::frontend) manifest: LibraryManifest,
    pub(in crate::frontend) vocabulary: CheckedVocabularyReport,
    pub(in crate::frontend) graph: Vec<u8>,
}

/// Check the library once without retained native compilation products, then return its source report.
pub(in crate::frontend) fn checked_source_metadata(
    unit: &UnitDescription,
    rust: &RustFactsSetup,
    inspection: bool,
) -> Result<CheckedSourceMetadata, String> {
    if unit.checked_context.is_some() {
        return Err("checked source metadata cannot use a native callable context".into());
    }
    let receipt = RefusalReceipt(None);
    let request = AttemptRequest {
        unit,
        rust,
        resident: false,
        receipt: &receipt,
        graph_body_output: None,
        collect_codegraph: true,
        inspection,
        checked_metadata: true,
    };
    source_metadata_attempt(&request)
}

/// Finish the manifest and project its source graph from the same visit. Body digests belong to compilation.
pub(super) fn finish(
    session: &CompilationSession,
    path: &Path,
    modules: &[ParsedModule],
    analysis: &CompilationAnalysis,
    publication: Option<PublicationFacts>,
) -> Result<CheckedSourceMetadata, String> {
    let unit = session.unit();
    let entry = modules
        .iter()
        .find(|module| module.file_path == path)
        .ok_or("entry module is missing")?;
    let publication = publication
        .ok_or("checked source metadata requires a library publication")?
        .library_publication(modules, entry, unit, analysis, &session.contract_model_bundles)
        .map_err(|error| error.to_string())?;
    let vocabulary = publication
        .checked_vocabulary
        .ok_or("checked source metadata requires a vocabulary report")?;
    let records = collect_checked_unit_codegraph(unit, session, modules, analysis, &mut []);
    let graph =
        incan_codegraph::artifact::encode_graph(&records, &unit.project_root).map_err(|error| error.to_string())?;
    session.loaves().validate_demands().map_err(|error| error.to_string())?;
    Ok(CheckedSourceMetadata {
        manifest: publication.manifest,
        vocabulary,
        graph,
    })
}

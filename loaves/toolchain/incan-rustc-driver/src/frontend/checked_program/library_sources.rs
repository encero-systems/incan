//! Choose the library source set and matching checked publication for one attempt.

use super::{
    CompilationSession, ParsedModule, Path, PublicationFacts, RefusalReceipt, UnitKind,
    collect_modules_detailed_with_session,
};
use incan_driver::modules::collect_library_modules_detailed_with_vocabulary_source;

/// Pass the same selected vocabulary entry to source collection and publication capture.
pub(super) fn collect_attempt(
    path: &Path,
    session: &CompilationSession,
    receipt: &RefusalReceipt,
    inspection: bool,
    checked_metadata: bool,
) -> Result<(Vec<ParsedModule>, Option<PublicationFacts>), String> {
    let unit = session.unit();
    if unit.kind != UnitKind::Library {
        let modules = collect_modules_detailed_with_session(path.to_path_buf(), session)
            .map_err(|failure| receipt.diagnostic(failure))?;
        return Ok((modules, None));
    }
    let selected = if checked_metadata {
        PublicationFacts::checked_vocabulary_source(unit).map_err(|error| error.to_string())?
    } else {
        None
    };
    let modules =
        collect_library_modules_detailed_with_vocabulary_source(path.to_path_buf(), session, selected.as_deref())
            .map_err(|failure| receipt.diagnostic(failure))?;
    let mut publication = PublicationFacts::new(&unit.package).for_inspection(inspection);
    if checked_metadata {
        publication = publication.for_checked_metadata(selected, session.loaves());
    }
    Ok((modules, Some(publication)))
}

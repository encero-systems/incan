//! Choose the library source set and matching checked publication for one attempt.

use super::{
    CheckFailure, CompilationSession, ParsedModule, Path, PublicationFacts, RefusalReceipt, UnitKind,
    collect_modules_detailed_with_session,
};
use incan_driver::modules::{collect_library_modules_detailed_with_vocabulary_source, collect_source_metadata_modules};

/// Collect the checked library and include its declared vocabulary entry when reporting source metadata.
pub(super) fn collect_attempt(
    path: &Path,
    session: &CompilationSession,
    receipt: &RefusalReceipt,
    inspection: bool,
    checked_metadata: bool,
) -> Result<(Vec<ParsedModule>, Option<PublicationFacts>), CheckFailure> {
    let unit = session.unit();
    if unit.kind != UnitKind::Library {
        let modules = collect_modules_detailed_with_session(path.to_path_buf(), session)
            .map_err(|failure| receipt.diagnostic(failure))?;
        return Ok((modules, None));
    }
    let selected = if checked_metadata {
        PublicationFacts::selected_vocabulary_source(unit).map_err(|error| error.to_string())?
    } else {
        None
    };
    let modules = if checked_metadata {
        collect_source_metadata_modules(path.to_path_buf(), session, selected.as_deref())
    } else {
        collect_library_modules_detailed_with_vocabulary_source(path.to_path_buf(), session, None)
    }
    .map_err(|failure| receipt.diagnostic(failure))?;
    let mut publication = PublicationFacts::new(&unit.package).for_inspection(inspection);
    if checked_metadata {
        publication = publication.for_checked_metadata();
    }
    Ok((modules, Some(publication)))
}

/// Bind the authored ledger's digest to each checked module's actual source before publication owns the records.
pub(super) fn authored_declaration_sources(
    unit: &super::UnitDescription,
    modules: &[ParsedModule],
) -> Result<incan_frontend::library_manifest::compiler_records::AuthoredDeclarationSources, String> {
    use incan_frontend::library_manifest::compiler_records::{AuthoredDeclarationSources, AuthoredSource};
    use incan_frontend::module::canonicalize_source_module_segments;
    use sha2::{Digest, Sha256};

    let Some(inputs) = &unit.authored_source_inputs else {
        return Ok(AuthoredDeclarationSources::new());
    };
    let mut admitted = AuthoredDeclarationSources::new();
    for module in modules {
        let path =
            crate::frontend::source_keys::source_key(&unit.project_root, &module.file_path).ok_or_else(|| {
                format!(
                    "checked source is outside the declaring Loaf: {}",
                    module.file_path.display()
                )
            })?;
        let expected = inputs
            .get(&path)
            .ok_or_else(|| format!("checked source has no authored input receipt: {path}"))?;
        if Sha256::digest(module.source.as_bytes()).as_slice() != expected {
            return Err(format!(
                "checked source differs from the selected authored input: {path}"
            ));
        }
        let name = canonicalize_source_module_segments(&module.path_segments);
        let source = AuthoredSource {
            path: path.clone(),
            digest: *expected,
        };
        if admitted.insert(name, source).is_some() {
            return Err(format!("checked authored module is supplied more than once: {path}"));
        }
    }
    Ok(admitted)
}

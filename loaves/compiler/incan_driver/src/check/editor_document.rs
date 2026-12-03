//! The editor document a check returns for its unit's root module: what that module's checker established, completed
//! with the session's active features and parse context and with the files its identities point into.

use std::path::{Path, PathBuf};

use incan_frontend::checked_document::editor_loaves::{editor_loaves as loaf_index, loaves_digest};
use incan_frontend::editor_document::{DeclarationSource, EditorDocument, ParseContext};
use incan_frontend::editor_loaves::EditorLoaves;
use incan_frontend::parsed_module::ParsedModule;
use incan_semantics_core::SymbolOrigin;

use crate::error::{CliError, CliResult};
use crate::session::CompilationSession;
use crate::unit::UnitDescription;

/// Complete a captured document from the session that checked it. `failed` says the module's own check reported an
/// error, so the document is the authored one.
pub(super) fn complete(
    mut document: EditorDocument,
    session: &CompilationSession,
    modules: &[ParsedModule],
    failed: bool,
) -> EditorDocument {
    document.active_features = session.active_features.iter().cloned().collect();
    document.parse_context = ParseContext {
        vocab: session
            .library_imported_vocab
            .iter()
            .map(|(name, registrations)| (name.clone(), registrations.clone()))
            .collect(),
        dsl_surfaces: session
            .library_imported_dsl_surfaces
            .iter()
            .map(|(name, surfaces)| (name.clone(), surfaces.clone()))
            .collect(),
    };
    document.sources = declaration_sources(session, modules);
    document.loaves_digest = loaves_digest(session.loaves());
    if failed { document.into_authored() } else { document }
}

/// The editor's Loaf index of a unit: every Loaf its compilation reaches, with the digest its editor documents name.
pub fn editor_loaves(unit: &UnitDescription) -> CliResult<EditorLoaves> {
    let session = CompilationSession::new(unit)?;
    let loaves = loaf_index(session.loaves());
    session
        .loaves()
        .validate_demands()
        .map_err(|error| CliError::failure(error.to_string()))?;
    Ok(loaves)
}

/// The files identities point into, named as the check's diagnostics name files: every collected module, and every
/// published module of a Loaf whose sources sit beside its artifacts.
///
/// A Loaf without its sources adds nothing: a declaration span from its manifest is no offset into any file the editor
/// could open.
fn declaration_sources(session: &CompilationSession, modules: &[ParsedModule]) -> Vec<DeclarationSource> {
    let unit = session.unit();
    let mut sources = modules
        .iter()
        .map(|module| DeclarationSource {
            origin: SymbolOrigin::Module(module.path_segments.clone()),
            path: module.file_path.to_string_lossy().into_owned(),
        })
        .collect::<Vec<_>>();
    for entry in session.loaves().entries() {
        let Some(root) = unit
            .loaves
            .iter()
            .find(|loaf| loaf.key == entry.key && loaf.name == entry.artifact.name)
            .and_then(|loaf| loaf.source_root.as_deref())
        else {
            continue;
        };
        let manifest = &entry.artifact.manifest;
        let Some(api) = manifest.contract_metadata.api.as_ref() else {
            continue;
        };
        for module in &api.modules {
            if let Some(path) = package_source_path(root, &module.module_path) {
                sources.push(DeclarationSource {
                    origin: SymbolOrigin::Package {
                        library: manifest.name.clone(),
                        module_path: module.module_path.clone(),
                    },
                    path: path.to_string_lossy().into_owned(),
                });
            }
        }
    }
    sources.sort();
    sources.dedup();
    sources
}

/// The source file of a published module below a Loaf's source root, when it is there.
fn package_source_path(root: &Path, module_path: &[String]) -> Option<PathBuf> {
    if module_path == ["main"] && root.join("lib.incn").is_file() {
        return root.join("lib.incn").canonicalize().ok();
    }
    let joined = module_path
        .iter()
        .fold(root.to_path_buf(), |path, segment| path.join(segment));
    [
        joined.with_extension("incn"),
        joined.join("mod.incn"),
        joined.join("__init__.incn"),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())
    .map(|path| path.canonicalize().unwrap_or(path))
}

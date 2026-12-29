//! Seed the ordinary library collection and any selected checked vocabulary source.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use incan_frontend::module::logical_module_segments_from_file;
use incan_frontend::registry_metadata::LIBRARY_REGISTRY_ENTRY_MODULE;
use incan_loaf_names::physical_or_unresolved;
use incan_semantics_core::source_modules::source_module_candidates;

use crate::error::{CliError, CliResult};
use crate::session::CompilationSession;
use crate::sources::collect_incan_source_files;

/// Build the validated source set for canonical library publication.
///
/// A standard package publishes only the modules under the `std.*` roots its policy assigns it.
/// Checked publication supplies the validated canonical vocabulary source it shares with the checker.
pub fn library_source_seeds(
    path: &Path,
    session: &CompilationSession,
    selected_vocabulary_source: Option<&Path>,
) -> CliResult<Vec<(PathBuf, String, Vec<String>)>> {
    source_seeds(
        path,
        session,
        selected_vocabulary_source,
        vec![LIBRARY_REGISTRY_ENTRY_MODULE.to_owned()],
    )
}

/// Keep the selected source's authored module identity when checking its API instead of publishing a library.
pub(super) fn metadata_source_seeds(
    path: &Path,
    session: &CompilationSession,
    selected_vocabulary_source: Option<&Path>,
) -> CliResult<Vec<(PathBuf, String, Vec<String>)>> {
    source_seeds(
        path,
        session,
        selected_vocabulary_source,
        super::entry_module_segments(session, path),
    )
}

/// Discover each source once under the consumer's entry identity, sharing layout precedence and exclusions.
fn source_seeds(
    path: &Path,
    session: &CompilationSession,
    selected_vocabulary_source: Option<&Path>,
    root: Vec<String>,
) -> CliResult<Vec<(PathBuf, String, Vec<String>)>> {
    // ---- Source discovery and exclusions ----
    let mut source_files = Vec::new();
    collect_incan_source_files(&session.source_root, &mut source_files).map_err(|error| {
        CliError::failure(format!(
            "failed to discover library source modules under {}: {error}",
            session.source_root.display()
        ))
    })?;
    source_files.sort();

    let entry_path = physical_or_unresolved(path).map_err(refused_seed)?;
    let own_roots = session
        .own_standard_package()
        .map(|policy| policy.namespace_roots.as_slice());
    // A project's shared library omits the sources its description excludes: the project's test modules.
    let excluded = session
        .unit()
        .excluded_sources
        .iter()
        .map(|source| physical_or_unresolved(source).map_err(refused_seed))
        .collect::<CliResult<BTreeSet<_>>>()?;
    // ---- One identity per selected source ----
    let mut logical_sources = BTreeMap::from([(root.clone(), 0)]);
    let mut seeds = vec![(path.to_path_buf(), root.join("_"), root)];
    for source_file in source_files {
        let canonical = physical_or_unresolved(&source_file).map_err(refused_seed)?;
        if canonical == entry_path || excluded.contains(&canonical) {
            continue;
        }
        let Some(path_segments) = logical_module_segments_from_file(&session.source_root, &source_file) else {
            continue;
        };
        if own_roots.is_some_and(|roots| path_segments.first().is_none_or(|root| !roots.contains(&root.as_str()))) {
            continue;
        }
        if let Some(&index) = logical_sources.get(&path_segments) {
            let existing = &mut seeds[index].0;
            if prefer_library_source(&session.source_root, &path_segments, existing, &canonical)? {
                *existing = canonical;
            }
        } else {
            logical_sources.insert(path_segments.clone(), seeds.len());
            seeds.push((canonical, path_segments.join("_"), path_segments));
        }
    }
    // ---- Declared vocabulary source ----
    let Some(selected_source) = selected_vocabulary_source else {
        return Ok(seeds);
    };
    if selected_source == entry_path.as_path()
        || seeds
            .iter()
            .skip(1)
            .any(|(file, _, _)| file.as_path() == selected_source)
    {
        return Ok(seeds);
    }

    let path_segments = logical_module_segments_from_file(&session.source_root, selected_source)
        .or_else(|| logical_module_segments_from_file(&session.unit().project_root, selected_source))
        .filter(|segments| !segments.is_empty())
        .ok_or_else(|| {
            CliError::failure(format!(
                "cannot name the selected vocabulary source {} as a library module",
                selected_source.display()
            ))
        })?;
    // The manifest declares this entry, so a standard package seeds it outside its namespace roots as any Loaf does.
    if excluded.contains(selected_source) {
        return Err(CliError::failure(format!(
            "selected vocabulary source {} is excluded from the library",
            selected_source.display()
        )));
    }
    let existing = logical_sources
        .get(&path_segments)
        .map(|&index| seeds[index].0.as_path());
    if let Some(existing) = existing {
        return Err(duplicate_library_module(existing, selected_source, &path_segments));
    }
    seeds.push((selected_source.to_path_buf(), path_segments.join("_"), path_segments));
    Ok(seeds)
}

/// Rank competing authored files only when both belong to the ordinary layouts for their shared module.
fn prefer_library_source(root: &Path, segments: &[String], existing: &Path, source: &Path) -> CliResult<bool> {
    if segments.is_empty() {
        return Err(duplicate_library_module(existing, source, segments));
    }
    let root = physical_or_unresolved(root).map_err(refused_seed)?;
    let module = segments.iter().fold(root, |path, segment| path.join(segment));
    let candidates = source_module_candidates(&module);
    let earlier = candidates.iter().position(|candidate| candidate == existing);
    let later = candidates.iter().position(|candidate| candidate == source);
    match (earlier, later) {
        (Some(existing_rank), Some(source_rank)) => Ok(source_rank < existing_rank),
        _ => Err(duplicate_library_module(existing, source, segments)),
    }
}

/// The refusal for two sources that resolve to one library module, naming both sources and the module.
fn duplicate_library_module(existing: &Path, source: &Path, path_segments: &[String]) -> CliError {
    CliError::failure(format!(
        "{} and {} both resolve to library module `{}`; use either a module file or a directory entrypoint",
        existing.display(),
        source.display(),
        path_segments.join(".")
    ))
}

/// A library source whose path Windows cannot address plainly is refused, naming the component.
fn refused_seed(error: std::io::Error) -> CliError {
    CliError::failure(format!("cannot seed the library: {error}"))
}

#[cfg(test)]
mod tests {
    use super::{library_source_seeds, metadata_source_seeds, prefer_library_source};
    use crate::modules::source_surface_tests::unit;
    use crate::modules::{collect_source_graph_reads, project_library_entry};
    use crate::session::CompilationSession;
    use crate::unit::UnitKind;
    use incan_frontend::ast::{Declaration, ImportKind};
    use incan_frontend::registry_metadata::LIBRARY_REGISTRY_ENTRY_MODULE;
    use std::fs;

    /// Library and inspected source roots share layout precedence while retaining their distinct entry identities.
    #[test]
    fn published_library_seeds_follow_import_precedence() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = tempfile::tempdir()?;
        let root = incan_loaf_names::physical(scratch.path())?;
        let module = ["helper".to_owned()];
        let direct_short = root.join("helper.incn");
        let direct_long = root.join("helper.incan");
        let directory_entry = root.join("helper/mod.incn");
        assert!(prefer_library_source(&root, &module, &direct_long, &direct_short)?);
        assert!(prefer_library_source(&root, &module, &directory_entry, &direct_long)?);
        assert!(!prefer_library_source(&root, &module, &direct_short, &direct_long)?);
        assert!(prefer_library_source(&root, &module, &direct_short, &root.join("helper/prelude.incn")).is_err());

        // ---- The authored root shares ordinary layout precedence ----
        let sources = root.join("src");
        fs::create_dir(&sources)?;
        let entry = sources.join("lib.incn");
        fs::write(&entry, "pub def answer() -> int:\n    return 42\n")?;
        fs::write(sources.join("lib.incan"), "pub def other() -> int:\n    return 1\n")?;
        let test = sources.join("test_main.incn");
        fs::write(&test, "from lib import answer\nimport lib\nimport lib as answers\n")?;
        let mut library = unit(&root)?;
        library.kind = UnitKind::Library;
        library.source = entry.clone();
        library.excluded_sources = vec![test.clone()];
        let session = CompilationSession::for_formatting(&library).map_err(|error| error.message)?;
        let seeds = library_source_seeds(&entry, &session, None).map_err(|error| error.message)?;
        assert_eq!(seeds.len(), 1, "competing root layouts created a second root");
        assert_eq!(seeds[0].0, entry);
        assert_eq!(seeds[0].2, [LIBRARY_REGISTRY_ENTRY_MODULE]);

        // ---- Linked imports reuse the published package namespace ----
        library.kind = UnitKind::Test;
        library.source = test;
        library.project_library = Some("app_project_library".to_owned());
        let session = CompilationSession::for_formatting(&library).map_err(|error| error.message)?;
        assert_eq!(project_library_entry(&session)?, Some(entry.clone()));
        let (reads, collected) = collect_source_graph_reads(library.source.clone(), &session);
        let collected = collected.map_err(|error| error.render_human())?;
        assert_eq!(collected.len(), 1);
        assert!(
            !reads.read.contains(&entry),
            "the test compiled its provider's root again"
        );
        assert_eq!(collected[0].ast.declarations.len(), 3);
        let mut aliases = Vec::new();
        for declaration in &collected[0].ast.declarations {
            let Declaration::Import(import) = &declaration.node else {
                return Err("the linked root fixture acquired a non-import declaration".into());
            };
            aliases.push(import.alias.as_deref());
            match &import.kind {
                ImportKind::PubFrom { path, .. } | ImportKind::PubLibrary { path, .. } => assert!(path.is_empty()),
                _ => return Err("the provider entry import was not linked".into()),
            }
        }
        assert_eq!(aliases, [None, Some("lib"), Some("answers")]);

        // ---- Source inspection retains distinct authored entry identities ----
        let main = sources.join("main.incn");
        fs::write(&main, "pub const LIMIT: int = 3\n")?;
        library.kind = UnitKind::Library;
        library.source = main.clone();
        library.project_library = None;
        let session = CompilationSession::for_formatting(&library).map_err(|error| error.message)?;
        let seeds = metadata_source_seeds(&main, &session, None).map_err(|error| error.message)?;
        assert_eq!(seeds.len(), 2);
        assert_eq!(seeds[0].0, main);
        assert_eq!(seeds[0].2, ["main"]);
        assert!(seeds.iter().any(|(file, _, path)| file == &entry && path == &["lib"]));
        let modules = crate::modules::collect_source_metadata_modules(main, &session, None)
            .map_err(|error| error.render_human())?;
        assert_eq!(
            modules.last().map(|module| module.path_segments.as_slice()),
            Some(&["main".to_owned()][..])
        );
        assert!(
            modules
                .iter()
                .any(|module| module.file_path == entry && module.path_segments == ["lib"])
        );
        Ok(())
    }
}

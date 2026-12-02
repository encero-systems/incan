//! Seed the ordinary library collection and any selected checked vocabulary source.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use incan_frontend::module::{canonicalize_library_declaration_module_path, logical_module_segments_from_file};

use crate::error::{CliError, CliResult};
use crate::session::CompilationSession;
use crate::sources::collect_incan_source_files;

use super::is_unselected_package_entrypoint;

/// Build the single validated source set used by checked and unprojected library publication.
///
/// A standard package publishes only the modules under the `std.*` roots its policy assigns it.
/// Checked publication supplies the validated canonical vocabulary source it shares with the checker.
pub fn library_source_seeds(
    path: &Path,
    session: &CompilationSession,
    selected_vocabulary_source: Option<&Path>,
) -> CliResult<Vec<(PathBuf, String, Vec<String>)>> {
    let mut source_files = Vec::new();
    collect_incan_source_files(&session.source_root, &mut source_files).map_err(|error| {
        CliError::failure(format!(
            "failed to discover library source modules under {}: {error}",
            session.source_root.display()
        ))
    })?;
    source_files.sort();

    let entry_path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let own_roots = session
        .own_standard_package()
        .map(|policy| policy.namespace_roots.as_slice());
    // A project's shared library omits the sources its description excludes: the project's test modules.
    let excluded = session
        .unit()
        .excluded_sources
        .iter()
        .map(|source| source.canonicalize().unwrap_or_else(|_| source.clone()))
        .collect::<BTreeSet<_>>();
    let mut logical_sources = BTreeMap::<Vec<String>, PathBuf>::new();
    let mut seeds = vec![(path.to_path_buf(), "main".to_string(), vec!["main".to_string()])];
    for source_file in source_files {
        let canonical = source_file.canonicalize().unwrap_or_else(|_| source_file.clone());
        if canonical == entry_path || excluded.contains(&canonical) {
            continue;
        }
        let Some(path_segments) = logical_module_segments_from_file(&session.source_root, &source_file) else {
            continue;
        };
        if is_unselected_package_entrypoint(&session.source_root, &source_file, &entry_path) {
            continue;
        }
        if own_roots.is_some_and(|roots| path_segments.first().is_none_or(|root| !roots.contains(&root.as_str()))) {
            continue;
        }
        if let Some(existing) = logical_sources.insert(path_segments.clone(), canonical.clone()) {
            return Err(duplicate_library_module(&existing, &canonical, &path_segments));
        }
        seeds.push((canonical, path_segments.join("_"), path_segments));
    }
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
    if excluded.contains(selected_source)
        || own_roots.is_some_and(|roots| path_segments.first().is_none_or(|root| !roots.contains(&root.as_str())))
    {
        return Err(CliError::failure(format!(
            "selected vocabulary source {} is excluded from the library",
            selected_source.display()
        )));
    }
    let existing = if canonicalize_library_declaration_module_path(&path_segments) == ["lib"] {
        Some(entry_path.as_path())
    } else {
        logical_sources.get(&path_segments).map(PathBuf::as_path)
    };
    if let Some(existing) = existing {
        return Err(duplicate_library_module(existing, selected_source, &path_segments));
    }
    seeds.push((selected_source.to_path_buf(), path_segments.join("_"), path_segments));
    Ok(seeds)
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

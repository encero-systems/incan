//! Preserve the documentation selected by checked and retained signature queries.

use internal_models_native::library_fact_archive::SIGNATURE_DOCUMENTATION_FILE;
use internal_models_native::signature_documentation_records::{self, SignatureDocumentationPage, SourceSignatureRead};
use std::collections::BTreeSet;
use std::path::Path;

use incan_frontend::checker_records::GraphBodyRecords;
use incan_frontend::typechecker::TypeCheckInfo;

/// Keep one checked module's observed values, allocating read sets only when it asks for documentation.
pub(super) fn observe(reads: &mut SignatureDocumentationPage, root: &Path, file: &Path, info: &TypeCheckInfo) {
    let Some(module) = crate::frontend::source_keys::source_key(root, file) else {
        return;
    };
    let published = info.signature_documentation_reads().cloned().collect::<BTreeSet<_>>();
    if !published.is_empty() {
        reads.published.entry(module.clone()).or_default().extend(published);
    }
    let source = info
        .source_signature_documentation_reads()
        .map(|(source, owner)| SourceSignatureRead {
            source: source.clone(),
            owner: owner.clone(),
            revision: None,
        })
        .collect::<BTreeSet<_>>();
    if !source.is_empty() {
        reads.sources.entry(module).or_default().extend(source);
    }
}

/// Bind fresh reads and just the namespaces actually admitted from the supplied graph pages.
pub(super) fn encode(
    mut reads: SignatureDocumentationPage,
    modules: &[incan_frontend::ParsedModule],
    root: &Path,
    retained: &BTreeSet<String>,
    graph: &GraphBodyRecords,
) -> Result<Option<Vec<u8>>, String> {
    // Resolve fresh logical selectors using this compilation's actual source graph, never a path guessed by Oven.
    let sources = modules
        .iter()
        .filter_map(|module| {
            let logical = if module.path_segments.is_empty() {
                ".".into()
            } else {
                module.path_segments.join("/")
            };
            Some((
                logical,
                crate::frontend::source_keys::source_key(root, &module.file_path)?,
            ))
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    for selected in reads.sources.values_mut() {
        let mut resolved = BTreeSet::new();
        for mut read in std::mem::take(selected) {
            read.source = sources
                .get(&read.source)
                .ok_or_else(|| format!("source signature module is missing: {}", read.source))?
                .clone();
            resolved.insert(read);
        }
        *selected = resolved;
    }
    for name in retained {
        if let Some(selected) = graph.restored_signature_documentation(name) {
            reads
                .published
                .entry(name.clone())
                .or_default()
                .extend(selected.iter().cloned());
        }
        if let Some(selected) = graph.restored_source_signature_documentation(name) {
            reads
                .sources
                .entry(name.clone())
                .or_default()
                .extend(selected.iter().cloned());
        }
    }
    if reads.published.is_empty() && reads.sources.is_empty() {
        return Ok(None);
    }
    signature_documentation_records::encode_page(&reads.published, &reads.sources).map(Some)
}

/// Read the graph-authenticated batch that accompanies offered namespace pages.
pub(super) fn selected(directory: &Path) -> Result<SignatureDocumentationPage, String> {
    let path = directory.join(SIGNATURE_DOCUMENTATION_FILE);
    let metadata = match path.metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(SignatureDocumentationPage::default()),
        Err(error) => return Err(format!("cannot inspect {}: {error}", path.display())),
    };
    if !metadata.is_file() || metadata.len() > 64 * 1024 * 1024 {
        return Err(format!("invalid signature documentation page {}", path.display()));
    }
    let bytes = std::fs::read(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    signature_documentation_records::decode(&bytes)
        .map_err(|error| format!("invalid signature documentation page {}: {error}", path.display()))
}

/// Attach the same proof to this request's checked or native output, when any signature query read a publication.
pub(super) fn write(directory: &Path, encoded: Option<&[u8]>) -> Result<(), String> {
    if let Some(bytes) = encoded {
        let path = directory.join(SIGNATURE_DOCUMENTATION_FILE);
        std::fs::write(&path, bytes).map_err(|error| format!("cannot publish {}: {error}", path.display()))?;
    }
    Ok(())
}

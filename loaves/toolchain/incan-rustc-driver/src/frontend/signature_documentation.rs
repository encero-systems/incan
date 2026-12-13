//! Preserve the documentation selected by checked and retained signature queries.

use internal_models_native::library_fact_archive::{SIGNATURE_DOCUMENTATION_FILE, SignatureDocumentation};
use std::collections::BTreeSet;
use std::path::Path;

use incan_frontend::checker_records::GraphBodyRecords;
use incan_frontend::typechecker::TypeCheckInfo;

/// Keep one checked module's observed values, doing no allocation when it asks for no published documentation.
pub(super) fn observe(reads: &mut SignatureDocumentation, root: &Path, file: &Path, info: &TypeCheckInfo) {
    let mut selected = info.signature_documentation_reads().peekable();
    if selected.peek().is_none() {
        return;
    }
    let Ok(module) = file.strip_prefix(root) else { return };
    reads
        .entry(module.to_string_lossy().into_owned())
        .or_default()
        .extend(selected.cloned());
}

/// Bind fresh reads and just the namespaces actually admitted from the supplied graph pages.
pub(super) fn encode(
    mut reads: SignatureDocumentation,
    retained: &BTreeSet<String>,
    graph: &GraphBodyRecords,
) -> Result<Option<Vec<u8>>, String> {
    for name in retained {
        if let Some(selected) = graph.restored_signature_documentation(name) {
            reads.entry(name.clone()).or_default().extend(selected.iter().cloned());
        }
    }
    if reads.is_empty() {
        return Ok(None);
    }
    serde_json::to_vec(&reads).map(Some).map_err(|error| error.to_string())
}

/// Read the graph-authenticated batch that accompanies offered namespace pages.
pub(super) fn selected(directory: &Path) -> Result<SignatureDocumentation, String> {
    let path = directory.join(SIGNATURE_DOCUMENTATION_FILE);
    let metadata = match path.metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(SignatureDocumentation::new()),
        Err(error) => return Err(format!("cannot inspect {}: {error}", path.display())),
    };
    if !metadata.is_file() || metadata.len() > 64 * 1024 * 1024 {
        return Err(format!("invalid signature documentation page {}", path.display()));
    }
    let bytes = std::fs::read(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    serde_json::from_slice(&bytes)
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

/// Keep each code line and its columns in the rustc source map while dropping unused documentation prose.
/// The native plan still contains any documentation that the program materialized through reflection.
pub(super) fn native_source(source: String, mut documentation: Vec<incan_frontend::ast::Span>) -> String {
    documentation.sort_unstable_by_key(|span| (span.start, span.end));
    let mut previous = 0;
    let mut positioned = String::new();
    for span in documentation {
        let Some(text) = source.get(span.start..span.end) else {
            continue;
        };
        if span.start < previous || !text.starts_with(['"', '\'']) {
            continue;
        }
        positioned.push_str(&source[previous..span.start]);
        positioned.push_str("\"\"");
        positioned.extend(text.chars().filter(|ch| matches!(ch, '\r' | '\n')));
        previous = span.end;
    }
    if previous == 0 {
        return source;
    }
    positioned.push_str(&source[previous..]);
    positioned
}

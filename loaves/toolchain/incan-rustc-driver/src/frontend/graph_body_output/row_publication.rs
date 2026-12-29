//! Atomic publication of compiler rows and their typed source bindings.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use super::project_source_modules_filename;
use incan_semantics_core::body_ir::EncodedIdentityScope;

/// Write an independently bounded row per file and expose the directory only after every row succeeds.
pub(super) fn publish_rows(
    path: &Path,
    import_order: Option<Vec<u8>>,
    methods: Option<Vec<u8>>,
    scopes: BTreeMap<String, Arc<EncodedIdentityScope>>,
    project_source_modules: Option<BTreeMap<String, String>>,
    write_rows: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let parent = path.parent().ok_or("compiled graph output has no parent directory")?;
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("cannot create compiled graph output {}: {error}", parent.display()))?;
    let staging = tempfile::Builder::new()
        .prefix("compiled-output-")
        .tempdir_in(parent)
        .map_err(|error| format!("cannot create compiled graph output {}: {error}", path.display()))?;
    let temporary = staging.path();

    // ---- Typed source and checker companions ----
    if let Some(modules) = project_source_modules {
        let page = temporary.join(project_source_modules_filename());
        let encoded = internal_models::encode_project_source_modules(&internal_models::ProjectSourceModules {
            modules: modules.into_iter().collect(),
        })?;
        std::fs::write(&page, encoded).map_err(|error| format!("cannot write {}: {error}", page.display()))?;
    }
    if let Some(bytes) = import_order {
        let page = temporary.join("import-closures.crumb");
        std::fs::write(&page, bytes)
            .map_err(|error| format!("cannot write compiler import closure {}: {error}", page.display()))?;
    }
    if let Some(bytes) = methods {
        let page = temporary.join("method-lookups.crumb");
        std::fs::write(&page, bytes).map_err(|error| format!("cannot write {}: {error}", page.display()))?;
    }

    // ---- Independently addressed executable scopes ----
    if !scopes.is_empty() {
        let directory = temporary.join("executable-scopes");
        std::fs::create_dir(&directory).map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
        for (digest, value) in scopes {
            let page = directory.join(format!("{digest}.crumb"));
            std::fs::write(&page, value.as_slice())
                .map_err(|error| format!("cannot write {}: {error}", page.display()))?;
        }
    }

    // ---- Complete rows before the atomic directory publication ----
    write_rows(temporary)?;
    crate::adapter::rename_staged(temporary, path)
        .map_err(|error| format!("cannot publish compiled graph output {}: {error}", path.display()))
}

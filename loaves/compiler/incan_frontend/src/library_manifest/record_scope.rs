//! The directory-to-record namespace shared by installed record export and every compiler reader.

use std::borrow::Cow;
use std::path::Path;

/// The selected library's record namespace and whether it belongs to the standard contribution roster.
pub struct RecordScope<'a> {
    /// A standard profile, or the immutable registry entry that owns this library's records.
    pub namespace: Cow<'a, str>,
    /// Only packages immediately under the standard `loaves` directory contribute to its profile catalog.
    pub standard: bool,
}

/// Derive a portable selection namespace without opening publications or parsing registry state.
///
/// Registry libraries keep their physical `registry/entries/ENTRY/artifacts` placement on every route. Their
/// immutable entry owns the namespace, so neither the leaf `artifacts` nor an unrelated standard profile can
/// select their records. Ordinary libraries keep their immediate profile component. The exporter uses this same
/// rule over a plain-file view; consumers use it over the installed library directory.
pub fn record_scope(directory: &Path) -> Result<RecordScope<'_>, String> {
    let profile = component(directory)?;
    if let Some(entry) = directory.parent()
        && profile == "artifacts"
        && entry
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == "entries")
        && entry
            .parent()
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .is_some_and(|name| name == "registry")
    {
        return Ok(RecordScope {
            namespace: Cow::Owned(format!("registry-{}", component(entry)?)),
            standard: false,
        });
    }
    let standard = directory
        .parent()
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .is_some_and(|name| name == "loaves")
        && matches!(profile, "debug" | "release");
    Ok(RecordScope {
        namespace: Cow::Borrowed(profile),
        standard,
    })
}

/// Refuse an absent or non-Unicode directory component before it can enter a compiler-record key.
fn component(directory: &Path) -> Result<&str, String> {
    directory.file_name().and_then(|name| name.to_str())
        .ok_or_else(|| format!("OVEN-ADMISSION-NAMESPACE: library directory `{}` has no UTF-8 name; install the entry under a portable directory name", directory.display()))
}

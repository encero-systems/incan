//! The authored file layouts that can define one source module.

use std::path::{Path, PathBuf};

const SHORT_EXTENSION: &str = "incn";
const LONG_EXTENSION: &str = "incan";

/// Build the candidate paths for an extensionless logical module path in language search order.
///
/// For each layout (direct file, directory `mod`, directory `__init__`), the short suffix precedes the long one.
/// Callers own existence checks and any probe observations or canonicalization.
pub fn source_module_candidates(module: &Path) -> [PathBuf; 6] {
    [
        module.with_extension(SHORT_EXTENSION),
        module.with_extension(LONG_EXTENSION),
        module.join("mod").with_extension(SHORT_EXTENSION),
        module.join("mod").with_extension(LONG_EXTENSION),
        module.join("__init__").with_extension(SHORT_EXTENSION),
        module.join("__init__").with_extension(LONG_EXTENSION),
    ]
}

/// Expose the same ordered candidates to an Incan caller whose filesystem paths are UTF-8 strings, spelled with `/`
/// between components on every host, so a Windows caller never receives a mix of `\` and `/`.
pub fn source_module_candidate_names(module: &str) -> Vec<String> {
    source_module_candidates(Path::new(module))
        .iter()
        .map(|path| incan_loaf_names::portable(path))
        .collect()
}

/// Whether a path has either authored module source extension.
pub fn is_incan_source(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == SHORT_EXTENSION || extension == LONG_EXTENSION)
}

/// Whether a UTF-8 filename can be an authored module source.
pub fn is_incan_source_name(name: &str) -> bool {
    is_incan_source(Path::new(name))
}

#[cfg(test)]
mod tests {
    use super::source_module_candidate_names;

    /// Candidate names come in import order, each spelled with `/` between components.
    #[test]
    fn candidate_names_are_portable_and_ordered() {
        let names = source_module_candidate_names("src/helper");
        assert_eq!(
            names,
            [
                "src/helper.incn",
                "src/helper.incan",
                "src/helper/mod.incn",
                "src/helper/mod.incan",
                "src/helper/__init__.incn",
                "src/helper/__init__.incan",
            ]
        );
        assert!(names.iter().all(|name| !name.contains('\\')));
    }
}

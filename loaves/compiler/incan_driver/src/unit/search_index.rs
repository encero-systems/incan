//! Verify the exact content-named search-index bytes before adding any directories to a compiled unit.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::{CliError, CliResult};

/// Read only the typed index, bounded at 64 MiB, after authenticating its exact bytes against its content name.
/// Old retained paths are discarded by Oven before a unit selects an index; malformed selected bytes are refused.
pub(super) fn read_search_index(path: &Path) -> CliResult<Vec<PathBuf>> {
    let file = fs::File::open(path).map_err(|error| failed(path, error))?;
    let limit = 64 * 1024 * 1024;
    if file.metadata().map_err(|error| failed(path, error))?.len() > limit {
        return Err(failed(path, "Crumb index exceeds 64 MiB"));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| failed(path, error))?;
    if !u64::try_from(bytes.len()).is_ok_and(|length| length <= limit) {
        return Err(failed(path, "Crumb index exceeds 64 MiB"));
    }
    let named = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default();
    if hex::encode(Sha256::digest(&bytes)) != named {
        return Err(failed(path, "does not match the digest it is named by"));
    }
    internal_models::decode_search_paths(&bytes)
        .map(|paths| paths.into_iter().map(PathBuf::from).collect())
        .map_err(|error| failed(path, error))
}

/// Builds the failure that names the unreadable search index and why it was refused.
fn failed(path: &Path, reason: impl std::fmt::Display) -> CliError {
    CliError::failure(format!("cannot read the search index {}: {reason}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::{Digest, PathBuf, Sha256, fs, read_search_index};

    /// Admit current paths only, preserving exact names, bounds and content authentication.
    #[test]
    fn search_roots_preserve_generation_and_digest() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = tempfile::tempdir()?;
        let roots = vec!["/a path".to_owned(), "/β".to_owned()];
        let expected: Vec<_> = roots.iter().map(PathBuf::from).collect();
        let bytes = internal_models::encode_search_paths(&roots)?;
        let path = scratch.path().join(format!("{:x}.crumb", Sha256::digest(&bytes)));
        fs::write(&path, &bytes)?;
        assert_eq!(read_search_index(&path)?, expected);

        let old = br#"{"schema":"incan.search-index/1","search":["/old"]}"#;
        let legacy = scratch.path().join(format!("{:x}.json", Sha256::digest(&old)));
        fs::write(&legacy, &old)?;
        assert!(read_search_index(&legacy).is_err());
        let crossed = legacy.with_extension("crumb");
        fs::write(&crossed, &old)?;
        assert!(read_search_index(&crossed).is_err());
        fs::write(&path, &old)?;
        assert!(read_search_index(&path).is_err());
        assert!(internal_models::encode_search_paths(&["z".to_owned(), "a".to_owned()]).is_err());
        let truncated = &bytes[..bytes.len() - 1];
        let broken = scratch.path().join(format!("{:x}.crumb", Sha256::digest(truncated)));
        fs::write(&broken, truncated)?;
        assert!(read_search_index(&broken).is_err());
        let oversized = scratch.path().join("oversized.crumb");
        fs::File::create(&oversized)?.set_len(64 * 1024 * 1024 + 1)?;
        assert!(read_search_index(&oversized).is_err());
        Ok(())
    }
}

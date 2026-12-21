//! Read a compiled artifact and retain its content identity only for an unchanged file generation.
//!
//! Records are optional, private toolchain-home accelerators, under the same trusted-home assumption as the driver
//! identity proofs. They do not protect against forged records or filesystem metadata. Parsing and semantic validation
//! still consume the current bytes; missing, corrupt or unwritable records take the full hashing path.

use std::fs::{self, File, Metadata};
use std::io::{self, Read};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use internal_models_native::manifest_cache::{
    encode_source_witness, lock_manifest_cache, manifest_cache_directory, source_witness,
};
use sha2::{Digest, Sha256};

use crate::numeric_conversions::recorded_length;

/// Maximum encoded digest proof size; oversized optional records never bypass the full content hash.
const MAX_DIGEST_RECORD_BYTES: u64 = 8192;

/// Bind retained compiler-specific interpretations to this exact executable generation once per process.
pub(super) fn compiler_generation() -> Option<&'static (PathBuf, Generation)> {
    static COMPILER: OnceLock<Option<(PathBuf, Generation)>> = OnceLock::new();
    COMPILER
        .get_or_init(|| {
            let path = std::env::current_exe().ok()?.canonicalize().ok()?;
            let state = generation(&fs::metadata(&path).ok()?)?;
            Some((path, state))
        })
        .as_ref()
}

/// The generation guards used for a digest, including ctime so restored-mtime edits invalidate it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Generation {
    device: u64,
    inode: u64,
    size: u64,
    mode: u32,
    modified: i64,
    modified_ns: i64,
    changed: i64,
    changed_ns: i64,
}

impl Generation {
    /// Bind the complete observed OS generation and its independent file identity to the cache key.
    pub(super) fn guard(self, key: &[u8]) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(b"incan.loaf-manifest-generation/2");
        hash.update(self.device.to_le_bytes());
        hash.update(self.inode.to_le_bytes());
        hash.update(self.size.to_le_bytes());
        hash.update(self.mode.to_le_bytes());
        hash.update(self.modified.to_le_bytes());
        hash.update(self.modified_ns.to_le_bytes());
        hash.update(self.changed.to_le_bytes());
        hash.update(self.changed_ns.to_le_bytes());
        hash.update(key);
        hash.finalize().into()
    }
}

/// Both source and running compiler must match before restoring any compiler-specific interpretation.
pub(super) fn checked_guard(path: &Path, state: Generation, compiler: &(PathBuf, Generation)) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(state.guard(path.as_os_str().as_encoded_bytes()));
    hash.update(compiler.1.guard(compiler.0.as_os_str().as_encoded_bytes()));
    hash.finalize().into()
}

/// Read current binary bytes under the same generation guards as manifests. A retained digest never bypasses the
/// caller's format validation or its comparison with a manifest-authenticated ABI digest.
pub(super) fn read_bytes(path: &Path) -> io::Result<(Vec<u8>, String)> {
    // ---- Current bytes and their file generation ----
    let canonical = fs::canonicalize(path)?;
    let mut file = File::open(&canonical)?;
    let before = generation(&file.metadata()?);
    let key = format!("{:x}", Sha256::digest(canonical.as_os_str().as_encoded_bytes()));
    let cache = cache_path(&key);
    let retained = before.and_then(|state| cache.as_deref().and_then(|path| retained_digest(path, &key, state)));
    tracing::debug!(target: "incan::invocation", cached = retained.is_some(), path = %path.display(), "Loaf artifact digest");
    let mut content = Vec::new();
    file.read_to_end(&mut content)?;

    // ---- Stable descriptor and path ----
    if let Some(state) = before
        && (generation(&file.metadata()?) != Some(state) || generation(&fs::metadata(path)?) != Some(state))
    {
        return Err(io::Error::other("the manifest changed while its bytes were read"));
    }

    // ---- Retained identity or a fresh content hash ----
    if let Some(digest) = retained {
        return Ok((content, digest));
    }
    let digest = format!("sha256:{:x}", Sha256::digest(&content));
    if let (Some(state), Some(path)) = (before, cache) {
        let _ = store(&path, &canonical, &key, state, &digest);
    }
    Ok((content, digest))
}

/// Observe the same Unix file-generation fields used by the toolchain's identity proofs.
#[cfg(unix)]
pub(super) fn generation(metadata: &Metadata) -> Option<Generation> {
    if !metadata.is_file() {
        return None;
    }
    Some(Generation {
        device: metadata.dev(),
        inode: metadata.ino(),
        size: metadata.len(),
        mode: metadata.mode(),
        modified: metadata.mtime(),
        modified_ns: metadata.mtime_nsec(),
        changed: metadata.ctime(),
        changed_ns: metadata.ctime_nsec(),
    })
}

/// Platforms without these generation guards keep the original content-hashing behavior.
#[cfg(not(unix))]
pub(super) fn generation(_metadata: &Metadata) -> Option<Generation> {
    None
}

#[cfg(test)]
thread_local! {
    static TEST_HOME: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// A focused test's private home for the optional identity, facts and inventory records, for its own thread, until
/// the returned guard drops; the process environment stays untouched.
#[cfg(test)]
pub(super) fn select_test_home(home: &std::path::Path) -> TestHome {
    TEST_HOME.with(|selected| *selected.borrow_mut() = Some(home.to_path_buf()));
    TestHome
}

/// One test's selected home; dropping it leaves the thread with the ordinary home selection.
#[cfg(test)]
pub(super) struct TestHome;

#[cfg(test)]
impl Drop for TestHome {
    fn drop(&mut self) {
        TEST_HOME.with(|selected| *selected.borrow_mut() = None);
    }
}

/// Use an explicit absolute home, or an installed executable's toolchain home; never write into a build directory.
pub(super) fn cache_path(key: &str) -> Option<PathBuf> {
    #[cfg(test)]
    let explicit = TEST_HOME.with(|selected| selected.borrow().clone());
    #[cfg(not(test))]
    let explicit = None;
    let explicit = explicit.or_else(|| {
        std::env::var_os("INCAN_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    });
    let root = explicit.or_else(|| {
        let executable = std::env::current_exe().ok()?;
        let bin = executable.parent()?;
        let root = bin.parent()?;
        (bin.file_name()? == "bin" && root.join("toolchain.json").is_file()).then(|| root.to_owned())
    })?;
    Some(manifest_cache_directory(&root).join(format!("{key}.identity.crumb")))
}

/// An optional private Crumb is selected only by current observations. Legacy filenames are independent.
pub(super) fn read_cache(path: &Path, kind: &str, guard: [u8; 32], maximum: u64) -> Option<(String, Vec<u8>)> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > maximum {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path).ok()?.take(maximum + 1).read_to_end(&mut bytes).ok()?;
    if recorded_length(bytes.len()) > maximum {
        return None;
    }
    let value = internal_models::decode_manifest_cache(&kind.to_owned(), &guard.to_vec(), &bytes).ok()?;
    Some((format!("sha256:{}", hex::encode(value.digest)), value.payload))
}

/// The Incan codec owns verification and framing. Failed optional publication leaves full admission available.
pub(super) fn write_cache(
    path: &Path,
    source: &Path,
    kind: &str,
    guard: [u8; 32],
    digest: &str,
    payload: Vec<u8>,
) -> io::Result<()> {
    let raw = hex::decode(
        digest
            .strip_prefix("sha256:")
            .ok_or_else(|| io::Error::other("missing manifest digest scheme"))?,
    )
    .map_err(io::Error::other)?;
    let bytes = internal_models::encode_manifest_cache(&kind.to_owned(), &guard.to_vec(), &raw, &payload)
        .map_err(io::Error::other)?;
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing manifest cache directory"))?;
    let key = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .and_then(|name| name.split_once('.'))
        .map(|(key, _)| key)
        .ok_or_else(|| io::Error::other("missing manifest cache key"))?;
    fs::create_dir_all(parent)?;
    let _lock = lock_manifest_cache(parent)?;
    let witness = source_witness(parent, key);
    if !witness.is_file() {
        let source = encode_source_witness(source).map_err(io::Error::other)?;
        super::publish_private_record(&witness, &source, "pending")?;
    }
    super::publish_private_record(path, &bytes, "pending")
}

/// Read the content digest retained for the artifact keyed `key`, accepted only from an identity record written under
/// the same file generation. `None` when the record is missing, oversized or stale.
fn retained_digest(path: &Path, key: &str, generation: Generation) -> Option<String> {
    let (digest, _) = read_cache(
        path,
        "identity",
        generation.guard(key.as_bytes()),
        MAX_DIGEST_RECORD_BYTES,
    )?;
    Some(digest)
}

/// Retain `digest` for the artifact keyed `key` under its current file generation, as an identity record with no
/// payload.
fn store(path: &Path, source: &Path, key: &str, generation: Generation, digest: &str) -> io::Result<()> {
    write_cache(
        path,
        source,
        "identity",
        generation.guard(key.as_bytes()),
        digest,
        Vec::new(),
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::{read_bytes, select_test_home};
    use internal_models_native::manifest_cache::{collect_manifest_cache, manifest_cache_directory};
    use std::fs;

    /// A home collection removes the private facts of a deleted path and preserves live paths' retained digests.
    #[test]
    fn manifest_cache_collects_disappeared_paths() -> Result<(), Box<dyn std::error::Error>> {
        let home = tempfile::tempdir()?;
        let source = tempfile::tempdir()?;
        let _selected = select_test_home(home.path());
        let ephemeral = source.path().join("moved.incnlib");
        let live = source.path().join("live.incnlib");
        fs::write(&ephemeral, b"old location")?;
        fs::write(&live, b"still here")?;
        read_bytes(&ephemeral)?;
        let (_, expected) = read_bytes(&live)?;
        let collect = || collect_manifest_cache(home.path().to_str().ok_or("test home is not UTF-8")?);
        assert_eq!(collect()?, (2, 0));
        fs::remove_file(ephemeral)?;
        assert_eq!(collect()?, (1, 2));
        let cache = manifest_cache_directory(home.path());
        let identity = fs::read_dir(cache)?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .find(|entry| entry.file_name().to_string_lossy().ends_with(".identity.crumb"))
            .ok_or("live identity was removed")?;
        let before = identity.metadata()?.modified()?;
        assert_eq!(read_bytes(&live)?.1, expected);
        assert_eq!(identity.metadata()?.modified()?, before);
        assert_eq!(collect()?, (1, 0));
        Ok(())
    }
}

//! Read a compiled artifact and retain its content identity only for an unchanged file generation.
//!
//! Records are optional, private toolchain-home accelerators, under the same trusted-home assumption as the driver
//! identity proofs. They do not protect against forged records or filesystem metadata. Parsing and semantic validation
//! still consume the current bytes; missing, corrupt or unwritable records take the full hashing path.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use internal_models_native::FileStatus;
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
            let state = path_generation(&path).ok()??;
            Some((path, state))
        })
        .as_ref()
}

/// The generation guards used for a digest, including ctime so restored-mtime edits invalidate it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Generation {
    device: u64,
    inode: u64,
    /// The high half of a 128-bit Windows file id; 0 on every other host.
    inode_high: u64,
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
        // Only a Windows id with a high half adds bytes, so every other guard keeps its value.
        if self.inode_high != 0 {
            hash.update(self.inode_high.to_le_bytes());
        }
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
    let before = file_generation(&file)?;
    let key = format!("{:x}", Sha256::digest(canonical.as_os_str().as_encoded_bytes()));
    let cache = cache_path(&key);
    let retained = before.and_then(|state| cache.as_deref().and_then(|path| retained_digest(path, &key, state)));
    tracing::debug!(target: "incan::invocation", cached = retained.is_some(), path = %path.display(), "Loaf artifact digest");
    let mut content = Vec::new();
    file.read_to_end(&mut content)?;

    // ---- Stable descriptor and path ----
    if let Some(state) = before
        && (file_generation(&file)? != Some(state) || path_generation(path)? != Some(state))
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

/// The generation of a regular file from one status observation: the file-generation fields the toolchain's identity
/// proofs use, on every host. Anything but a regular file has none, so its bytes are always hashed.
pub(super) fn generation(status: FileStatus) -> Option<Generation> {
    if !status.regular {
        return None;
    }
    Some(Generation {
        device: status.volume.cast_unsigned(),
        inode: status.file_id.cast_unsigned(),
        inode_high: status.file_id_high.cast_unsigned(),
        size: status.size.cast_unsigned(),
        mode: u32::try_from(status.mode).ok()?,
        modified: status.modified_seconds,
        modified_ns: status.modified_nanos,
        changed: status.changed_seconds,
        changed_ns: status.changed_nanos,
    })
}

/// The generation of the object a path names, following links.
pub(super) fn path_generation(path: &Path) -> io::Result<Option<Generation>> {
    Ok(generation(FileStatus::of_path(path, true)?))
}

/// The generation of the file an open handle refers to.
fn file_generation(file: &File) -> io::Result<Option<Generation>> {
    Ok(generation(FileStatus::of_file(file)?))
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

/// Use an explicit absolute home, or an installed executable's toolchain home; never write into a build directory. A
/// home another user owns has no records here: a compiler started outside Oven's own check of the home neither reads
/// nor writes records in it.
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
    own_home(&root).then(|| manifest_cache_directory(&root).join(format!("{key}.identity.crumb")))
}

/// Whether `home` exists and the user this process runs as owns it, as Oven checks every home: read once per process,
/// whose home does not change while it runs, and on every call in tests, which select their own. A compiler never
/// creates a home: Oven does, and a missing one has no records.
fn own_home(home: &Path) -> bool {
    let checked = || {
        home.is_dir()
            && home
                .to_str()
                .is_some_and(|folder| incan_platform_clock::require_own_folder(folder, "home").is_ok())
    };
    if cfg!(test) {
        return checked();
    }
    static OWNED: OnceLock<bool> = OnceLock::new();
    *OWNED.get_or_init(checked)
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

/// Publish only concrete identity or inventory evidence. Failed optional publication leaves full admission available.
pub(super) fn write_cache(
    path: &Path,
    source: &Path,
    guard: [u8; 32],
    digest: &str,
    inventory: Option<&internal_models::ManifestInventory>,
) -> io::Result<()> {
    let raw = hex::decode(
        digest
            .strip_prefix("sha256:")
            .ok_or_else(|| io::Error::other("missing manifest digest scheme"))?,
    )
    .map_err(io::Error::other)?;
    let bytes = match inventory {
        Some(inventory) => internal_models::encode_manifest_inventory_cache(&guard.to_vec(), &raw, inventory),
        None => internal_models::encode_manifest_identity(&guard.to_vec(), &raw),
    }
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
    write_cache(path, source, generation.guard(key.as_bytes()), digest, None)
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

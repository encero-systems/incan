//! Home-owned lifetime for optional path-manifest identity and inventory records.

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
    time::SystemTime,
};

use internal_models_bindings::{RowRecord, Value};
use sha2::{Digest, Sha256};

use crate::crumb_rows::{ModelField, decode_rows, encode_rows, model_description, required_value};

const SELECTOR: &[u8] = b"lfmsrc\0";
const FIELD: &[u8] = b"path__";
const MAX_WITNESS_BYTES: i64 = 16 * 1024;
const MAX_GROUPS: usize = 4096;
const MAX_CACHE_BYTES: u64 = 64 * 1024 * 1024;

/// Every private manifest generation belongs to exactly one physical compiler home.
pub fn manifest_cache_directory(home: &Path) -> PathBuf {
    home.join("cache/loaf-manifest-identities")
}

/// Writers and collectors share the same exclusion boundary. Warm readers still open immutable records directly.
pub fn lock_manifest_cache(directory: &Path) -> io::Result<File> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("collection.lock"))?;
    lock.lock()?;
    Ok(lock)
}

/// Address the one typed source witness shared by all optional values at a canonical path.
pub fn source_witness(directory: &Path, key: &str) -> PathBuf {
    directory.join(format!("{key}.source.crumb"))
}

/// Bind the canonical native path bytes without interpreting the platform path encoding.
pub fn encode_source_witness(source: &Path) -> Result<Vec<u8>, String> {
    let row = RowRecord {
        key: SELECTOR.to_vec(),
        value: Value::Record(vec![required_value(
            FIELD,
            Value::Binary(source.as_os_str().as_encoded_bytes().to_vec()),
        )]),
    };
    encode_rows(&description(), vec![row], MAX_WITNESS_BYTES)
}

/// Report retained path groups and rows withdrawn from this home's private cache.
pub fn collect_manifest_cache(home: &str) -> Result<(i64, i64), String> {
    collect(&manifest_cache_directory(Path::new(home))).map_err(|error| error.to_string())
}

/// One path's records share a generation owner and the newest observed use of a member.
#[derive(Default)]
struct Group {
    files: Vec<PathBuf>,
    newest: Option<SystemTime>,
    bytes: u64,
    has_value: bool,
    witness: Option<PathBuf>,
}

impl Group {
    /// Record the current allocation and use once for each eligible member.
    fn observe(&mut self, extension: &str, path: PathBuf, metadata: fs::Metadata) {
        self.bytes = self.bytes.saturating_add(metadata.len());
        self.newest = self.newest.max(metadata.accessed().ok()).max(metadata.modified().ok());
        if extension == "source" {
            self.witness = Some(path.clone());
        } else {
            self.has_value = true;
        }
        self.files.push(path);
    }

    /// Withdraw missing paths and orphaned witnesses. Opaque predecessor keys remain eligible for the recency cap.
    fn live(&self, key: &str) -> bool {
        self.has_value && self.witness.as_deref().is_none_or(|path| !source_missing(path, key))
    }

    /// Remove exactly the cache files observed under this held collection.
    fn retire(self) -> io::Result<i64> {
        let mut removed = 0;
        for file in self.files {
            match fs::remove_file(file) {
                Ok(()) => removed += 1,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(removed)
    }
}

/// Observe each entry once and retain the newest live groups that fit the home budget.
fn collect(directory: &Path) -> io::Result<(i64, i64)> {
    let _lock = match lock_manifest_cache(directory) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((0, 0)),
        Err(error) => return Err(error),
    };
    let mut groups = BTreeMap::<String, Group>::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let filename = entry.file_name();
        let Some((key, extension)) = cache_member(&filename) else {
            continue;
        };
        let metadata = entry.metadata()?;
        if metadata.is_file() {
            groups
                .entry(key.into())
                .or_default()
                .observe(extension, entry.path(), metadata);
        }
    }
    let mut live = Vec::new();
    let mut removed = 0;
    for (key, group) in groups {
        if group.live(&key) {
            live.push(group);
        } else {
            removed += group.retire()?;
        }
    }
    live.sort_unstable_by_key(|group| std::cmp::Reverse(group.newest));
    let mut kept = 0;
    let mut budget = MAX_CACHE_BYTES;
    for group in live {
        if kept < MAX_GROUPS && group.bytes <= budget {
            budget -= group.bytes;
            kept += 1;
        } else {
            removed += group.retire()?;
        }
    }
    Ok((i64::try_from(kept).map_err(io::Error::other)?, removed))
}

/// Recognize private manifest cache names and leave pending, unrelated and unknown generations alone.
fn cache_member(name: &OsStr) -> Option<(&str, &str)> {
    let (key, extension) = name.to_str()?.strip_suffix(".crumb")?.split_once('.')?;
    (key.len() == 64
        && key.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        && matches!(extension, "identity" | "inventory" | "source"))
    .then_some((key, extension))
}

/// Select a bounded path witness and only consult the filesystem when its native bytes match the filename key.
fn read_source(path: &Path, key: &str) -> Option<PathBuf> {
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(u64::try_from(MAX_WITNESS_BYTES).ok()? + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let mut rows = decode_rows(&bytes, &vec![description()], MAX_WITNESS_BYTES).ok()?;
    let row = rows.pop().filter(|row| row.key == SELECTOR && rows.is_empty())?;
    let Value::Record(mut fields) = row.value else {
        return None;
    };
    let field = fields
        .pop()
        .filter(|field| field.identity == FIELD && fields.is_empty())?;
    let Value::Binary(path) = field.value else { return None };
    (format!("{:x}", Sha256::digest(&path)) == key)
        .then(|| native_path(path))
        .flatten()
}

/// Collection retires a missing path. Transient metadata errors leave its cache subject to the normal cap.
fn source_missing(witness: &Path, key: &str) -> bool {
    read_source(witness, key).is_none_or(|path| {
        !path.is_absolute() || fs::metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    })
}

/// Follow the same native path encoding used when the compiler generated the key.
#[cfg(unix)]
fn native_path(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Some(std::ffi::OsString::from_vec(bytes).into())
}

/// Elsewhere, Windows among them, the key bound the path's encoded bytes (WTF-8), which are UTF-8 for every path
/// that is valid Unicode. A path with an unpaired surrogate has no safe decoding: its record reads as missing, and
/// collection retires it, which costs that path one fresh hash.
#[cfg(not(unix))]
fn native_path(bytes: Vec<u8>) -> Option<PathBuf> {
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

/// The small source proof stays separate from a potentially large cached inventory value.
fn description() -> internal_models_bindings::Description {
    model_description(
        SELECTOR,
        "compiler.loaf.manifest-cache-source/1",
        &[ModelField::new(FIELD, "source_path", "binary")],
    )
}

//! Process-local immutable artifact readings, guarded again for every request. Sessions, resolved source facts and
//! checking outcomes never enter these stores. Replacements and restored-mtime edits invalidate through ctime;
//! unsupported observations keep the ordinary reader. A path artifact pool also bounds the total inputs retained.
//! A lookup validates the demanded generation. Admission retires excess entries without inspecting unrelated files.

use incan_loaf_names::artifact_stem;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::library_manifest::executable_surface::ExecutableSurface;
use crate::library_manifest::install_record::PathInstallFacts;
use crate::rust_abi_cache::RustAbiCache;

use super::manifest_input::{Generation, generation};
use super::{LoafArtifact, LoafIdentity, LoafIndexError};
use internal_models_native::FileStatus;

/// The largest reading retained, in bytes of the files it was read from; a larger one is read for each request.
const MAX_READING_BYTES: u64 = 384 * 1024 * 1024;

/// Bound the decoded path artifacts by the bytes of the manifest and optional ABI files that authorize them.
const PATH_ARTIFACT_INPUT_BUDGET: u64 = 32 * 1024 * 1024;
const PATH_READING_COUNT_LIMIT: usize = 32;
/// Charge the authorizing files against the surface pool. Each surface retains the executable descriptor and
/// public identities without holding the manifest tables or ABI payload.
const PATH_SURFACE_INPUT_BUDGET: u64 = MAX_READING_BYTES;
/// Bound the file-backed ABI indexes by their encoded directory inputs and the number of open readings.
const ABI_INDEX_INPUT_BUDGET: u64 = MAX_READING_BYTES;

static ARTIFACTS: OnceLock<Mutex<Store<LoafArtifact>>> = OnceLock::new();
type LoafViews<T> = OnceLock<Mutex<Store<(LoafIdentity, Arc<T>)>>>;
static SURFACES: LoafViews<ExecutableSurface> = OnceLock::new();
static INSTALL_FACTS: LoafViews<PathInstallFacts> = OnceLock::new();
static ABI: OnceLock<Mutex<Store<Arc<RustAbiCache>>>> = OnceLock::new();

/// The current generations of all files a decoded value depends on, including optional assets' absence.
#[derive(Clone, PartialEq, Eq)]
struct Inputs {
    files: Vec<(PathBuf, Option<Generation>)>,
    bytes: u64,
}

/// One immutable reading and the exact generations that authorized it.
struct Reading<T> {
    inputs: Inputs,
    retained_bytes: u64,
    value: T,
}

/// A bounded collection of immutable readings, with admission order independent of the path index.
struct Store<T> {
    readings: BTreeMap<Arc<Path>, Reading<T>>,
    order: VecDeque<Arc<Path>>,
    input_bytes: u64,
    retained_bytes: u64,
}

impl<T> Default for Store<T> {
    /// Start with no retained inputs or values.
    fn default() -> Self {
        Self {
            readings: BTreeMap::new(),
            order: VecDeque::new(),
            input_bytes: 0,
            retained_bytes: 0,
        }
    }
}

impl<T> Store<T> {
    /// Release the selected reading and remove its charges from future capacity decisions.
    fn remove(&mut self, key: &Path) {
        if let Some(reading) = self.readings.remove(key) {
            self.input_bytes -= reading.inputs.bytes;
            self.retained_bytes -= reading.retained_bytes;
        }
    }
}

impl<T: Clone> Store<T> {
    /// Borrow a decoded value only for its complete current input generation.
    fn get(&self, key: &Path, inputs: &Inputs) -> Option<T> {
        self.readings
            .get(key)
            .filter(|reading| reading.inputs == *inputs)
            .map(|reading| reading.value.clone())
    }

    /// Keep one stable reading within the byte bound for its resident inputs. The generation guard still covers
    /// every authorizing file even when the value retains only its encoded directory.
    fn insert(&mut self, key: PathBuf, inputs: Inputs, value: T, reading_bytes: u64, pool_budget: u64) {
        if self.readings.contains_key(key.as_path()) {
            self.remove(&key);
            self.order.retain(|entry| entry.as_ref() != key.as_path());
        }
        if reading_bytes > MAX_READING_BYTES || reading_bytes > pool_budget {
            return;
        }
        while self.readings.len() >= PATH_READING_COUNT_LIMIT
            || self.retained_bytes + reading_bytes > pool_budget
            || self.input_bytes.checked_add(inputs.bytes).is_none()
        {
            let Some(oldest) = self.order.pop_front() else {
                return;
            };
            self.remove(&oldest);
        }
        let key = Arc::<Path>::from(key);
        self.order.push_back(Arc::clone(&key));
        self.input_bytes += inputs.bytes;
        self.retained_bytes += reading_bytes;
        self.readings.insert(
            key,
            Reading {
                inputs,
                retained_bytes: reading_bytes,
                value,
            },
        );
    }
}

/// Observe a canonical artifact's required files and optional ABI asset, without making absence into acceptance.
fn observe(paths: &[PathBuf]) -> Option<Inputs> {
    let mut files = Vec::new();
    let mut bytes = 0_u64;
    for path in paths {
        let state = match FileStatus::of_path(path, true) {
            Ok(status) => {
                bytes = bytes.checked_add(status.size.cast_unsigned())?;
                Some(generation(status)?)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            // A file whose metadata cannot be read is never retained: the caller reads it afresh, which reports why.
            Err(_) => return None,
        };
        files.push((path.clone(), state));
    }
    Some(Inputs { files, bytes })
}

/// Reuse a Loaf's validated manifest and authenticated ABI only while both current files match their reading.
pub(super) fn artifact(dir: &Path, name: &str) -> Result<LoafArtifact, LoafIndexError> {
    let canonical = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_owned());
    let key = canonical.join(format!("{}.incnlib", artifact_stem(name)));
    let paths = [
        key.clone(),
        key.with_extension("incnfacts"),
        key.with_extension(crate::library_manifest::fact_set::FACT_SET_EXTENSION),
    ];
    let before = observe(&paths);
    let store = ARTIFACTS.get_or_init(Mutex::default);
    if let Some(inputs) = &before
        && let Some(mut value) = store.lock().ok().and_then(|store| store.get(&key, inputs))
        && value.name == name
        && observe(&paths).as_ref() == Some(inputs)
    {
        value.dir = dir.to_owned();
        tracing::debug!(target: "incan::invocation", loaf = name, "retained immutable Loaf");
        return Ok(value);
    }
    let value = LoafArtifact::read_path_manifest(dir, name)?;
    if let Some(inputs) = before
        && observe(&paths).as_ref() == Some(&inputs)
        && let Ok(mut store) = store.lock()
    {
        let reading_bytes = inputs.bytes;
        store.insert(key, inputs, value.clone(), reading_bytes, PATH_ARTIFACT_INPUT_BUDGET);
    }
    Ok(value)
}

/// Reuse the surface derived from the admitted manifest only while the current file selects the same identity and
/// generation. A reader who has observed a replacement must admit it before using its surface.
pub(super) fn executable_surface(
    path: &Path,
    identity: &LoafIdentity,
    read: impl FnOnce() -> Result<Arc<ExecutableSurface>, LoafIndexError>,
) -> Result<Arc<ExecutableSurface>, LoafIndexError> {
    let paths = [
        path.to_owned(),
        path.with_extension("incnfacts"),
        path.with_extension(crate::library_manifest::fact_set::FACT_SET_EXTENSION),
    ];
    loaf_view(&SURFACES, &paths, identity, "executable surface", read)
}

/// Reuse named lookup values only while both the manifest and its authenticated facts sidecar retain their generation.
pub(super) fn path_install_facts(
    path: &Path,
    identity: &LoafIdentity,
    read: impl FnOnce() -> Result<Arc<PathInstallFacts>, LoafIndexError>,
) -> Result<Arc<PathInstallFacts>, LoafIndexError> {
    let paths = [
        path.to_owned(),
        path.with_extension("incnfacts"),
        path.with_extension(crate::library_manifest::fact_set::FACT_SET_EXTENSION),
    ];
    loaf_view(&INSTALL_FACTS, &paths, identity, "install facts", read)
}

/// Retain a compact view of an admitted path Loaf under the full identity and the generations of its inputs.
fn loaf_view<T>(
    views: &LoafViews<T>,
    paths: &[PathBuf],
    identity: &LoafIdentity,
    view: &str,
    read: impl FnOnce() -> Result<Arc<T>, LoafIndexError>,
) -> Result<Arc<T>, LoafIndexError> {
    let Some(key) = paths.first().and_then(|path| fs::canonicalize(path).ok()) else {
        return read();
    };
    let before = observe(paths);
    let store = views.get_or_init(Mutex::default);
    if let Some(inputs) = &before
        && let Some((selected, surface)) = store.lock().ok().and_then(|store| store.get(&key, inputs))
        && &selected == identity
        && observe(paths).as_ref() == Some(inputs)
    {
        tracing::debug!(target: "incan::invocation", loaf = identity.name, view, "retained immutable Loaf view");
        return Ok(surface);
    }
    let surface = read()?;
    if let Some(inputs) = before
        && inputs.bytes != 0
        && observe(paths).as_ref() == Some(&inputs)
        && let Ok(mut store) = store.lock()
    {
        let reading_bytes = inputs.bytes;
        store.insert(
            key,
            inputs,
            (identity.clone(), Arc::clone(&surface)),
            reading_bytes,
            PATH_SURFACE_INPUT_BUDGET,
        );
    }
    Ok(surface)
}

/// Open the file-backed toolchain or unit ABI index once per unchanged generation; malformed inputs are never retained,
/// and item payloads stay lazy.
pub(super) fn abi(path: &Path) -> Result<Arc<RustAbiCache>, String> {
    // The marker's directory is resolved, not the marker: a Bakery names each file of a set by a link to its
    // payload, and the set's other files are found beside the marker by name.
    let resolve = |error: std::io::Error| format!("cannot resolve Rust facts {}: {error}", path.display());
    let name = path
        .file_name()
        .ok_or_else(|| format!("Rust facts {} name no file", path.display()))?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let canonical = fs::canonicalize(parent).map_err(resolve)?.join(name);
    let paths = [
        canonical.clone(),
        canonical.with_extension("incnfacts"),
        canonical.with_extension(crate::library_manifest::fact_set::FACT_SET_EXTENSION),
    ];
    let before = observe(&paths);
    let store = ABI.get_or_init(Mutex::default);
    if let Some(inputs) = &before
        && let Some(value) = store.lock().ok().and_then(|store| store.get(&canonical, inputs))
        && observe(&paths).as_ref() == Some(inputs)
    {
        tracing::debug!(target: "incan::invocation", path = %path.display(), "retained immutable Rust ABI index");
        return Ok(value);
    }
    let value = {
        let _invocation = tracing::trace_span!(target: "incan::invocation", "incan_frontend::open_rust_abi_index", path = %path.display()).entered();
        Arc::new(RustAbiCache::open(&canonical)?)
    };
    if let Some(inputs) = before
        && observe(&paths).as_ref() == Some(&inputs)
        && let Ok(mut store) = store.lock()
    {
        let reading_bytes = value.index_input_bytes();
        store.insert(
            canonical,
            inputs,
            Arc::clone(&value),
            reading_bytes,
            ABI_INDEX_INPUT_BUDGET,
        );
    }
    Ok(value)
}

/// The artifact, executable surface and ABI readings held by the worker, with the bytes of their authorizing files.
pub(super) fn inventory() -> [(&'static str, usize, u64); 4] {
    let (artifacts, artifact_bytes) = stored(&ARTIFACTS);
    let (surfaces, surface_bytes) = stored(&SURFACES);
    let (facts, fact_bytes) = stored(&INSTALL_FACTS);
    let (indexes, index_bytes) = stored(&ABI);
    [
        ("Loaf artifacts", artifacts, artifact_bytes),
        ("Loaf executable surfaces", surfaces, surface_bytes),
        ("Loaf path install facts", facts, fact_bytes),
        ("Rust ABI indexes", indexes, index_bytes),
    ]
}

/// How many readings a store keeps and the bytes of the files they were read from.
fn stored<T>(store: &OnceLock<Mutex<Store<T>>>) -> (usize, u64) {
    store
        .get()
        .and_then(|store| store.lock().ok())
        .map(|store| (store.readings.len(), store.input_bytes))
        .unwrap_or((0, 0))
}

/// Drop retained Loaf artifacts and projected surfaces. File-backed Rust ABI indexes stay and read their items lazily.
pub(super) fn release_artifacts() {
    if let Some(store) = ARTIFACTS.get()
        && let Ok(mut store) = store.lock()
    {
        *store = Store::default();
    }
    if let Some(store) = SURFACES.get()
        && let Ok(mut store) = store.lock()
    {
        *store = Store::default();
    }
    if let Some(store) = INSTALL_FACTS.get()
        && let Ok(mut store) = store.lock()
    {
        *store = Store::default();
    }
}

/// Drop every retained reading, the file-backed Rust ABI indexes included, as an idle worker does.
pub(super) fn release_all() {
    release_artifacts();
    if let Some(store) = ABI.get()
        && let Ok(mut store) = store.lock()
    {
        *store = Store::default();
    }
}

/// Whether a reading of the Loaf `name` in `dir` is retained.
#[cfg(test)]
pub(super) fn retains_artifact(dir: &Path, name: &str) -> bool {
    let canonical = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_owned());
    let key = canonical.join(format!("{}.incnlib", artifact_stem(name)));
    ARTIFACTS
        .get()
        .and_then(|store| store.lock().ok())
        .is_some_and(|store| store.readings.contains_key(key.as_path()))
}

//! Darwin linker boundary that gives development objects durable, content-derived debug-map paths.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// Private argument through which the adapter supplies its already validated absolute native store.
/// A governed link can use only the predecessor objects staged by Oven for this request.
pub(crate) const ADMITTED_OBJECTS_ARGUMENT: &str = "--incan-admitted-objects=";
/// The Linux development linker forwards to the selected compiler driver.
pub(crate) const NATIVE_LINKER_ARGUMENT: &str = "--incan-native-linker=";
pub(crate) const STORE_ARGUMENT: &str = "--incan-link-input-store=";
/// The current compiler's optional completed regular-object handoff, owned by its private output lease.
pub(crate) const COMPLETED_ARGUMENT: &str = "--incan-link-completed-objects=";
const COMPLETED_LIMIT: u64 = 4 * 1024 * 1024;

/// A regular object assigned by the actual completed backend, with its independent cache-source outcome.
#[derive(Deserialize, Serialize)]
pub(crate) struct CompletedObject {
    pub group: String,
    pub source: PathBuf,
    pub source_identity: String,
    pub cached_source: Option<PathBuf>,
    pub same_cache_file: bool,
    pub saved_name: String,
    pub device: u64,
    pub inode: u64,
    pub length: u64,
    pub modified: (i64, i64),
}

/// The completed objects and finalized rustc session of this one ordinary link.
#[derive(Deserialize, Serialize)]
pub(crate) struct CompletedObjects {
    pub finalized: PathBuf,
    pub entries: Vec<CompletedObject>,
    pub previous: BTreeMap<String, PreviousObject>,
}

/// A selected earlier product admitted under the holder before rustc opens that generation.
#[derive(Deserialize, Serialize)]
pub(crate) struct PreviousObject {
    pub saved_name: String,
    pub selected: PathBuf,
    pub device: u64,
    pub inode: u64,
    pub length: u64,
    pub modified: (i64, i64),
}

/// The regular object's identity and selected content path returned by the one real successful link.
#[derive(Deserialize, Serialize)]
pub(crate) struct LinkedObject {
    pub completed: CompletedObject,
    pub selected: PathBuf,
}

/// The regular inputs resolved by this invocation, returned only after the ordinary link succeeds.
#[derive(Deserialize, Serialize)]
pub(crate) struct LinkedObjects {
    pub finalized: PathBuf,
    pub entries: Vec<LinkedObject>,
}

struct CompletedLink {
    note: PathBuf,
    receipt: File,
    received_identity: String,
    finalized: PathBuf,
    sources: BTreeMap<PathBuf, CompletedObject>,
    previous: BTreeMap<String, PreviousObject>,
    linked: Vec<LinkedObject>,
}

static NEXT_TEMPORARY: AtomicU64 = AtomicU64::new(0);
/// The system's `ld` launcher, which finds the selected toolchain's linker on every start.
const LAUNCHER: &str = "/usr/bin/ld";

/// Replace every direct object or archive input with an immutable content-named copy, then preserve ld's status and
/// diagnostics. Rust rlibs are archives even when their published Bakery path has no extension. The two halves of a
/// link, preparing the inputs and running ld, are each an invocation span, so a trace splits the link.
pub(crate) fn run(arguments: &[String]) -> io::Result<i32> {
    let store = link_store(arguments)?;
    let admitted = selected_path(arguments, ADMITTED_OBJECTS_ARGUMENT)?;
    let mut completed = CompletedLink::open(arguments);
    let mut rewritten = stable_arguments(&store, admitted, arguments, completed.as_mut())?;
    let mut link = match selected_path(arguments, NATIVE_LINKER_ARGUMENT)? {
        Some(program) => Command::new(program),
        None => {
            let mut darwin = Command::new(linker(arguments, std::env::var_os("TOOLCHAINS").is_some()));
            // The development profile favors faster links over deduplication.
            darwin.arg("-no_deduplicate");
            // The debug map names each input relative to the store, `link-inputs/sha256/...`, and with no
            // timestamp: the same bytes in a Bakery at another path, or published at another time, link to the
            // same executable. Readers of the map prepend the store they read it from.
            rewritten.push("-oso_prefix".into());
            rewritten.push(format!("{}/", store.display()));
            darwin.env("ZERO_AR_DATE", "1");
            darwin
        }
    };
    let _invocation =
        tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::run_linker", linker = %Path::new(link.get_program()).display())
            .entered();
    let status = link.args(rewritten).status()?;
    drop(_invocation);
    if status.success()
        && let Some(completed) = completed
    {
        completed.finish();
    }
    Ok(status.code().unwrap_or(1))
}

/// The argument vector with every object and archive input named by its content, and the store argument removed.
fn stable_arguments(
    store: &Path,
    admitted: Option<&Path>,
    arguments: &[String],
    mut completed: Option<&mut CompletedLink>,
) -> io::Result<Vec<String>> {
    let _invocation = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::link_inputs").entered();
    let regular_only = arguments
        .iter()
        .any(|argument| argument.starts_with(NATIVE_LINKER_ARGUMENT));
    let mut rewritten = Vec::with_capacity(arguments.len());
    for argument in arguments {
        if argument.starts_with(STORE_ARGUMENT)
            || argument.starts_with(COMPLETED_ARGUMENT)
            || argument.starts_with(ADMITTED_OBJECTS_ARGUMENT)
            || argument.starts_with(NATIVE_LINKER_ARGUMENT)
        {
            continue;
        }
        let path = Path::new(argument);
        let suffix = if regular_only {
            (path.extension().is_some_and(|ext| ext == "o") && path.is_file()).then_some("o")
        } else {
            link_input_suffix(path)?
        };
        match suffix {
            Some(suffix) => {
                let selected = match completed.as_deref_mut().filter(|_| suffix == "o") {
                    Some(completed) => completed.select_object(store, admitted, path)?,
                    None => stable_input_from(store, admitted, path, suffix)?,
                };
                rewritten.push(selected.to_string_lossy().into_owned());
            }
            None => rewritten.push(argument.clone()),
        }
    }
    Ok(rewritten)
}

impl CompletedLink {
    /// Accept one compiler-owned private note beside the exact output this invocation will link.
    fn open(arguments: &[String]) -> Option<Self> {
        let mut notes = arguments
            .iter()
            .filter_map(|value| value.strip_prefix(COMPLETED_ARGUMENT));
        let mut issued = notes.next()?.splitn(3, ':');
        let device: u64 = issued.next()?.parse().ok()?;
        let inode: u64 = issued.next()?.parse().ok()?;
        let note = Path::new(issued.next()?);
        let mut outputs = arguments.windows(2).filter(|pair| pair[0] == "-o");
        let output = Path::new(&outputs.next()?[1]);
        let directory = output.parent()?;
        if notes.next().is_some()
            || outputs.next().is_some()
            || !note.is_absolute()
            || note.parent()? != directory
            || !note.file_name()?.to_str()?.starts_with(".incan-completed-objects-")
            || !fs::symlink_metadata(note).ok()?.is_file()
        {
            return None;
        }

        let mut receipt = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(note)
            .ok()?;
        let metadata = receipt.metadata().ok()?;
        if !metadata.is_file()
            || metadata.dev() != device
            || metadata.ino() != inode
            || metadata.mode() & 0o777 != 0o600
            || metadata.nlink() != 1
            || metadata.len() > COMPLETED_LIMIT
        {
            return None;
        }
        let received_identity = file_identity(&metadata);
        let completed: CompletedObjects = serde_json::from_reader((&mut receipt).take(COMPLETED_LIMIT)).ok()?;
        if file_identity(&receipt.metadata().ok()?) != received_identity {
            return None;
        }
        let session_name = completed.finalized.file_name()?.to_str()?;
        if !completed.finalized.is_absolute() || !session_name.starts_with("s-") || session_name.ends_with("-working") {
            return None;
        }
        let mut sources = BTreeMap::new();
        for object in completed.entries {
            if object.source.parent()? != directory
                || object.source.extension()?.to_str()? != "o"
                || Path::new(&object.saved_name).file_name()?.to_str()? != object.saved_name
                || sources.insert(object.source.clone(), object).is_some()
            {
                return None;
            }
        }
        Some(Self {
            note: note.to_owned(),
            receipt,
            received_identity,
            finalized: completed.finalized,
            sources,
            previous: completed.previous,
            linked: Vec::new(),
        })
    }

    /// Choose a prior sealed input only for the same successfully transferred regular group and exact current operand.
    fn select_object(&mut self, store: &Path, admitted: Option<&Path>, source: &Path) -> io::Result<PathBuf> {
        let Some(completed) = self
            .sources
            .remove(source)
            .filter(|completed| current_object(completed))
        else {
            return stable_input_from(store, admitted, source, "o");
        };
        let working = self
            .finalized
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.rsplit_once('-'))
            .map(|(base, _)| self.finalized.with_file_name(format!("{base}-working")));
        let previous = self.previous.remove(&completed.group).filter(|prior| {
            completed.same_cache_file
                && completed.cached_source.as_deref().is_some_and(|cached| {
                    cached.parent() == working.as_deref()
                        && cached
                            .file_name()
                            .is_some_and(|name| name == completed.saved_name.as_str())
                })
                && completed.saved_name == prior.saved_name
                && completed.device == prior.device
                && completed.inode == prior.inode
                && completed.length == prior.length
                && completed.modified == prior.modified
                && verified_content_object(admitted.unwrap_or(store), store, &prior.selected)
        });
        let selected = match previous.filter(|_| current_object(&completed)) {
            Some(prior) => mirror_admitted_object(store, &prior.selected, admitted)?,
            None => stable_input_from(store, admitted, source, "o")?,
        };
        if current_object(&completed) {
            self.linked.push(LinkedObject {
                completed,
                selected: selected.clone(),
            });
        }
        Ok(selected)
    }

    /// Return the current link's observed selection through the same private file while its compiler owns it.
    fn finish(mut self) {
        let written = (|| -> io::Result<()> {
            let current = fs::symlink_metadata(&self.note)?;
            if !current.is_file()
                || file_identity(&current) != self.received_identity
                || file_identity(&self.receipt.metadata()?) != self.received_identity
            {
                return Ok(());
            }
            self.receipt.rewind()?;
            self.receipt.set_len(0)?;
            let mut writer = BufWriter::new(self.receipt);
            let linked = LinkedObjects {
                finalized: self.finalized,
                entries: self.linked,
            };
            serde_json::to_writer(&mut writer, &linked)?;
            writer.flush()
        })();
        let _ = written;
    }
}

/// The current issued argument is still the exact regular file returned by the backend.
fn current_object(object: &CompletedObject) -> bool {
    fs::symlink_metadata(&object.source)
        .is_ok_and(|found| found.is_file() && file_identity(&found) == object.source_identity)
}

/// A selected stable object must still authenticate under its exact ordinary content name.
pub(crate) fn content_object_digest<'a>(store: &Path, object: &'a Path) -> Option<&'a str> {
    let digest = object.file_stem()?.to_str()?;
    let expected = content_object_path(store, digest)?;
    (object == expected).then_some(digest)
}

/// Resolve a canonical regular object name in the current Bakery.
pub(crate) fn content_object_path(store: &Path, digest: &str) -> Option<PathBuf> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return None;
    }
    Some(
        store
            .join("link-inputs/sha256")
            .join(&digest[..2])
            .join(format!("{digest}.o")),
    )
}

/// Verify the predecessor's content name against its current sealed object.
fn verified_content_object(store: &Path, memo: &Path, object: &Path) -> bool {
    content_object_digest(store, object).is_some_and(|digest| {
        let Ok(before) = fs::symlink_metadata(object) else {
            return false;
        };
        before.is_file()
            && before.mode() & 0o222 == 0
            && identified_digest(memo, object, link_input_digest).is_ok_and(|observed| observed == digest)
            && fs::symlink_metadata(object).is_ok_and(|after| file_identity(&before) == file_identity(&after))
    })
}

/// The `ld` a development link runs: the one that ships beside the SDK rustc selected (`-syslibroot`), run directly.
/// `/usr/bin/ld` is a launcher that looks the same program up on every start, a measurable share of an edit's link;
/// it stays the answer when the caller selected a toolchain by name (`TOOLCHAINS`), when the link names no SDK, and
/// when the SDK's developer directory holds no `ld`.
pub(crate) fn linker(arguments: &[String], toolchain_selected: bool) -> PathBuf {
    let sdk = arguments
        .windows(2)
        .find(|pair| pair[0] == "-syslibroot")
        .map(|pair| Path::new(&pair[1]));
    match sdk.filter(|_| !toolchain_selected).and_then(sdk_linker) {
        Some(linker) => linker,
        None => PathBuf::from(LAUNCHER),
    }
}

/// The `ld` of the developer directory that holds `sdk`: Xcode keeps an SDK at
/// `<developer>/Platforms/<name>.platform/Developer/SDKs/<sdk>` and its linker in the default toolchain; the Command
/// Line Tools keep an SDK at `<developer>/SDKs/<sdk>` and their linker at `<developer>/usr/bin/ld`.
fn sdk_linker(sdk: &Path) -> Option<PathBuf> {
    let sdks = sdk.parent()?;
    if sdks.file_name()? != "SDKs" {
        return None;
    }
    let above = sdks.parent()?;
    let platform = above.parent()?;
    let linker = if above.file_name()? == "Developer" && platform.extension().is_some_and(|kind| kind == "platform") {
        platform
            .parent()?
            .parent()?
            .join("Toolchains/XcodeDefault.xctoolchain/usr/bin/ld")
    } else {
        above.join("usr/bin/ld")
    };
    linker.is_file().then_some(linker)
}

/// Select exactly one absolute store path and reject an invocation that could escape the development store.
fn link_store(arguments: &[String]) -> io::Result<PathBuf> {
    let stores = arguments
        .iter()
        .filter_map(|argument| argument.strip_prefix(STORE_ARGUMENT))
        .collect::<Vec<_>>();
    let [store] = stores.as_slice() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "stable linker requires exactly one native store",
        ));
    };
    let store = PathBuf::from(store);
    if !store.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "stable linker native store must be absolute",
        ));
    }
    Ok(store)
}

/// Select one absolute exchange path for the requested link option.
fn selected_path<'a>(arguments: &'a [String], option: &str) -> io::Result<Option<&'a Path>> {
    let mut selected = arguments.iter().filter_map(|argument| argument.strip_prefix(option));
    let root = selected.next().map(Path::new);
    if root.is_some_and(|path| !path.is_absolute()) || selected.next().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid native link exchange path",
        ));
    }
    Ok(root)
}

/// Classify the link inputs whose paths Darwin records, recognizing extensionless Bakery archives by their magic.
fn link_input_suffix(path: &Path) -> io::Result<Option<&'static str>> {
    if !path.is_file() {
        return Ok(None);
    }
    if path.extension().and_then(|extension| extension.to_str()) == Some("o") {
        return Ok(Some("o"));
    }
    let mut file = File::open(path)?;
    let mut magic = [0_u8; 8];
    if file.read(&mut magic)? == magic.len() && magic == *b"!<arch>\n" {
        return Ok(Some("a"));
    }
    Ok(None)
}

/// Publish one link input once beneath its digest. An existing content name is reused only while it still holds
/// those exact bytes; one that does not, as a power loss before the unit's seal can leave it, is replaced whole by a
/// verified copy.
#[cfg(test)]
fn stable_input(store: &Path, source: &Path, suffix: &str) -> io::Result<PathBuf> {
    stable_input_from(store, None, source, suffix)
}

/// Select a read-only predecessor by digest even if this worker has no earlier rustc session.
fn stable_input_from(store: &Path, admitted: Option<&Path>, source: &Path, suffix: &str) -> io::Result<PathBuf> {
    let mut source = LinkInput::admit(store, source, None)?;
    if suffix == "o"
        && let Some(root) = admitted
        && let Some(path) = content_object_path(root, &source.digest)
        && verified_content_object(root, store, &path)
    {
        source.require_current()?;
        return mirror_admitted_object(store, &path, admitted);
    }
    let directory = store.join("link-inputs/sha256").join(&source.digest[..2]);
    let target = directory.join(format!("{}.{suffix}", source.digest));
    fs::create_dir_all(&directory)?;
    let mut damaged = target.is_file();
    if damaged && identified_digest(store, &target, link_input_digest)? == source.digest {
        source.require_current()?;
        return Ok(target);
    }
    // Only repairers take the existing shard's lease. A concurrent repair may have settled the target while we wait.
    let _repair = if damaged {
        #[cfg(test)]
        tests::align_repairers()?;
        let lease = File::open(&directory)?;
        lease.lock()?;
        damaged = target.is_file();
        if damaged && identified_digest(store, &target, link_input_digest)? == source.digest {
            source.require_current()?;
            return Ok(target);
        }
        Some(lease)
    } else {
        None
    };

    let number = NEXT_TEMPORARY.fetch_add(1, Ordering::Relaxed);
    let temporary = directory.join(format!(".{}.{}.{number}.tmp", source.digest, std::process::id()));
    let copied = copy_object(&mut source, &temporary).and_then(|()| {
        if damaged {
            fs::rename(&temporary, &target)?;
            return Ok(true);
        }
        match fs::hard_link(&temporary, &target) {
            Ok(()) => Ok(true),
            Err(error)
                if error.kind() == io::ErrorKind::AlreadyExists && link_input_digest(&target)? == source.digest =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    });
    let removed = fs::remove_file(&temporary);
    if copied? {
        match removed {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        verify_published_input(store, &target, &source.digest)?;
    }
    Ok(target)
}

/// Every governed ld operand names its published location beneath the debug-map prefix. Exact predecessor bytes
/// stay in read-only staging, and a private alias supplies those bytes under the same linker spelling.
fn mirror_admitted_object(store: &Path, path: &Path, admitted: Option<&Path>) -> io::Result<PathBuf> {
    let Some(root) = admitted else {
        return Ok(path.to_owned());
    };
    let digest = content_object_digest(root, path).ok_or_else(published_content_error)?;
    let target = content_object_path(store, digest).ok_or_else(published_content_error)?;
    fs::create_dir_all(target.parent().ok_or_else(published_content_error)?)?;
    match std::os::unix::fs::symlink(path, &target) {
        Ok(()) => Ok(target),
        Err(error)
            if error.kind() == io::ErrorKind::AlreadyExists
                && fs::read_link(&target).is_ok_and(|found| found == path) =>
        {
            Ok(target)
        }
        Err(error) => Err(error),
    }
}

/// One authenticated input open through any copy, with its exact current file observation.
struct LinkInput<'a> {
    path: &'a Path,
    file: File,
    stamp: String,
    size: u64,
    digest: String,
}

impl<'a> LinkInput<'a> {
    /// Admit this open file by its matching identity record or hash the same descriptor that a copy will read.
    fn admit(store: &Path, path: &'a Path, expected: Option<&str>) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let metadata = file.metadata()?;
        let stamp = file_identity(&metadata);
        let record = identity_record(store, &metadata);
        let (digest, recordable) = match recorded_digest(&record, &stamp) {
            Some(digest) => (digest, false),
            None => {
                // The clock is read before the bytes, so a write it misses carries a newer time than a settled change.
                let recordable = settled_change(newest_change(&metadata), stamp_clock());
                (traced_link_digest(path, || digest_bytes(path, &mut file))?, recordable)
            }
        };
        if expected.is_some_and(|expected| expected != digest) {
            return Err(published_content_error());
        }
        let input = Self {
            path,
            file,
            stamp,
            size: metadata.len(),
            digest,
        };
        input.require_current()?;
        if recordable {
            record_identity(&record, &format!("{} {}\n", input.stamp, input.digest));
        }
        Ok(input)
    }

    /// Reject stale bytes if the open input or the name the caller selected has changed.
    fn require_current(&self) -> io::Result<()> {
        if file_identity(&self.file.metadata()?) == self.stamp && file_identity(&fs::metadata(self.path)?) == self.stamp
        {
            return Ok(());
        }
        Err(changed_while_copying())
    }
}

/// Verify the newly published file after the temporary name is gone and admit its settled identity.
fn verify_published_input(store: &Path, target: &Path, expected: &str) -> io::Result<()> {
    let before = fs::symlink_metadata(target)?;
    if before.is_file() && before.mode() & 0o222 == 0 {
        let observed = LinkInput::admit(store, target, Some(expected))?;
        if observed.stamp == file_identity(&before) && file_identity(&fs::symlink_metadata(target)?) == observed.stamp {
            return Ok(());
        }
    }
    Err(published_content_error())
}

/// Refuse a published object whose settled file or bytes disagree with the admitted content.
fn published_content_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "published stable linker input differs from its verified content",
    )
}

/// Place the verified input in a new sibling, hand it to the device, and make the completed store input immutable
/// before publication.
///
/// Where the filesystem can clone, the placed file is a clone of the open source descriptor: its own file in the
/// store, sharing the source's blocks until either changes, with no byte read or written. Elsewhere (another volume,
/// a filesystem without clones) the bytes are copied. Either way it is the descriptor that was verified that is
/// placed, never the name again.
///
/// The placed file is flushed with `fsync`, not with the full device flush `File::sync_all` asks of macOS
/// (`F_FULLFSYNC`), which cost about 5 ms of every edit's link. The full flush is the seal's: the Bakery seals the
/// linked unit with one full device flush before any view of it exists, and that flush covers every earlier write to
/// the same device, this placement included. Until that seal nothing names this link's output, and a power loss in
/// between can at worst leave a content name over wrong bytes, which [`stable_input`] replaces at its next use.
fn copy_object(source: &mut LinkInput<'_>, target: &Path) -> io::Result<()> {
    source.require_current()?;
    let cloned = clone_object(&source.file, target)?;
    // The invocation trace keeps a span's fields as created, so the route is known before the span opens.
    let route = if cloned.is_some() { "clone" } else { "copy" };
    let _placement = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::place_link_input",
        route, bytes = source.size)
    .entered();
    let output = match cloned {
        Some(output) => {
            #[cfg(test)]
            tests::record_link_clone(source.size);
            source.require_current()?;
            if output.metadata()?.len() != source.size {
                return Err(changed_while_copying());
            }
            output
        }
        None => copy_bytes(source, target)?,
    };
    seal_placed(&output, target)
}

/// Copy the verified input's bytes into the new file `target`, the route where the filesystem refuses a clone.
fn copy_bytes(source: &mut LinkInput<'_>, target: &Path) -> io::Result<File> {
    source.file.rewind()?;
    let mut output = OpenOptions::new().write(true).create_new(true).open(target)?;
    let copied = io::copy(&mut source.file, &mut output)?;
    #[cfg(test)]
    tests::record_link_copy(copied);
    source.require_current()?;
    if copied != source.size {
        return Err(changed_while_copying());
    }
    Ok(output)
}

/// Flush the placed file and make it read-only, whichever route placed it.
fn seal_placed(output: &File, target: &Path) -> io::Result<()> {
    // SAFETY: `output` is open for the whole call, so its descriptor is valid.
    if unsafe { libc::fsync(output.as_raw_fd()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut permissions = output.metadata()?.permissions();
    permissions.set_readonly(true);
    fs::set_permissions(target, permissions)
}

/// The refusal of an input whose bytes changed while they were placed.
fn changed_while_copying() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "stable linker object changed while copying")
}

/// Clone the open `source` to the new name `target` and open the clone; `None` when the filesystem refuses a clone
/// (another volume, or no clone support), so the caller copies the bytes instead.
#[cfg(target_os = "macos")]
fn clone_object(source: &File, target: &Path) -> io::Result<Option<File>> {
    use std::os::unix::ffi::OsStrExt;

    let name = std::ffi::CString::new(target.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "stable linker input path holds a NUL byte"))?;
    // SAFETY: `source` stays open for the whole call, and `name` is a NUL-terminated path that outlives it.
    if unsafe { libc::fclonefileat(source.as_raw_fd(), libc::AT_FDCWD, name.as_ptr(), 0) } != 0 {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::EXDEV | libc::ENOTSUP | libc::EOPNOTSUPP) => Ok(None),
            _ => Err(error),
        };
    }
    File::open(target).map(Some)
}

/// Other hosts copy the bytes; Linux would clone with `ioctl(FICLONE)` from the same descriptor where the
/// filesystem supports it (Btrfs, XFS).
#[cfg(not(target_os = "macos"))]
fn clone_object(_: &File, _: &Path) -> io::Result<Option<File>> {
    Ok(None)
}

/// A native input's digest, hashed once per file identity: device, inode, size, and modification and change times.
///
/// The store keeps one record per device and inode with the identity it was hashed at. A record whose identity still
/// matches answers without reading the file; any write changes the identity, so the file is hashed again. A file whose
/// identity changed while it was hashed is not recorded, nor one whose last change was not yet settled
/// ([`settled_change`]). `hash` reads the bytes, as the caller traces it.
pub(crate) fn identified_digest(
    store: &Path,
    path: &Path,
    hash: fn(&Path) -> io::Result<String>,
) -> io::Result<String> {
    let metadata = fs::metadata(path)?;
    let before = file_identity(&metadata);
    let record = identity_record(store, &metadata);
    if let Some(digest) = recorded_digest(&record, &before) {
        return Ok(digest);
    }
    // The clock is read before the bytes, so a write it misses carries a newer time than a settled change.
    let recordable = settled_change(newest_change(&metadata), stamp_clock());
    let digest = hash(path)?;
    if recordable && file_identity(&fs::metadata(path)?) == before {
        record_identity(&record, &format!("{before} {digest}\n"));
    }
    Ok(digest)
}

/// Select the existing per-inode receipt location for one observed input.
fn identity_record(store: &Path, metadata: &fs::Metadata) -> PathBuf {
    store
        .join("link-inputs/identities")
        .join(format!("{}-{}", metadata.dev(), metadata.ino()))
}

/// Use the same digest memo for a finalized rustc slot after the output holder removes its hard links.
pub(crate) fn remember_regular_digest(store: &Path, metadata: &fs::Metadata, digest: &str) {
    if settled_change(newest_change(metadata), stamp_clock()) {
        RegularDigestMemo::new(store, metadata).remember(digest);
    }
}

/// A finalized regular slot's local digest memo, bound to one observed file generation.
pub(crate) struct RegularDigestMemo {
    record: PathBuf,
    stamp: String,
}

impl RegularDigestMemo {
    /// Locate the existing per-inode memo and capture the full file stamp for matching its contents.
    pub(crate) fn new(store: &Path, metadata: &fs::Metadata) -> Self {
        Self {
            record: identity_record(store, metadata),
            stamp: file_identity(metadata),
        }
    }

    /// Read the digest for this generation without opening the object.
    pub(crate) fn recall(&self) -> Option<String> {
        recorded_digest(&self.record, &self.stamp)
    }

    /// Fill a missing memo only once the captured stamp has settled and the same regular slot hashes to the witness.
    pub(crate) fn settle(&self, path: &Path, metadata: &fs::Metadata, expected: &str) -> bool {
        if !settled_change(newest_change(metadata), stamp_clock()) {
            return false;
        }
        let Ok(mut file) = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        else {
            return false;
        };
        if !file.metadata().is_ok_and(|opened| self.matches(&opened))
            || !traced_link_digest(path, || digest_bytes(path, &mut file)).is_ok_and(|digest| digest == expected)
            || !file.metadata().is_ok_and(|after| self.matches(&after))
            || !fs::symlink_metadata(path).is_ok_and(|current| self.matches(&current))
        {
            return false;
        }
        self.remember(expected);
        true
    }

    /// Bind an opened or named regular file to the exact generation captured at lookup.
    fn matches(&self, metadata: &fs::Metadata) -> bool {
        metadata.is_file() && file_identity(metadata) == self.stamp
    }

    /// Publish the verified digest under its settled stamp using the ordinary atomic memo write.
    fn remember(&self, digest: &str) {
        record_identity(&self.record, &format!("{} {digest}\n", self.stamp));
    }
}

/// Read a receipt only when it names the exact generation now in use.
fn recorded_digest(record: &Path, stamp: &str) -> Option<String> {
    let text = fs::read_to_string(record).ok()?;
    let (identity, digest) = text.trim_end().rsplit_once(' ')?;
    (identity == stamp && digest.len() == 64).then(|| digest.to_owned())
}

/// The identity a file's content is recorded under; a write changes its size, modification time or change time.
pub(crate) fn file_identity(metadata: &fs::Metadata) -> String {
    format!(
        "{} {} {} {}.{} {}.{}",
        metadata.dev(),
        metadata.ino(),
        metadata.len(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.ctime(),
        metadata.ctime_nsec()
    )
}

/// The later of a file's modification and status change times, as seconds and nanoseconds.
fn newest_change(metadata: &fs::Metadata) -> (i64, i64) {
    (metadata.mtime(), metadata.mtime_nsec()).max((metadata.ctime(), metadata.ctime_nsec()))
}

/// Whether a file whose last change is `newest` may be recorded by its identity, given `now` read from
/// [`stamp_clock`] before its bytes: only once the clock has left that change's tick, so any later write carries a
/// newer change time. Linux stamps file times from a coarse clock that advances once per kernel tick, so a rewrite
/// within the tick of the last change keeps every time and only the bytes tell it apart. A whole-second time, as a
/// filesystem without finer times keeps, waits for its second to pass. An unread clock settles nothing.
fn settled_change(newest: (i64, i64), now: Option<(i64, i64)>) -> bool {
    now.is_some_and(|now| if newest.1 == 0 { now.0 > newest.0 } else { now > newest })
}

/// The clock Linux stamps file times from: its coarse realtime clock.
#[cfg(target_os = "linux")]
const STAMP_CLOCK: libc::clockid_t = libc::CLOCK_REALTIME_COARSE;
/// The clock the kernel stamps file times from: the realtime clock.
#[cfg(not(target_os = "linux"))]
const STAMP_CLOCK: libc::clockid_t = libc::CLOCK_REALTIME;

/// The current time of [`STAMP_CLOCK`] as seconds and nanoseconds, or none when it cannot be read.
fn stamp_clock() -> Option<(i64, i64)> {
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `now` is a valid, writable `timespec` for the whole call.
    (unsafe { libc::clock_gettime(STAMP_CLOCK, &mut now) } == 0).then_some((now.tv_sec, now.tv_nsec))
}

/// Wait for the production clock to admit each test input's last change before testing a memo hit.
#[cfg(test)]
pub(super) fn settle_test_inputs(paths: &[&Path]) -> io::Result<()> {
    for path in paths {
        let newest = newest_change(&fs::metadata(path)?);
        let mut waited = 0;
        while !settled_change(newest, stamp_clock()) {
            if waited == 2_000 {
                return Err(io::Error::other("the file clock never left a change's tick"));
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
            waited += 1;
        }
    }
    Ok(())
}

/// Replace one identity record atomically; a record that cannot be written only costs the next link a hash.
fn record_identity(record: &Path, text: &str) {
    let Some(directory) = record.parent() else {
        return;
    };
    if fs::create_dir_all(directory).is_err() {
        return;
    }
    let number = NEXT_TEMPORARY.fetch_add(1, Ordering::Relaxed);
    let temporary = directory.join(format!(".{}.{number}.tmp", std::process::id()));
    if fs::write(&temporary, text).is_err() || fs::rename(&temporary, record).is_err() {
        let _ = fs::remove_file(&temporary);
    }
}

/// Hash one link input, as an invocation span a test can count: the linker's every read of an input's bytes.
fn link_input_digest(path: &Path) -> io::Result<String> {
    traced_link_digest(path, || file_digest(path))
}

/// Mark all payload authentication, whether it starts from a path or an already admitted descriptor.
fn traced_link_digest(path: &Path, digest: impl FnOnce() -> io::Result<String>) -> io::Result<String> {
    let _invocation = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::link_input_digest", input = %path.display()).entered();
    digest()
}

/// Hash one complete native input without retaining a program-sized allocation.
pub(crate) fn file_digest(path: &Path) -> io::Result<String> {
    digest_bytes(path, &mut File::open(path)?)
}

/// Hash the exact opened file through the existing bounded checksum buffer.
fn digest_bytes(_path: &Path, file: &mut File) -> io::Result<String> {
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let length = file.read(&mut buffer)?;
        if length == 0 {
            break;
        }
        hash.update(&buffer[..length]);
        #[cfg(test)]
        tests::record_link_hash(_path, u64::try_from(length).unwrap_or(u64::MAX));
    }
    Ok(hex::encode(hash.finalize()))
}

#[cfg(test)]
pub(super) mod tests {
    use super::{
        LAUNCHER, LinkInput, copy_bytes, linker, seal_placed, settle_test_inputs, settled_change, stable_input,
        verified_content_object,
    };
    use std::cell::Cell;
    use std::ffi::OsStr;
    use std::fs;
    use std::io;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::sync::{Barrier, mpsc};
    use std::time::Duration;

    type RepairRendezvous = (mpsc::Sender<()>, mpsc::Receiver<()>);

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct LinkWork {
        read: u64,
        source_hash: u64,
        temporary_hash: u64,
        final_hash: u64,
        staged: u64,
        cloned: u64,
    }

    impl LinkWork {
        const ZERO: Self = Self {
            read: 0,
            source_hash: 0,
            temporary_hash: 0,
            final_hash: 0,
            staged: 0,
            cloned: 0,
        };

        /// Total bytes hashed regardless of where verification happens in the link.
        pub(crate) fn hashed(self) -> u64 {
            self.source_hash + self.temporary_hash + self.final_hash
        }

        /// Total bytes placed in the store, by byte copy or by clone.
        pub(crate) fn placed(self) -> u64 {
            self.staged + self.cloned
        }
    }

    thread_local! {
        static LINK_WORK: Cell<LinkWork> = const { Cell::new(LinkWork::ZERO) };
        static REPAIR_RENDEZVOUS: Cell<Option<RepairRendezvous>> = const { Cell::new(None) };
    }

    /// Record an input placed by clone, which reads and writes no byte.
    pub(super) fn record_link_clone(bytes: u64) {
        LINK_WORK.with(|work| {
            let mut current = work.get();
            current.cloned += bytes;
            work.set(current);
        });
    }

    /// Let both test callers observe the damaged target before either can claim its repair.
    pub(super) fn align_repairers() -> io::Result<()> {
        if let Some((ready, peer)) = REPAIR_RENDEZVOUS.with(Cell::take) {
            ready.send(()).map_err(io::Error::other)?;
            peer.recv_timeout(Duration::from_secs(10)).map_err(io::Error::other)?;
        }
        Ok(())
    }

    /// Observe bytes read from the source and written to private stage by the production copy.
    pub(super) fn record_link_copy(bytes: u64) {
        LINK_WORK.with(|work| {
            let mut current = work.get();
            current.read += bytes;
            current.staged += bytes;
            work.set(current);
        });
    }

    /// Attribute production digest reads to the original source, private temporary, or settled target.
    pub(super) fn record_link_hash(path: &Path, bytes: u64) {
        LINK_WORK.with(|work| {
            let mut current = work.get();
            current.read += bytes;
            if path.extension() == Some(OsStr::new("tmp")) {
                current.temporary_hash += bytes;
            } else if path.parent().and_then(Path::parent).and_then(Path::file_name) == Some(OsStr::new("sha256")) {
                current.final_hash += bytes;
            } else {
                current.source_hash += bytes;
            }
            work.set(current);
        });
    }

    /// Return the bytes processed since the previous observation.
    pub(crate) fn take_link_work() -> LinkWork {
        LINK_WORK.with(|work| work.replace(LinkWork::ZERO))
    }

    /// A fresh directory for one test.
    fn scratch(name: &str) -> io::Result<PathBuf> {
        let directory = std::env::temp_dir().join(format!("incan-stable-link-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory)?;
        Ok(directory)
    }

    /// A link's arguments naming `sdk` as rustc names it.
    fn link_naming(sdk: &Path) -> Vec<String> {
        vec![
            "main.o".into(),
            "-syslibroot".into(),
            sdk.to_string_lossy().into_owned(),
            "-o".into(),
            "main".into(),
        ]
    }

    /// An empty file at `path`, with its directories.
    fn touch(path: &Path) -> io::Result<()> {
        fs::create_dir_all(path.parent().ok_or_else(|| io::Error::other("no parent"))?)?;
        fs::write(path, b"")
    }

    /// A link runs the linker beside its SDK directly, in Xcode's layout and in the Command Line Tools'.
    #[test]
    fn a_link_runs_the_linker_beside_its_sdk() -> io::Result<()> {
        let root = scratch("sdk-linker")?;
        let xcode = root.join("Xcode.app/Contents/Developer");
        let xcode_linker = xcode.join("Toolchains/XcodeDefault.xctoolchain/usr/bin/ld");
        touch(&xcode_linker)?;
        let xcode_sdk = xcode.join("Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk");
        assert_eq!(linker(&link_naming(&xcode_sdk), false), xcode_linker);
        let tools = root.join("CommandLineTools");
        let tools_linker = tools.join("usr/bin/ld");
        touch(&tools_linker)?;
        assert_eq!(
            linker(&link_naming(&tools.join("SDKs/MacOSX.sdk")), false),
            tools_linker
        );
        fs::remove_dir_all(root)
    }

    /// The launcher still chooses when a toolchain is selected by name, no SDK is named, or the SDK has no linker.
    #[test]
    fn the_launcher_links_where_no_sdk_linker_is_certain() -> io::Result<()> {
        let root = scratch("launcher")?;
        let tools = root.join("CommandLineTools");
        touch(&tools.join("usr/bin/ld"))?;
        let sdk = tools.join("SDKs/MacOSX.sdk");
        assert_eq!(linker(&link_naming(&sdk), true), Path::new(LAUNCHER));
        assert_eq!(linker(&["main.o".to_owned()], false), Path::new(LAUNCHER));
        let bare = root.join("Elsewhere/SDKs/MacOSX.sdk");
        assert_eq!(linker(&link_naming(&bare), false), Path::new(LAUNCHER));
        assert_eq!(
            linker(&link_naming(&root.join("MacOSX.sdk")), false),
            Path::new(LAUNCHER)
        );
        fs::remove_dir_all(root)
    }

    /// Reuse a published target without repeated payload work and replace it whole when its settled bytes drift.
    #[test]
    fn a_damaged_content_name_is_replaced_whole() -> io::Result<()> {
        let root = scratch("damaged")?;
        let store = root.join("store");
        let object = root.join("unit.o");
        let bytes = b"object bytes";
        let length = u64::try_from(bytes.len()).map_err(io::Error::other)?;
        fs::write(&object, bytes)?;
        let _ = take_link_work();
        let published = stable_input(&store, &object, "o")?;
        let publication = take_link_work();
        // A receipt is recorded only once the file clock has left the change's tick (at most one kernel tick on Linux),
        // so the first use after that may hash; the reuse after it answers from the receipts.
        settle_test_inputs(&[&object, &published])?;
        assert!(verified_content_object(&store, &store, &published));
        assert_eq!(stable_input(&store, &object, "o")?, published);
        let first_settled = take_link_work();
        assert!(verified_content_object(&store, &store, &published));
        assert_eq!(stable_input(&store, &object, "o")?, published);
        let reuse = take_link_work();
        assert_eq!(fs::read(&published)?, bytes);

        // The old witness stays on disk while the same inode's contents change under its original size and mtime.
        let original = fs::metadata(&published)?;
        let stale = damage_without_mtime_change(&published, &original)?;
        assert_eq!(stale.ino(), original.ino());
        assert_eq!(stale.len(), original.len());
        assert_eq!(stale.modified()?, original.modified()?);
        assert!(!verified_content_object(&store, &store, &published));
        let refusal = take_link_work();
        assert_eq!(refusal.final_hash, length);

        // Repair publishes a different inode, and concurrent initial claimants agree on one verified target.
        let repaired = stable_input(&store, &object, "o")?;
        let _ = take_link_work();
        assert_eq!(repaired, published);
        assert_ne!(fs::metadata(&repaired)?.ino(), stale.ino());
        assert_eq!(fs::read(&repaired)?, bytes);
        settle_test_inputs(&[&repaired])?;
        assert!(verified_content_object(&store, &store, &repaired));
        let _ = take_link_work();
        assert!(verified_content_object(&store, &store, &repaired));
        let repaired_reuse = take_link_work();
        verify_concurrent_publication(&root, &store)?;
        let repair_staged = verify_concurrent_repair(&store, &object, &repaired, bytes)?;
        fs::remove_dir_all(root)?;

        assert!(
            publication.hashed() + reuse.hashed() <= length * 2
                && publication.read + reuse.read <= length * 3
                && publication.placed() + reuse.placed() == length
                && first_settled.placed() == 0
                && first_settled.hashed() <= length * 2
                && reuse == LinkWork::ZERO
                && repaired_reuse == LinkWork::ZERO
                && repair_staged == length,
            "link work persisted across publication and reuse: {publication:?}, first settled use {first_settled:?}, {reuse:?}, repair reuse {repaired_reuse:?}, concurrent repair staging {repair_staged}"
        );
        Ok(())
    }

    /// On one volume a link input is placed by clone: no byte is copied, and the placed file is its own read-only file
    /// with the source's bytes, which outlive the source while the source keeps its own permissions.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_link_input_on_the_same_volume_is_placed_by_clone() -> io::Result<()> {
        let root = scratch("clone")?;
        let store = root.join("store");
        let object = root.join("unit.o");
        let bytes = b"cloned object bytes";
        fs::write(&object, bytes)?;
        let source_mode = fs::metadata(&object)?.permissions();
        let _ = take_link_work();
        let placed = stable_input(&store, &object, "o")?;
        let work = take_link_work();
        let length = u64::try_from(bytes.len()).map_err(io::Error::other)?;
        assert_eq!(
            (work.cloned, work.staged),
            (length, 0),
            "the input was not placed by clone: {work:?}"
        );
        assert_eq!(fs::read(&placed)?, bytes);
        assert!(fs::metadata(&placed)?.permissions().readonly());
        assert_eq!(fs::metadata(&object)?.permissions(), source_mode);
        assert_ne!(fs::metadata(&placed)?.ino(), fs::metadata(&object)?.ino());
        fs::remove_file(&object)?;
        assert_eq!(fs::read(&placed)?, bytes);
        fs::remove_dir_all(root)
    }

    /// Where the filesystem refuses a clone, the verified bytes are copied into a read-only file of their own.
    #[test]
    fn the_copy_route_places_the_same_bytes_in_a_read_only_file() -> io::Result<()> {
        let root = scratch("copy-route")?;
        let store = root.join("store");
        let object = root.join("unit.o");
        let target = root.join("placed.o");
        let bytes = b"copied object bytes";
        fs::write(&object, bytes)?;
        fs::create_dir_all(&store)?;
        let mut source = LinkInput::admit(&store, &object, None)?;
        let _ = take_link_work();
        let output = copy_bytes(&mut source, &target)?;
        seal_placed(&output, &target)?;
        let work = take_link_work();
        let length = u64::try_from(bytes.len()).map_err(io::Error::other)?;
        assert_eq!(
            (work.cloned, work.staged),
            (0, length),
            "the input was not placed by copy: {work:?}"
        );
        assert_eq!(fs::read(&target)?, bytes);
        assert!(fs::metadata(&target)?.permissions().readonly());
        assert_ne!(fs::metadata(&target)?.ino(), fs::metadata(&object)?.ino());
        fs::remove_dir_all(root)
    }

    /// A change settles only once the file clock has left its tick; a whole-second time once its second has passed.
    #[test]
    fn a_change_settles_once_the_file_clock_leaves_its_tick() {
        assert!(!settled_change((10, 5), Some((10, 5))));
        assert!(settled_change((10, 5), Some((10, 6))));
        assert!(!settled_change((10, 0), Some((10, 999_999_999))));
        assert!(settled_change((10, 0), Some((11, 0))));
        assert!(!settled_change((10, 5), None));
    }

    /// Change bytes in place while preserving the input's length, modification time and read-only mode.
    fn damage_without_mtime_change(path: &Path, original: &fs::Metadata) -> io::Result<fs::Metadata> {
        let mut permissions = original.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions)?;
        fs::write(path, b"Object bytes")?;
        fs::OpenOptions::new()
            .write(true)
            .open(path)?
            .set_times(fs::FileTimes::new().set_modified(original.modified()?))?;
        fs::set_permissions(path, original.permissions())?;
        fs::metadata(path)
    }

    /// Race two ordinary claimants to the same content while each owns its own staging work.
    fn verify_concurrent_publication(root: &Path, store: &Path) -> io::Result<()> {
        let source = root.join("parallel.o");
        let bytes = b"parallel object";
        fs::write(&source, bytes)?;
        let barrier = Barrier::new(2);
        let (first, second) = std::thread::scope(|scope| -> io::Result<_> {
            let contender = scope.spawn(|| {
                barrier.wait();
                stable_input(store, &source, "o")
            });
            barrier.wait();
            let first = stable_input(store, &source, "o");
            let second = contender
                .join()
                .map_err(|_| io::Error::other("concurrent claimant panicked"))?;
            Ok((first?, second?))
        })?;
        assert_eq!(first, second);
        assert_eq!(fs::read(&first)?, bytes);
        assert!(verified_content_object(store, store, &first));
        Ok(())
    }

    /// Overlapping repairs return the same verified target and stage a single replacement in total.
    fn verify_concurrent_repair(store: &Path, source: &Path, target: &Path, bytes: &[u8]) -> io::Result<u64> {
        let original = fs::metadata(target)?;
        let stale = damage_without_mtime_change(target, &original)?;
        let claim = |rendezvous| -> io::Result<(PathBuf, LinkWork)> {
            REPAIR_RENDEZVOUS.with(|pending| pending.set(Some(rendezvous)));
            let _ = take_link_work();
            let selected = stable_input(store, source, "o");
            let _ = REPAIR_RENDEZVOUS.with(Cell::take);
            let staged = take_link_work();
            Ok((selected?, staged))
        };
        let (first_ready, observe_first) = mpsc::channel();
        let (second_ready, observe_second) = mpsc::channel();
        let ((first, first_work), (second, second_work)) = std::thread::scope(|scope| -> io::Result<_> {
            let contender = scope.spawn(move || claim((second_ready, observe_first)));
            let first = claim((first_ready, observe_second));
            let second = contender
                .join()
                .map_err(|_| io::Error::other("concurrent repairer panicked"))?;
            Ok((first?, second?))
        })?;
        assert_eq!(first, target);
        assert_eq!(second, target);
        assert_ne!(fs::metadata(target)?.ino(), stale.ino());
        assert_eq!(fs::read(target)?, bytes);
        assert!(verified_content_object(store, store, target));
        Ok(first_work.placed() + second_work.placed())
    }
}

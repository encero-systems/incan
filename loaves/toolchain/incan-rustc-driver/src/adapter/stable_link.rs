//! Darwin linker boundary that gives development objects durable, content-derived debug-map paths.

use incan_platform_clock::{settled_change, stamp_clock};
use internal_models_bindings::FileStatus;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "completed_objects.rs"]
mod completed_objects;
#[path = "file_stamps.rs"]
mod file_stamps;
#[path = "issued_note.rs"]
pub(crate) mod issued_note;
#[path = "whole_file.rs"]
pub(crate) mod whole_file;
#[cfg(windows)]
#[path = "windows_link_command.rs"]
mod windows_link_command;
#[cfg(windows)]
#[path = "windows_link_names.rs"]
mod windows_link_names;
#[cfg(windows)]
#[path = "windows_replace.rs"]
mod windows_replace;

pub(crate) use completed_objects::{CompletedObject, CompletedObjects, LinkedObject, LinkedObjects, PreviousObject};
use file_stamps::newest_change;
pub(crate) use file_stamps::{file_id, file_identity, file_name, file_object, open_unfollowed};

/// Private argument through which the adapter supplies its already validated absolute native store.
/// A governed link can use only the predecessor objects staged by Oven for this request.
pub(crate) const ADMITTED_OBJECTS_ARGUMENT: &str = "--incan-admitted-objects=";
/// The Linux development linker forwards to the selected compiler driver.
pub(crate) const NATIVE_LINKER_ARGUMENT: &str = "--incan-native-linker=";
pub(crate) const STORE_ARGUMENT: &str = "--incan-link-input-store=";
/// The current compiler's optional completed regular-object handoff, owned by its private output lease.
pub(crate) const COMPLETED_ARGUMENT: &str = "--incan-link-completed-objects=";
const COMPLETED_LIMIT: u64 = 4 * 1024 * 1024;

struct CompletedLink {
    note: PathBuf,
    receipt: File,
    received_identity: String,
    finalized: PathBuf,
    sources: BTreeMap<PathBuf, CompletedObject>,
    previous: BTreeMap<String, PreviousObject>,
    linked: Vec<LinkedObject>,
}

/// The system's `ld` launcher, which finds the selected toolchain's linker on every start.
const LAUNCHER: &str = "/usr/bin/ld";

/// The arguments of this process as a link reads them. On Windows rustc puts nearly every linker command line in one
/// `@<file>`, because the system limits its length; those of a development link are read from it.
pub(crate) fn received(arguments: Vec<String>) -> io::Result<Vec<String>> {
    #[cfg(windows)]
    if let [only] = arguments.as_slice()
        && let Some(listed) = only.strip_prefix('@')
    {
        let listed = windows_link_command::read(Path::new(listed))?;
        if listed.iter().any(|argument| argument.starts_with(STORE_ARGUMENT)) {
            return Ok(listed);
        }
    }
    Ok(arguments)
}

/// Replace every direct object or archive input with an immutable content-named copy, then preserve ld's status and
/// diagnostics. Rust rlibs are archives even when their published Bakery path has no extension. The two halves of a
/// link, preparing the inputs and running ld, are each an invocation span, so a trace splits the link.
///
/// `arguments` are those that [`received`] returned.
pub(crate) fn run(arguments: &[String]) -> io::Result<i32> {
    let store = link_store(arguments)?;
    let admitted = selected_path(arguments, ADMITTED_OBJECTS_ARGUMENT)?;
    let mut completed = CompletedLink::open(arguments)?;
    let mut rewritten = stable_arguments(&store, admitted, arguments, completed.as_mut())?;
    let mut link = match selected_path(arguments, NATIVE_LINKER_ARGUMENT)? {
        Some(program) => Command::new(program),
        None if cfg!(windows) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("a Windows link must name its linker with {NATIVE_LINKER_ARGUMENT}"),
            ));
        }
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
    #[cfg(windows)]
    let _passed = windows_link_command::pass(&mut link, &rewritten, &store)?;
    #[cfg(unix)]
    link.args(rewritten);
    let status = link.status()?;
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
    /// Accept one compiler-owned private note beside the exact output this invocation will link. A note that is not the
    /// issued file, or that another user can reach, ends the link with the reason.
    fn open(arguments: &[String]) -> io::Result<Option<Self>> {
        let Some((note, issued, directory)) = Self::issued(arguments) else {
            return Ok(None);
        };
        let (receipt, status) = issued_note::open(note, issued, COMPLETED_LIMIT)?;
        Ok(Self::read(note, &directory, receipt, &status))
    }

    /// The one note these arguments name beside their one output, the file name it was issued under, and its folder.
    fn issued(arguments: &[String]) -> Option<(&Path, &str, PathBuf)> {
        let mut notes = arguments
            .iter()
            .filter_map(|value| value.strip_prefix(COMPLETED_ARGUMENT));
        let named = notes.next()?;
        let (device, _) = named.split_once(':')?;
        let (inode, note) = named[device.len() + 1..].split_once(':')?;
        let note = Path::new(note);
        let mut outputs = link_outputs(arguments);
        let output = outputs.next()?;
        let directory = output.parent()?;
        if notes.next().is_some()
            || outputs.next().is_some()
            || !note.is_absolute()
            || note.parent()? != directory
            || !note.file_name()?.to_str()?.starts_with(issued_note::NOTE_PREFIX)
        {
            return None;
        }
        Some((note, &named[..device.len() + 1 + inode.len()], directory.to_owned()))
    }

    /// Read the objects an accepted note names; contents that do not describe this link give none.
    fn read(note: &Path, directory: &Path, mut receipt: File, status: &FileStatus) -> Option<Self> {
        let received_identity = file_identity(status);
        let mut bytes = Vec::new();
        (&mut receipt).take(COMPLETED_LIMIT + 1).read_to_end(&mut bytes).ok()?;
        if u64::try_from(bytes.len()).ok()? > COMPLETED_LIMIT {
            return None;
        }
        let completed = CompletedObjects::decode(bytes).ok()?;
        if file_identity(&FileStatus::of_file(&receipt).ok()?) != received_identity {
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
                && completed.continues(prior)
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
            let current = FileStatus::of_path(&self.note, false)?;
            if !current.regular
                || file_identity(&current) != self.received_identity
                || file_identity(&FileStatus::of_file(&self.receipt)?) != self.received_identity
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
            writer.write_all(&linked.encode()?)?;
            writer.flush()
        })();
        let _ = written;
    }
}

/// The current issued argument is still the exact regular file returned by the backend.
fn current_object(object: &CompletedObject) -> bool {
    FileStatus::of_path(&object.source, false)
        .is_ok_and(|found| found.regular && file_identity(&found) == object.source_identity)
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
        let Ok(before) = FileStatus::of_path(object, false) else {
            return false;
        };
        before.regular
            && before.readonly
            && identified_digest(memo, object, link_input_digest).is_ok_and(|observed| observed == digest)
            && FileStatus::of_path(object, false).is_ok_and(|after| file_identity(&before) == file_identity(&after))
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

/// The outputs a link names: `-o <path>`, and on Windows `/OUT:<path>`.
fn link_outputs(arguments: &[String]) -> impl Iterator<Item = &Path> {
    let named = arguments
        .windows(2)
        .filter(|pair| pair[0] == "-o")
        .map(|pair| Path::new(&pair[1]));
    let windows = arguments
        .iter()
        .filter(|_| cfg!(windows))
        .filter_map(|argument| argument.strip_prefix("/OUT:").map(Path::new));
    named.chain(windows)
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
        let lease = open_shard_lease(&directory)?;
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

    let temporary = whole_file::draw_name(&directory, &format!(".{}.", source.digest))?;
    let copied = copy_object(&mut source, &temporary).and_then(|()| {
        if damaged {
            replace_read_only(&temporary, &target)?;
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

/// Every governed ld operand names its published location beneath the debug-map prefix. Exact predecessor bytes stay in
/// read-only staging; the Platform supplies a private symbolic link, protected hard link or verified copy without
/// requiring a Windows symbolic-link privilege.
fn mirror_admitted_object(store: &Path, path: &Path, admitted: Option<&Path>) -> io::Result<PathBuf> {
    let Some(root) = admitted else {
        return Ok(path.to_owned());
    };
    let digest = content_object_digest(root, path).ok_or_else(published_content_error)?;
    let target = content_object_path(store, digest).ok_or_else(published_content_error)?;
    fs::create_dir_all(target.parent().ok_or_else(published_content_error)?)?;
    let source = path.to_str().ok_or_else(published_content_error)?;
    let name = target.to_str().ok_or_else(published_content_error)?;
    if incan_platform_clock::name_leads_to(name, source)? {
        return Ok(target);
    }
    match fs::symlink_metadata(&target) {
        // A damaged existing publication is repaired by the ordinary verified publisher, not by changing the
        // permissions of a name that may still share its payload's identity.
        Ok(_) => return stable_input_from(store, None, path, "o"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    incan_platform_clock::immutable_file_name(source, name)?;
    Ok(target)
}

/// Put a finished file in the place of a damaged one, so that the name always holds one or the other. Both are
/// read-only, which stops a rename on Windows alone.
fn replace_read_only(finished: &Path, damaged: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        windows_replace::replace_read_only(finished, damaged)
    }
    #[cfg(unix)]
    {
        fs::rename(finished, damaged)
    }
}

/// Open the lease that repairers of one shard take. Windows locks no folder, so a file inside the shard stands for it.
fn open_shard_lease(shard: &Path) -> io::Result<File> {
    if cfg!(windows) {
        return OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(shard.join(".repair.lock"));
    }
    File::open(shard)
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
        let status = FileStatus::of_file(&file)?;
        let stamp = file_identity(&status);
        let record = identity_record(store, &status);
        let (digest, recordable) = match recorded_digest(&record, &stamp) {
            Some(digest) => (digest, false),
            None => {
                // The clock is read before the bytes, so a write it misses carries a newer time than a settled change.
                let recordable = settled_change(newest_change(&status), stamp_clock());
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
            size: status.size.cast_unsigned(),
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
        if file_identity(&FileStatus::of_file(&self.file)?) == self.stamp
            && file_identity(&FileStatus::of_path(self.path, true)?) == self.stamp
        {
            return Ok(());
        }
        Err(changed_while_copying())
    }
}

/// Verify the newly published file after the temporary name is gone and admit its settled identity.
fn verify_published_input(store: &Path, target: &Path, expected: &str) -> io::Result<()> {
    let before = FileStatus::of_path(target, false)?;
    if before.regular && before.readonly {
        let observed = LinkInput::admit(store, target, Some(expected))?;
        if observed.stamp == file_identity(&before)
            && file_identity(&FileStatus::of_path(target, false)?) == observed.stamp
        {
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
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;

        // SAFETY: `output` is open for the whole call, so its descriptor is valid.
        if unsafe { libc::fsync(output.as_raw_fd()) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    // Windows has one flush, and no clone is placed there: `output` was opened to write, as the flush requires.
    #[cfg(windows)]
    output.sync_all()?;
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
    use std::os::fd::AsRawFd;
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
    let status = FileStatus::of_path(path, true)?;
    let before = file_identity(&status);
    let record = identity_record(store, &status);
    if let Some(digest) = recorded_digest(&record, &before) {
        return Ok(digest);
    }
    // The clock is read before the bytes, so a write it misses carries a newer time than a settled change.
    let recordable = settled_change(newest_change(&status), stamp_clock());
    let digest = hash(path)?;
    if recordable && file_identity(&FileStatus::of_path(path, true)?) == before {
        record_identity(&record, &format!("{before} {digest}\n"));
    }
    Ok(digest)
}

/// Select the existing per-inode receipt location for one observed input.
fn identity_record(store: &Path, status: &FileStatus) -> PathBuf {
    store
        .join("link-inputs/identities")
        .join(format!("{}-{}", status.volume.cast_unsigned(), file_id(status)))
}

/// Use the same digest memo for a finalized rustc slot after the output holder removes its hard links.
pub(crate) fn remember_regular_digest(store: &Path, status: &FileStatus, digest: &str) {
    if settled_change(newest_change(status), stamp_clock()) {
        RegularDigestMemo::new(store, status).remember(digest);
    }
}

/// A finalized regular slot's local digest memo, bound to one observed file generation.
pub(crate) struct RegularDigestMemo {
    record: PathBuf,
    stamp: String,
}

impl RegularDigestMemo {
    /// Locate the existing per-inode memo and capture the full file stamp for matching its contents.
    pub(crate) fn new(store: &Path, status: &FileStatus) -> Self {
        Self {
            record: identity_record(store, status),
            stamp: file_identity(status),
        }
    }

    /// Read the digest for this generation without opening the object.
    pub(crate) fn recall(&self) -> Option<String> {
        recorded_digest(&self.record, &self.stamp)
    }

    /// Fill a missing memo only once the captured stamp has settled and the same regular slot hashes to the witness.
    pub(crate) fn settle(&self, path: &Path, status: &FileStatus, expected: &str) -> bool {
        if !settled_change(newest_change(status), stamp_clock()) {
            return false;
        }
        let Ok(mut file) = open_unfollowed(OpenOptions::new().read(true), path) else {
            return false;
        };
        if !FileStatus::of_file(&file).is_ok_and(|opened| self.matches(&opened))
            || !traced_link_digest(path, || digest_bytes(path, &mut file)).is_ok_and(|digest| digest == expected)
            || !FileStatus::of_file(&file).is_ok_and(|after| self.matches(&after))
            || !FileStatus::of_path(path, false).is_ok_and(|current| self.matches(&current))
        {
            return false;
        }
        self.remember(expected);
        true
    }

    /// Bind an opened or named regular file to the exact generation captured at lookup.
    fn matches(&self, status: &FileStatus) -> bool {
        status.regular && file_identity(status) == self.stamp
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

/// Wait for the production clock to admit each test input's last change before testing a memo hit.
#[cfg(test)]
pub(super) fn settle_test_inputs(paths: &[&Path]) -> io::Result<()> {
    for path in paths {
        let newest = newest_change(&FileStatus::of_path(path, true)?);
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
    let _ = fs::create_dir_all(directory).and_then(|()| whole_file::publish(record, [text.into()]));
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
        FileStatus, LAUNCHER, LinkInput, copy_bytes, linker, seal_placed, settle_test_inputs, settled_change,
        stable_input, verified_content_object,
    };
    use std::cell::Cell;
    use std::ffi::OsStr;
    use std::fs;
    use std::io;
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

    /// A link publishes its input although stopped links with the same process id left their temporary files.
    #[test]
    fn a_leftover_temporary_file_stops_no_link() -> io::Result<()> {
        let root = scratch("leftover")?;
        let (store, object) = (root.join("store"), root.join("unit.o"));
        fs::write(&object, b"object bytes")?;
        let digest = super::file_digest(&object)?;
        let shard = store.join("link-inputs/sha256").join(&digest[..2]);
        fs::create_dir_all(&shard)?;
        let left = format!(".{digest}.{}", std::process::id());
        (0..256).try_for_each(|number| fs::write(shard.join(format!("{left}.{number}.tmp")), ""))?;
        assert_eq!(fs::read(stable_input(&store, &object, "o")?)?, b"object bytes");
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
        let original = FileStatus::of_path(&published, true)?;
        let stale = damage_without_mtime_change(&published)?;
        assert!(stale.same_file(&original));
        assert_eq!(stale.size, original.size);
        assert_eq!(
            (stale.modified_seconds, stale.modified_nanos),
            (original.modified_seconds, original.modified_nanos)
        );
        assert!(!verified_content_object(&store, &store, &published));
        let refusal = take_link_work();
        assert_eq!(refusal.final_hash, length);

        // Repair publishes a different inode, and concurrent initial claimants agree on one verified target.
        let repaired = stable_input(&store, &object, "o")?;
        let _ = take_link_work();
        assert_eq!(repaired, published);
        assert!(!FileStatus::of_path(&repaired, true)?.same_file(&stale));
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

    /// Windows gives a staged object a second name in the store, and a wrong object already there is replaced whole
    /// without a change to the staged one.
    #[cfg(windows)]
    #[test]
    fn a_staged_object_gets_a_second_name_in_the_store() -> io::Result<()> {
        let root = scratch("staged")?;
        let (staging, store, object) = (root.join("staging"), root.join("store"), root.join("unit.o"));
        fs::write(&object, b"object bytes")?;
        let staged = stable_input(&staging, &object, "o")?;
        let mirrored = super::mirror_admitted_object(&store, &staged, Some(&staging))?;
        let original = FileStatus::of_path(&staged, true)?;
        assert!(mirrored.starts_with(&store) && FileStatus::of_path(&mirrored, true)?.same_file(&original));
        assert_eq!(
            super::mirror_admitted_object(&store, &staged, Some(&staging))?,
            mirrored
        );

        incan_platform_clock::remove_file_name(mirrored.to_str().ok_or_else(super::published_content_error)?)?;
        fs::write(&mirrored, b"Object bytes")?;
        assert_eq!(
            super::mirror_admitted_object(&store, &staged, Some(&staging))?,
            mirrored
        );
        assert_eq!(fs::read(&mirrored)?, b"object bytes");
        assert!(FileStatus::of_path(&staged, true)?.readonly);
        fs::remove_dir_all(root)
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
        assert!(!FileStatus::of_path(&placed, true)?.same_file(&FileStatus::of_path(&object, true)?));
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
        assert!(!FileStatus::of_path(&target, true)?.same_file(&FileStatus::of_path(&object, true)?));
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
    fn damage_without_mtime_change(path: &Path) -> io::Result<FileStatus> {
        let original = fs::metadata(path)?;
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
        FileStatus::of_path(path, true)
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
        let stale = damage_without_mtime_change(target)?;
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
        assert!(!FileStatus::of_path(target, true)?.same_file(&stale));
        assert_eq!(fs::read(target)?, bytes);
        assert!(verified_content_object(store, store, target));
        Ok(first_work.placed() + second_work.placed())
    }
}

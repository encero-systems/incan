//! Preserve one ordinary link's regular products for a later, independently selected request.

use super::PrivateOutput;
use super::stable_link::issued_note::NOTE_PREFIX;
use super::stable_link::{
    COMPLETED_ARGUMENT, LinkedObjects, PreviousObject, RegularDigestMemo, content_object_digest, content_object_path,
    file_identity, file_name, open_unfollowed, remember_regular_digest,
};
use crate::byte_lengths::recorded_length;
use incan_platform_clock::create_private;
use internal_models_bindings::FileStatus;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};

#[path = "saved_link_slots.rs"]
mod saved_link_slots;

use saved_link_slots::SavedSlots;

pub(crate) const PREDECESSOR_LOCATOR: &str = "native-link-predecessor.json";
const PRODUCT_LIMIT: u64 = 4 * 1024 * 1024;
const LEGACY_FORMAT: u32 = 1;
const FORMAT: u32 = 2;

/// Private handoff owned by the compiler until the ordinary link and output publish return.
pub(super) struct LinkCapture<'a> {
    receipt: tempfile::NamedTempFile,
    native_store: &'a Path,
    incremental: &'a Path,
    previous: BTreeMap<String, PreviousObject>,
}

impl<'a> LinkCapture<'a> {
    /// Bind the current linker option to the issuer's fresh private file and exact output holder.
    pub(super) fn issue(
        environment: Option<(&'a PrivateOutput, &'a Path)>,
        arguments: &mut Vec<String>,
        locator: Option<&Path>,
        admitted: Option<&Path>,
    ) -> Option<Self> {
        let (held, native_store) = environment?;
        let incremental = held.session.as_deref()?;
        let receipt = issue_note(held.path.parent()?)
            .inspect_err(|reason| eprintln!("warning: the next link cannot reuse this link's objects: {reason}"))
            .ok()?;
        let status = FileStatus::of_file(receipt.as_file()).ok()?;
        arguments.push(format!(
            "-Clink-arg={COMPLETED_ARGUMENT}{}:{}",
            file_name(&status),
            receipt.path().display(),
        ));
        let selected = match admitted {
            Some(root) => read_admitted(root).map(SelectedLink::Canonical),
            None => locator.and_then(|path| {
                read_previous(path, native_store).unwrap_or_else(|reason| {
                    eprintln!("warning: this link does not reuse the previous link's objects: {reason}");
                    None
                })
            }),
        };
        let previous = previous(selected, native_store, incremental, admitted);
        Some(Self {
            receipt,
            native_store,
            incremental,
            previous,
        })
    }

    /// Move earlier authority into the backend while the compiler keeps the exact issued file.
    pub(super) fn backend_input(&mut self) -> Option<(File, BTreeMap<String, PreviousObject>)> {
        Some((
            self.receipt.as_file().try_clone().ok()?,
            std::mem::take(&mut self.previous),
        ))
    }

    /// Stage a candidate only after the native link and loader record have succeeded.
    pub(super) fn store_result(self, output: &Path) {
        store_result(self.receipt.as_file(), output, self.native_store, self.incremental);
    }
}

/// Create the note of one link in `folder`, which its owner alone can reach from its first moment.
fn issue_note(folder: &Path) -> io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new().prefix(NOTE_PREFIX).make_in(folder, |path| {
        create_private(
            path.to_str()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the output folder is not Unicode"))?,
        )
    })
}

#[derive(Deserialize)]
struct SelectedReceipt {
    path: PathBuf,
    sha256: String,
}

#[derive(Deserialize)]
struct LegacyProduct {
    group: String,
    product: PreviousObject,
    saved_identity: String,
}

#[derive(Deserialize)]
struct LegacyLink {
    format: u32,
    finalized: PathBuf,
    products: Vec<LegacyProduct>,
}

/// The content record of the link. Session placement and cache transfers are local observations.
#[derive(Deserialize, Serialize)]
struct StoredProduct {
    group: String,
    saved_name: String,
    sha256: String,
}

#[derive(Deserialize, Serialize)]
struct StoredLink {
    format: u32,
    products: Vec<StoredProduct>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SelectedLink {
    Canonical(StoredLink),
    Legacy(LegacyLink),
}

/// Read only the earlier product independently admitted by Oven, while the current native holder owns the session.
fn previous(
    selected: Option<SelectedLink>,
    native_store: &Path,
    incremental: &Path,
    admitted: Option<&Path>,
) -> BTreeMap<String, PreviousObject> {
    match selected {
        Some(SelectedLink::Canonical(link)) if link.format == FORMAT => {
            canonical_products(link, admitted.unwrap_or(native_store), incremental, native_store)
        }
        Some(SelectedLink::Legacy(link)) if link.format == LEGACY_FORMAT => {
            legacy_products(link, native_store, incremental)
        }
        _ => BTreeMap::new(),
    }
}

/// Admit the same saved slot and observation used by the earlier format, while an old Bakery is still readable.
fn legacy_products(selected: LegacyLink, native_store: &Path, incremental: &Path) -> BTreeMap<String, PreviousObject> {
    let mut prior = BTreeMap::new();
    if !finalized_in(&selected.finalized, incremental) {
        return prior;
    }
    for record in selected.products {
        let product = record.product;
        if !regular_name(&product.saved_name) || content_object_digest(native_store, &product.selected).is_none() {
            continue;
        }
        if !FileStatus::of_path(&selected.finalized.join(&product.saved_name), false).is_ok_and(|status| {
            status.regular && product.names(&status) && file_identity(&status) == record.saved_identity
        }) {
            continue;
        }
        if prior.insert(record.group, product).is_some() {
            return BTreeMap::new();
        }
    }
    prior
}

/// Keep work counts with the collection so a trace distinguishes direct probes from predecessor recovery.
#[derive(Default)]
struct SlotWork {
    probes: usize,
    sessions: usize,
}

/// One observed local slot and the memo of its exact file generation.
struct ObservedSlot {
    relative: PathBuf,
    path: PathBuf,
    status: FileStatus,
    memo: RegularDigestMemo,
    digest: Option<String>,
    rejected: Option<String>,
}

impl ObservedSlot {
    /// Observe one named regular slot and consult its memo once.
    fn open(root: &Path, relative: &Path, name: &str, store: &Path, work: &mut SlotWork) -> Option<Self> {
        let path = root.join(relative).join(name);
        work.probes += 1;
        let status = FileStatus::of_path(&path, false).ok()?;
        if !status.regular {
            return None;
        }
        let memo = RegularDigestMemo::new(store, &status);
        let digest = memo.recall();
        Some(Self {
            relative: relative.to_owned(),
            path,
            status,
            memo,
            digest,
            rejected: None,
        })
    }

    /// Keep a memo hit or authenticate an unrecorded generation against the selected content digest.
    fn matches(&self, digest: &str) -> bool {
        match self.digest.as_deref() {
            Some(memoized) => memoized == digest,
            None if self.rejected.as_deref() == Some(digest) => false,
            None => self.memo.settle(&self.path, &self.status, digest),
        }
    }

    /// Construct the linker's local observation of a saved slot.
    fn previous(&self, saved_name: String, selected: PathBuf) -> PreviousObject {
        PreviousObject::observed(saved_name, selected, &self.status)
    }
}

/// Read the selected product's locator. Collect unresolved predecessor names in one indexed session walk.
fn canonical_products(
    selected: StoredLink,
    native_store: &Path,
    incremental: &Path,
    memo_store: &Path,
) -> BTreeMap<String, PreviousObject> {
    let (prior, work) = collect_canonical_products(selected, native_store, incremental, memo_store);
    tracing::trace!(target: "incan::invocation", phase = "canonical_link_slots", probes = work.probes, sessions = work.sessions);
    prior
}

/// Admit a direct observation once per current product, then collect only unresolved predecessor names.
fn collect_canonical_products(
    selected: StoredLink,
    native_store: &Path,
    incremental: &Path,
    memo_store: &Path,
) -> (BTreeMap<String, PreviousObject>, SlotWork) {
    let persisted = SavedSlots::read(incremental);
    let mut placed = SavedSlots::default();
    let mut work = SlotWork::default();
    let mut prior = BTreeMap::new();
    let mut unresolved = Vec::new();
    let mut checked_sessions = BTreeMap::new();
    let mut direct = BTreeMap::new();

    // ---- Current local placements ----
    for product in selected.products {
        let Some(path) =
            content_object_path(native_store, &product.sha256).filter(|_| regular_name(&product.saved_name))
        else {
            continue;
        };
        let observed = persisted
            .as_ref()
            .and_then(|saved| saved.session(&product.saved_name, &product.sha256))
            .filter(|session| {
                *checked_sessions
                    .entry(session.to_path_buf())
                    .or_insert_with(|| local_session(incremental, session))
            })
            .and_then(|session| ObservedSlot::open(incremental, session, &product.saved_name, memo_store, &mut work));
        if let Some(mut slot) = observed {
            if slot.matches(&product.sha256) {
                placed.insert(&product.saved_name, &product.sha256, &slot.relative);
                if prior
                    .insert(product.group, slot.previous(product.saved_name, path))
                    .is_some()
                {
                    return (BTreeMap::new(), work);
                }
                continue;
            }
            if slot.digest.is_none() {
                slot.rejected = Some(product.sha256.clone());
            }
            direct.insert((slot.relative.clone(), product.saved_name.clone()), slot);
        }
        unresolved.push((product, path));
    }

    // ---- Predecessor placements ----
    if !unresolved.is_empty() {
        let names = unresolved
            .iter()
            .map(|(product, _)| product.saved_name.as_str())
            .collect();
        let mut candidates = older_slots(incremental, memo_store, names, direct, &mut work);
        for (product, path) in unresolved {
            let Some(slot) = candidates
                .get_mut(&product.saved_name)
                .and_then(|slots| slots.canonical_slot(&product.sha256))
            else {
                continue;
            };
            placed.insert(&product.saved_name, &product.sha256, &slot.relative);
            if prior
                .insert(product.group, slot.previous(product.saved_name, path))
                .is_some()
            {
                return (BTreeMap::new(), work);
            }
        }
        if !prior.is_empty() {
            let _ = placed.publish(incremental);
        }
    }
    (prior, work)
}

/// Validate each reached relative crate and session directory once before opening any direct slot from it.
fn local_session(root: &Path, relative: &Path) -> bool {
    relative.parent().is_some_and(|parent| {
        [parent, relative]
            .into_iter()
            .all(|directory| fs::symlink_metadata(root.join(directory)).is_ok_and(|metadata| metadata.is_dir()))
    })
}

/// Index only already existing slots with a demanded name, in the order of the finalized sessions.
fn older_slots(
    incremental: &Path,
    memo_store: &Path,
    names: BTreeSet<&str>,
    mut observed: BTreeMap<(PathBuf, String), ObservedSlot>,
    work: &mut SlotWork,
) -> BTreeMap<String, PriorSlots> {
    let mut indexed: BTreeMap<String, PriorSlots> = BTreeMap::new();
    for session in finalized_sessions(incremental) {
        let Ok(relative) = session.strip_prefix(incremental) else {
            continue;
        };
        work.sessions += 1;
        for entry in fs::read_dir(&session).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|name| names.contains(name)) else {
                continue;
            };
            let slot = observed
                .remove(&(relative.to_owned(), name.to_owned()))
                .or_else(|| ObservedSlot::open(incremental, relative, name, memo_store, work));
            if let Some(slot) = slot {
                indexed.entry(name.to_owned()).or_default().observe(slot);
            }
        }
    }
    indexed
}

/// Index the newest qualifying candidate for each observed digest and keep one unrecorded fallback.
#[derive(Default)]
struct PriorSlots {
    recorded: BTreeMap<String, ObservedSlot>,
    unrecorded: Option<ObservedSlot>,
}

impl PriorSlots {
    /// The session walk supplies newest first, so later matches do not displace the current candidate.
    fn observe(&mut self, mut slot: ObservedSlot) {
        if let Some(digest) = slot.digest.take() {
            self.recorded.entry(digest).or_insert(slot);
        } else if self.unrecorded.is_none() {
            self.unrecorded = Some(slot);
        }
    }

    /// Select a memo directly or authenticate only the newest unrecorded candidate.
    fn canonical_slot(&mut self, digest: &str) -> Option<&ObservedSlot> {
        if let Some(slot) = self.recorded.get(digest) {
            return Some(slot);
        }
        let slot = self.unrecorded.as_mut()?;
        if slot.matches(digest) {
            slot.digest = Some(digest.to_owned());
            return Some(slot);
        }
        slot.rejected = Some(digest.to_owned());
        None
    }
}

/// Inspect only rustc's finalized children, preferring the newest fixed-width session timestamp as rustc does.
fn finalized_sessions(incremental: &Path) -> Vec<PathBuf> {
    let mut sessions = Vec::new();
    for directory in fs::read_dir(incremental).into_iter().flatten().flatten() {
        if directory.file_type().is_ok_and(|kind| kind.is_dir()) {
            for entry in fs::read_dir(directory.path()).into_iter().flatten().flatten() {
                let path = entry.path();
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) && finalized_name(&path) {
                    sessions.push(path);
                }
            }
        }
    }
    sessions.sort_by(|left, right| right.file_name().cmp(&left.file_name()));
    sessions
}

/// Open the exact selected slots Oven staged inside this worker's read-only exchange.
fn read_admitted(root: &Path) -> Option<StoredLink> {
    serde_json::from_slice(&read_regular(&root.join(PREDECESSOR_LOCATOR), PRODUCT_LIMIT)?).ok()
}

/// Resolve only the named CAS member, and admit it by the independent selected publication's digest. A record that
/// another user could have read or replaced is refused with the reason; one that is absent or names nothing usable
/// gives nothing, whoever can reach its folder: a first link has no record and is no cause for a warning.
fn read_previous(locator: &Path, native_store: &Path) -> Result<Option<SelectedLink>, String> {
    let Some((request, products)) = request_folders(locator) else {
        return Ok(None);
    };
    let (Ok(request_metadata), Ok(products_metadata)) = (fs::symlink_metadata(request), fs::symlink_metadata(products))
    else {
        return Ok(None);
    };
    if !request_metadata.is_dir() || !products_metadata.is_dir() || fs::symlink_metadata(locator).is_err() {
        return Ok(None);
    }
    if !one_private_owner(request, &request_metadata, products, &products_metadata) {
        return Err(format!("another user can reach {}", request.display()));
    }
    let Some(record) = open_record(locator)? else {
        return Ok(None);
    };
    Ok(read_open(record, locator, 16 * 1024).and_then(|record| selected_link(&record, native_store)))
}

/// The request folder and its products folder, by the names Oven gives them.
fn request_folders(locator: &Path) -> Option<(&Path, &Path)> {
    let products = locator.parent()?;
    let request = products.parent()?;
    (products.file_name()? == "products" && request.file_name()?.to_str()?.starts_with("plan-admission-"))
        .then_some((request, products))
}

/// Open the record of the previous link, if there is one. On Windows each file has an access list of its own, so the
/// open file is checked too; on Unix the folder already keeps every other user out.
fn open_record(locator: &Path) -> Result<Option<File>, String> {
    let record = match open_unfollowed(OpenOptions::new().read(true), locator) {
        Ok(record) => record,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", locator.display())),
    };
    #[cfg(windows)]
    if !incan_platform_clock::only_owner_opens(&record).map_err(|error| format!("{}: {error}", locator.display()))? {
        return Err(format!("another user can read or write {}", locator.display()));
    }
    Ok(Some(record))
}

/// Read the link that a record selects, from the store member that carries exactly its digest.
fn selected_link(record: &[u8], native_store: &Path) -> Option<SelectedLink> {
    let selected: SelectedReceipt = serde_json::from_slice(record).ok()?;
    let digest = selected.sha256.as_str();
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return None;
    }
    let expected = native_store.parent()?.join("payloads").join(&digest[..2]).join(digest);
    if selected.path != expected {
        return None;
    }
    let bytes = read_regular(&selected.path, PRODUCT_LIMIT)?;
    if hex::encode(Sha256::digest(&bytes)) != digest {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

/// Whether only one user reaches the request folder and that user owns the products folder inside it too.
#[cfg(unix)]
fn one_private_owner(
    _request: &Path,
    request_metadata: &fs::Metadata,
    _products: &Path,
    products_metadata: &fs::Metadata,
) -> bool {
    use std::os::unix::fs::MetadataExt;

    request_metadata.mode() & 0o777 == 0o700 && products_metadata.uid() == request_metadata.uid()
}

/// Whether only one user reaches the request folder and that user owns the products folder inside it too. Windows
/// keeps this in a folder's access list and owner, not in its metadata; a folder whose list cannot be read is refused.
#[cfg(windows)]
fn one_private_owner(request: &Path, _: &fs::Metadata, products: &Path, _: &fs::Metadata) -> bool {
    use incan_platform_clock::{only_owner_reaches, path_owner};

    request
        .to_str()
        .zip(products.to_str())
        .is_some_and(|(request, products)| {
            only_owner_reaches(request).unwrap_or(false)
                && path_owner(request)
                    .ok()
                    .zip(path_owner(products).ok())
                    .is_some_and(|(request, products)| request == products)
        })
}

/// Rustc uses a crate-specific child of the driver-owned incremental root.
fn finalized_in(finalized: &Path, incremental: &Path) -> bool {
    let Ok(root) = fs::canonicalize(incremental) else {
        return false;
    };
    finalized.parent().and_then(Path::parent) == Some(root.as_path())
        && fs::symlink_metadata(finalized).is_ok_and(|metadata| metadata.is_dir())
        && finalized_name(finalized)
}

/// Accept rustc's finalized session names, leaving working directories outside the reuse evidence.
fn finalized_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("s-") && !name.ends_with("-working"))
}

/// Only a complete regular file from the same observed physical generation can supply optional evidence.
fn read_regular(path: &Path, limit: u64) -> Option<Vec<u8>> {
    read_open(open_unfollowed(OpenOptions::new().read(true), path).ok()?, path, limit)
}

/// Read a file opened from `path`, while that path still holds it.
fn read_open(mut file: File, path: &Path, limit: u64) -> Option<Vec<u8>> {
    let before = FileStatus::of_file(&file).ok()?;
    let length = before.size.cast_unsigned();
    if !before.regular || length > limit {
        return None;
    }
    let original = file_identity(&before);
    let mut bytes = Vec::new();
    (&mut file).take(limit + 1).read_to_end(&mut bytes).ok()?;
    (recorded_length(bytes.len()) == length
        && file_identity(&FileStatus::of_file(&file).ok()?) == original
        && file_identity(&FileStatus::of_path(path, false).ok()?) == original)
        .then_some(bytes)
}

/// A saved regular slot is exactly one filename and cannot rebase the finalized path.
fn regular_name(name: &str) -> bool {
    let path = Path::new(name);
    path.file_name().is_some_and(|file| file == name)
        && path.extension().is_some_and(|extension| extension == "o")
        && !name.ends_with(".asm.o")
}

/// After successful native output and its loader receipt, stage a candidate member in the same ordinary bake.
/// Only the later successful Oven selection can admit it for a future request.
fn store_result(receipt: &File, output: &Path, native_store: &Path, incremental: &Path) {
    let Some((stored, slots)) = linked_products(receipt, native_store, incremental) else {
        return;
    };
    let Some(parent) = output.parent() else { return };
    let Some(name) = output.file_name() else { return };
    let Ok(mut file) = tempfile::NamedTempFile::new_in(parent) else {
        return;
    };
    let mut writer = BufWriter::new(file.as_file_mut());
    if serde_json::to_writer(&mut writer, &stored).is_err() || writer.flush().is_err() {
        return;
    }
    drop(writer);
    let mut member = name.to_owned();
    member.push(".native-objects.json");
    if super::publish_staged(file, &parent.join(member)).is_ok() {
        let _ = slots.publish(incremental);
    }
}

/// Recover only the actual successful link and bind its selected regular products to the cleaned finalized session.
fn linked_products(receipt: &File, native_store: &Path, incremental: &Path) -> Option<(StoredLink, SavedSlots)> {
    let mut file = receipt.try_clone().ok()?;
    file.rewind().ok()?;
    if file.metadata().ok()?.len() > PRODUCT_LIMIT {
        return None;
    }
    let linked: LinkedObjects = serde_json::from_reader(file.take(PRODUCT_LIMIT)).ok()?;
    let root = fs::canonicalize(incremental).ok();
    let relative = root
        .as_deref()
        .and_then(|root| linked.finalized.strip_prefix(root).ok());
    let mut slots = SavedSlots::default();
    let mut products = Vec::with_capacity(linked.entries.len());
    for entry in linked.entries {
        let complete = entry.completed;
        let Some(digest) =
            content_object_digest(native_store, &entry.selected).filter(|_| regular_name(&complete.saved_name))
        else {
            continue;
        };
        if let Some(relative) = relative
            && let Ok(status) = FileStatus::of_path(&linked.finalized.join(&complete.saved_name), false)
            && status.regular
            && complete.describes(&status)
        {
            remember_regular_digest(native_store, &status, digest);
            slots.insert(&complete.saved_name, digest, relative);
        }
        products.push(StoredProduct {
            group: complete.group,
            saved_name: complete.saved_name,
            sha256: digest.to_owned(),
        });
    }
    if products.is_empty() {
        return None;
    }
    products.sort_by(|left, right| left.group.cmp(&right.group));
    Some((
        StoredLink {
            format: FORMAT,
            products,
        },
        slots,
    ))
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    use super::PREDECESSOR_LOCATOR;
    use super::{
        FORMAT, FileStatus, LinkCapture, PrivateOutput, StoredLink, canonical_products, collect_canonical_products,
        content_object_path, fs, issue_note, linked_products, read_previous, saved_link_slots::LOCATOR,
    };
    use crate::adapter::stable_link::tests::take_link_work;
    #[cfg(windows)]
    use crate::adapter::stable_link::{self, CompletedObjects, identified_digest};
    use crate::adapter::stable_link::{
        CompletedObject, LinkedObject, LinkedObjects, RegularDigestMemo, file_identity, file_name, issued_note,
        settle_test_inputs,
    };
    use incan_platform_clock::restrict_to_owner;
    use sha2::{Digest, Sha256};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    const OBJECT: &[u8] = b"native object";

    /// Two successful links can publish equal companions from different Bakery and rustc session placements.
    #[test]
    fn a_completed_object_witness_contains_only_logical_names_and_content() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = tempfile::tempdir()?;
        let first = completed_witness(&scratch.path().join("first"), "s-first-finalized", false)?;
        let second = completed_witness(&scratch.path().join("second"), "s-second-finalized", true)?;
        assert_eq!(first, second);
        let witness: serde_json::Value = serde_json::from_slice(&first)?;
        assert_eq!(witness["format"], FORMAT);
        assert_eq!(witness["products"][0]["saved_name"], "regular.o");
        assert_eq!(witness["products"][0]["sha256"], hex::encode(Sha256::digest(OBJECT)));
        assert_eq!(witness["products"][0].as_object().map(|member| member.len()), Some(3));
        Ok(())
    }

    /// The linker accepts the note as the compiler makes it, in a folder that other users can reach.
    #[test]
    fn an_issued_note_is_accepted_by_the_linker() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = tempfile::tempdir()?;
        let mut note = issue_note(scratch.path())?;
        std::io::Write::write_all(&mut note, OBJECT)?;
        let issued = file_name(&FileStatus::of_file(note.as_file())?);
        let (_, status) = issued_note::open(note.path(), &issued, 1024)?;
        assert_eq!(status.size, FileStatus::of_file(note.as_file())?.size);
        Ok(())
    }

    /// A note that cannot be made, here because the output folder is gone, gives no capture and leaves the arguments
    /// as they were, so the link runs without one.
    #[test]
    fn a_note_that_cannot_be_made_leaves_the_arguments_alone() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = tempfile::tempdir()?;
        let session = scratch.path().join("session");
        fs::create_dir(&session)?;
        let held = PrivateOutput {
            path: scratch.path().join("missing").join("program"),
            _lock: fs::File::create(scratch.path().join("lock"))?,
            session: Some(session),
        };
        let store = scratch.path().join("native-shared");
        let mut arguments = vec!["--crate-name".to_owned(), "program".to_owned()];
        let before = arguments.clone();
        assert!(LinkCapture::issue(Some((&held, &store)), &mut arguments, None, None).is_none());
        assert_eq!(arguments, before);
        Ok(())
    }

    /// A request folder with one right of the group or of other users, whichever, is refused with the reason, so the
    /// link warns and reuses nothing.
    #[cfg(unix)]
    #[test]
    fn a_previous_link_with_one_shared_right_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;

        let scratch = tempfile::tempdir()?;
        let store = scratch.path().join("native-shared");
        for (index, mode) in [0o750, 0o730, 0o710, 0o705, 0o703, 0o701].into_iter().enumerate() {
            let request = scratch.path().join(format!("plan-admission-{index}"));
            let locator = request.join("products/native-link-predecessor.json");
            fs::create_dir_all(locator.parent().ok_or("no parent")?)?;
            fs::write(&locator, b"{}")?;
            fs::set_permissions(&request, fs::Permissions::from_mode(mode))?;
            let reason = read_previous(&locator, &store)
                .err()
                .ok_or("a shared folder was used")?;
            assert!(reason.starts_with("another user can reach "), "{mode:o}: {reason}");
        }
        Ok(())
    }

    /// The record of the previous link is used while its owner alone reaches it and refused with a reason otherwise;
    /// a record that is not there is no refusal.
    #[test]
    fn a_previous_link_that_others_can_reach_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = tempfile::tempdir()?;
        let store = scratch.path().join("native-shared");
        let payload = serde_json::to_vec(&StoredLink {
            format: FORMAT,
            products: Vec::new(),
        })?;
        let digest = hex::encode(Sha256::digest(&payload));
        let stored = scratch.path().join("payloads").join(&digest[..2]).join(&digest);
        fs::create_dir_all(stored.parent().ok_or("no parent")?)?;
        fs::write(&stored, payload)?;

        let request = scratch.path().join("plan-admission-1");
        let locator = request.join("products/native-link-predecessor.json");
        fs::create_dir_all(locator.parent().ok_or("no parent")?)?;
        restrict_to_owner(request.to_str().ok_or("not Unicode")?)?;
        assert!(matches!(read_previous(&locator, &store), Ok(None)));
        fs::write(
            &locator,
            serde_json::to_vec(&serde_json::json!({ "path": stored, "sha256": digest }))?,
        )?;
        assert!(matches!(read_previous(&locator, &store), Ok(Some(_))));

        #[cfg(windows)]
        {
            // A move keeps the access list that the file had in the other folder.
            let elsewhere = scratch.path().join("elsewhere");
            fs::copy(&locator, &elsewhere)?;
            fs::rename(&elsewhere, &locator)?;
            let reason = read_previous(&locator, &store).err().ok_or("the record was used")?;
            assert!(reason.starts_with("another user can read or write "), "{reason}");
            fs::remove_file(&locator)?;
        }
        let open_request = scratch.path().join("plan-admission-2");
        let locator = open_request.join("products/native-link-predecessor.json");
        fs::create_dir_all(locator.parent().ok_or("no parent")?)?;
        // A first link has no record: nothing is used and nothing is reported, also in an open folder.
        assert!(matches!(read_previous(&locator, &store), Ok(None)));
        fs::write(
            &locator,
            serde_json::to_vec(&serde_json::json!({ "path": stored, "sha256": digest }))?,
        )?;
        let reason = read_previous(&locator, &store).err().ok_or("an open folder was used")?;
        assert!(reason.starts_with("another user can reach "), "{reason}");
        Ok(())
    }

    /// A link that writes the digest memo immediately makes its settled slot available without hashing it.
    fn completed_witness(root: &Path, session: &str, restored: bool) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let fixture = FinalizedObject::new(root, session, restored)?;
        settle_test_inputs(&[&fixture.source])?;
        let witness = fixture.link()?;
        assert!(fixture.memoized()?);
        let newer = fixture.incremental.join("crate/s-z-finalized");
        fs::create_dir_all(&newer)?;
        let unrecorded = newer.join("regular.o");
        fs::write(&unrecorded, OBJECT)?;
        settle_test_inputs(&[&unrecorded])?;
        let _ = take_link_work();
        let (direct, direct_work) = collect_canonical_products(
            serde_json::from_slice(&witness)?,
            &fixture.store,
            &fixture.incremental,
            &fixture.store,
        );
        assert_eq!(direct.len(), 1);
        assert_eq!((direct_work.probes, direct_work.sessions), (1, 0));
        assert_eq!(take_link_work().hashed(), 0);

        fs::remove_file(fixture.incremental.join(LOCATOR))?;
        let mut previous: StoredLink = serde_json::from_slice(&witness)?;
        for index in 0..24 {
            previous.products.push(super::StoredProduct {
                group: format!("missing-{index}"),
                saved_name: format!("missing-{index}.o"),
                sha256: fixture.digest.clone(),
            });
            fs::create_dir(fixture.incremental.join(format!("crate/s-empty-{index}")))?;
        }
        let (migrated, migration_work) =
            collect_canonical_products(previous, &fixture.store, &fixture.incremental, &fixture.store);
        assert_eq!(migrated.len(), 1);
        assert_eq!((migration_work.probes, migration_work.sessions), (2, 26));
        assert_eq!(take_link_work().hashed(), 0);

        let (restored, restored_work) = collect_canonical_products(
            serde_json::from_slice(&witness)?,
            &fixture.store,
            &fixture.incremental,
            &fixture.store,
        );
        assert_eq!(restored.len(), 1);
        assert_eq!((restored_work.probes, restored_work.sessions), (1, 0));
        Ok(witness)
    }

    /// A link in the change tick declines the memo, which the first settled lookup supplies with one hash.
    #[test]
    fn a_finalized_slot_gets_its_memo_at_the_first_settled_lookup() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = tempfile::tempdir()?;
        let fixture = FinalizedObject::new(scratch.path(), "s-first-finalized", false)?;
        let witness = fixture.link()?;
        assert!(!fixture.memoized()?);
        let _ = take_link_work();
        assert_eq!(fixture.reusable(&witness)?, 0);
        assert_eq!(take_link_work().hashed(), 0);
        settle_test_inputs(&[&fixture.source])?;

        assert_eq!(
            fixture.reusable(&witness)?,
            1,
            "the settled slot never acquired its memo"
        );
        assert_eq!(take_link_work().hashed(), fs::metadata(&fixture.source)?.len());
        assert!(fixture.memoized()?);

        assert_eq!(fixture.reusable(&witness)?, 1);
        assert_eq!(take_link_work().hashed(), 0);

        fs::write(&fixture.source, b"other object!")?;
        settle_test_inputs(&[&fixture.source])?;
        assert_eq!(fixture.reusable(&witness)?, 0);
        assert!(!fixture.memoized()?);
        Ok(())
    }

    /// One Windows link of the object `source`, whose saved copy `saved` lies in the finalized session `finalized`: the
    /// note is issued, the compiler's part of it written, the link run, and its result stored. Returns how many earlier
    /// objects were offered and how many bytes the link hashed.
    #[cfg(windows)]
    fn linked(
        store: &Path,
        incremental: &Path,
        [source, saved]: [&Path; 2],
        admitted: Option<&Path>,
    ) -> Result<(usize, u64), Box<dyn std::error::Error>> {
        let folder = source.parent().ok_or("no folder")?;
        let finalized = saved.parent().ok_or("no session")?;
        let output = folder.join("program.exe");
        let held = PrivateOutput {
            path: output.clone(),
            _lock: fs::File::create(incremental.with_extension("lock"))?,
            session: Some(incremental.to_owned()),
        };
        let mut arguments = Vec::new();
        let mut capture =
            LinkCapture::issue(Some((&held, store)), &mut arguments, None, admitted).ok_or("no note was issued")?;
        let (note, previous) = capture.backend_input().ok_or("the note cannot be written")?;
        let offered = previous.len();
        let status = FileStatus::of_path(saved, false)?;
        let session = finalized.file_name().and_then(|name| name.to_str()).ok_or("no name")?;
        let (session, _) = session.rsplit_once('-').ok_or("no session name")?;
        let completed = CompletedObjects {
            finalized: finalized.to_owned(),
            entries: vec![CompletedObject {
                group: "unit".into(),
                source: source.to_owned(),
                source_identity: file_identity(&FileStatus::of_path(source, false)?),
                cached_source: Some(finalized.with_file_name(format!("{session}-working")).join("unit.o")),
                same_cache_file: true,
                saved_name: "unit.o".into(),
                device: status.volume.cast_unsigned(),
                inode: status.file_id.cast_unsigned(),
                inode_high: status.file_id_high.cast_unsigned(),
                created: status.created,
                length: status.size.cast_unsigned(),
                modified: (status.modified_seconds, status.modified_nanos),
            }],
            previous,
        };
        serde_json::to_writer(&note, &completed)?;

        let system = std::env::var_os("SystemRoot").ok_or("Windows has no SystemRoot")?;
        let shell = Path::new(&system).join(r"System32\cmd.exe");
        let note = arguments[0].strip_prefix("-Clink-arg=").ok_or("no argument")?;
        // The command processor ignores what follows `rem`, so it stands for a linker that succeeds.
        let link = [
            "/d".to_owned(),
            "/c".to_owned(),
            "rem".to_owned(),
            source.display().to_string(),
            format!("/OUT:{}", output.display()),
            format!("{}{}", stable_link::STORE_ARGUMENT, store.display()),
            format!("{}{}", stable_link::NATIVE_LINKER_ARGUMENT, shell.display()),
            note.to_owned(),
        ];
        let _ = take_link_work();
        assert_eq!(stable_link::run(&link)?, 0);
        let hashed = take_link_work().hashed();
        capture.store_result(&output);
        Ok((offered, hashed))
    }

    /// The note of one link reaches the next on Windows: the linker writes which objects it took into the note, the
    /// stored result names them by content, and the next link takes an object whose saved file is the same without
    /// reading the new one.
    #[cfg(windows)]
    #[test]
    fn a_link_hands_its_objects_to_the_next() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = tempfile::tempdir()?;
        let root = fs::canonicalize(scratch.path())?;
        let (store, incremental) = (scratch.path().join("native-shared"), scratch.path().join("incremental"));
        let mut saved = Vec::new();
        let mut sources = Vec::new();
        for build in ["one", "two"] {
            let session = root
                .join("incremental")
                .join("crate")
                .join(format!("s-{build}-finalized"));
            let folder = scratch.path().join(build);
            fs::create_dir_all(&session)?;
            fs::create_dir(&folder)?;
            let file = session.join("unit.o");
            match saved.first() {
                None => fs::write(&file, OBJECT)?,
                Some(first) => fs::hard_link(first, &file)?,
            }
            fs::copy(&file, folder.join("unit.o"))?;
            saved.push(file);
            sources.push(folder.join("unit.o"));
        }
        settle_test_inputs(&[&saved[0], &sources[0]])?;
        assert_eq!(
            linked(&store, &incremental, [&sources[0], &saved[0]], None)?.0,
            0,
            "the first link has no earlier objects"
        );

        let result = fs::read(scratch.path().join("one").join("program.exe.native-objects.json"))?;
        let stored: StoredLink = serde_json::from_slice(&result)?;
        let digest = hex::encode(Sha256::digest(OBJECT));
        assert_eq!(stored.products.len(), 1);
        assert_eq!(
            (
                stored.products[0].saved_name.as_str(),
                stored.products[0].sha256.as_str()
            ),
            ("unit.o", digest.as_str())
        );
        let placed = content_object_path(&store, &digest).ok_or("invalid content name")?;
        assert_eq!(fs::read(&placed)?, OBJECT);

        fs::write(store.join(PREDECESSOR_LOCATOR), result)?;
        settle_test_inputs(&[&placed, &saved[1]])?;
        assert_eq!(
            identified_digest(&store, &placed, |path| Ok(hex::encode(Sha256::digest(fs::read(path)?))))?,
            digest
        );
        // The change of its source now is too recent to be known without a read, so only the reuse avoids one.
        fs::write(&sources[1], OBJECT)?;
        assert_eq!(
            linked(&store, &incremental, [&sources[1], &saved[1]], Some(&store))?,
            (1, 0),
            "the second link did not take the first one's object"
        );
        Ok(())
    }

    /// A folder link is not followed on Windows: a junction in place of a finalized session, or of the folder that
    /// holds the previous link's record, offers nothing.
    #[cfg(windows)]
    #[test]
    fn a_junction_offers_no_earlier_object() -> Result<(), Box<dyn std::error::Error>> {
        use crate::test_junction::make_junction;

        let scratch = tempfile::tempdir()?;
        let fixture = FinalizedObject::new(&scratch.path().join("real"), "s-first-finalized", false)?;
        settle_test_inputs(&[&fixture.source])?;
        let witness = fixture.link()?;
        assert_eq!(fixture.reusable(&witness)?, 1);
        let session = fixture.incremental.join("crate").join("s-first-finalized");
        let elsewhere = scratch.path().join("elsewhere");
        fs::rename(&session, &elsewhere)?;
        make_junction(&session, &elsewhere)?;
        assert_eq!(fs::read(session.join("regular.o"))?, OBJECT);
        assert_eq!(
            fixture.reusable(&witness)?,
            0,
            "the session was reached through a junction"
        );

        let request = scratch.path().join("plan-admission-1");
        fs::create_dir(&request)?;
        restrict_to_owner(request.to_str().ok_or("not Unicode")?)?;
        let records = scratch.path().join("records");
        fs::create_dir(&records)?;
        fs::write(records.join(PREDECESSOR_LOCATOR), b"{}")?;
        make_junction(&request.join("products"), &records)?;
        let locator = request.join("products").join(PREDECESSOR_LOCATOR);
        assert!(locator.is_file());
        assert!(matches!(read_previous(&locator, &fixture.store), Ok(None)));
        Ok(())
    }

    struct FinalizedObject {
        incremental: PathBuf,
        source: PathBuf,
        store: PathBuf,
        digest: String,
        receipt: tempfile::NamedTempFile,
    }

    impl FinalizedObject {
        /// Give a real finalized regular slot and its identity to a synthetic completed-link handoff.
        fn new(root: &Path, session: &str, restored: bool) -> Result<Self, Box<dyn std::error::Error>> {
            let incremental = root.join("incremental");
            let finalized = incremental.join("crate").join(session);
            fs::create_dir_all(&finalized)?;
            let finalized = fs::canonicalize(finalized)?;
            let source = finalized.join("regular.o");
            fs::write(&source, OBJECT)?;
            if !restored {
                // Put one fixture inside a whole-second stamp window even on a fine-resolution filesystem.
                let next_second = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + 1;
                let modified = UNIX_EPOCH + Duration::from_secs(next_second);
                fs::File::options()
                    .write(true)
                    .open(&source)?
                    .set_times(fs::FileTimes::new().set_modified(modified))?;
            }
            let status = FileStatus::of_path(&source, true)?;
            let store = root.join("native-shared");
            let digest = hex::encode(Sha256::digest(OBJECT));
            let selected = content_object_path(&store, &digest).ok_or("invalid content name")?;
            let entry = CompletedObject {
                group: "regular".into(),
                source: source.clone(),
                source_identity: file_identity(&status),
                cached_source: restored.then(|| source.clone()),
                same_cache_file: restored,
                saved_name: "regular.o".into(),
                device: status.volume.cast_unsigned(),
                inode: status.file_id.cast_unsigned(),
                inode_high: status.file_id_high.cast_unsigned(),
                created: status.created,
                length: status.size.cast_unsigned(),
                modified: (status.modified_seconds, status.modified_nanos),
            };
            let handoff = LinkedObjects {
                finalized,
                entries: vec![LinkedObject {
                    completed: entry,
                    selected,
                }],
            };
            let receipt = tempfile::NamedTempFile::new_in(root)?;
            serde_json::to_writer(receipt.as_file(), &handoff)?;
            Ok(Self {
                incremental,
                source,
                store,
                digest,
                receipt,
            })
        }

        /// Read the content witness produced from the completed handoff by the real publish path.
        fn link(&self) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
            let (witness, slots) =
                linked_products(self.receipt.as_file(), &self.store, &self.incremental).ok_or("missing witness")?;
            slots.publish(&self.incremental)?;
            Ok(serde_json::to_vec(&witness)?)
        }

        /// Read an identity memo directly so admission cannot hide when it was written.
        fn memoized(&self) -> std::io::Result<bool> {
            let memo = RegularDigestMemo::new(&self.store, &FileStatus::of_path(&self.source, true)?);
            Ok(memo.recall().as_deref() == Some(self.digest.as_str()))
        }

        /// Admit the same published witness from a new lookup and check any selected content path.
        fn reusable(&self, witness: &[u8]) -> Result<usize, Box<dyn std::error::Error>> {
            let stored: StoredLink = serde_json::from_slice(witness)?;
            let prior = canonical_products(stored, &self.store, &self.incremental, &self.store);
            if let Some(saved) = prior.get("regular") {
                assert_eq!(
                    saved.selected,
                    content_object_path(&self.store, &self.digest).ok_or("invalid object name")?
                );
            }
            Ok(prior.len())
        }
    }
}

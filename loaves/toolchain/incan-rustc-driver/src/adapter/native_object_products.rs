//! Preserve one ordinary link's regular products for a later, independently selected request.

use super::PrivateOutput;
use super::stable_link::{
    COMPLETED_ARGUMENT, LinkedObjects, PreviousObject, RegularDigestMemo, content_object_digest, content_object_path,
    file_identity, remember_regular_digest,
};
use crate::byte_lengths::recorded_length;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Read, Seek, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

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
        let receipt = tempfile::Builder::new()
            .prefix(".incan-completed-objects-")
            .tempfile_in(held.path.parent()?)
            .ok()?;
        let metadata = receipt.as_file().metadata().ok()?;
        arguments.push(format!(
            "-Clink-arg={COMPLETED_ARGUMENT}{}:{}:{}",
            metadata.dev(),
            metadata.ino(),
            receipt.path().display(),
        ));
        let selected = match admitted {
            Some(root) => read_admitted(root).map(SelectedLink::Canonical),
            None => locator.and_then(|path| read_previous(path, native_store)),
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
        if !fs::symlink_metadata(selected.finalized.join(&product.saved_name)).is_ok_and(|metadata| {
            metadata.is_file()
                && metadata.dev() == product.device
                && metadata.ino() == product.inode
                && file_identity(&metadata) == record.saved_identity
        }) {
            continue;
        }
        if prior.insert(record.group, product).is_some() {
            return BTreeMap::new();
        }
    }
    prior
}

/// Discover local saved slots and authenticate them against the digest in the independently selected witness.
fn canonical_products(
    selected: StoredLink,
    native_store: &Path,
    incremental: &Path,
    memo_store: &Path,
) -> BTreeMap<String, PreviousObject> {
    let mut prior = BTreeMap::new();
    let sessions = finalized_sessions(incremental);
    for product in selected.products {
        let Some(path) =
            content_object_path(native_store, &product.sha256).filter(|_| regular_name(&product.saved_name))
        else {
            continue;
        };
        let Some(metadata) = canonical_slot(&sessions, memo_store, &product) else {
            continue;
        };
        let record = PreviousObject {
            saved_name: product.saved_name,
            selected: path,
            device: metadata.dev(),
            inode: metadata.ino(),
            length: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
        };
        if prior.insert(product.group, record).is_some() {
            return BTreeMap::new();
        }
    }
    prior
}

/// Prefer an existing matching memo across the finalized sessions. On a miss, authenticate at most the newest
/// unrecorded slot, so historical sessions cost no object reads when a memo already qualifies.
fn canonical_slot(sessions: &[PathBuf], native_store: &Path, product: &StoredProduct) -> Option<fs::Metadata> {
    let mut unrecorded = None;
    let recorded = sessions.iter().find_map(|session| {
        let path = session.join(&product.saved_name);
        let metadata = fs::symlink_metadata(&path).ok()?;
        if !metadata.is_file() {
            return None;
        }
        let memo = RegularDigestMemo::new(native_store, &metadata);
        match memo.recall() {
            Some(digest) if digest == product.sha256 => return Some(metadata),
            None if unrecorded.is_none() => unrecorded = Some((path, metadata, memo)),
            _ => {}
        }
        None
    });
    recorded.or_else(|| {
        let (path, metadata, memo) = unrecorded?;
        memo.settle(&path, &metadata, &product.sha256).then_some(metadata)
    })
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

/// Resolve only the named CAS member, and admit it by the independent selected publication's digest.
fn read_previous(locator: &Path, native_store: &Path) -> Option<SelectedLink> {
    let products = locator.parent()?;
    let request = products.parent()?;
    let products_metadata = fs::symlink_metadata(products).ok()?;
    let request_metadata = fs::symlink_metadata(request).ok()?;
    if products.file_name()? != "products"
        || !products_metadata.is_dir()
        || !request_metadata.is_dir()
        || request_metadata.mode() & 0o777 != 0o700
        || products_metadata.uid() != request_metadata.uid()
        || !request.file_name()?.to_str()?.starts_with("plan-admission-")
    {
        return None;
    }
    let selected: SelectedReceipt = serde_json::from_slice(&read_regular(locator, 16 * 1024)?).ok()?;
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
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    let before = file.metadata().ok()?;
    if !before.is_file() || before.len() > limit {
        return None;
    }
    let original = file_identity(&before);
    let mut bytes = Vec::new();
    (&mut file).take(limit + 1).read_to_end(&mut bytes).ok()?;
    (recorded_length(bytes.len()) == before.len()
        && file_identity(&file.metadata().ok()?) == original
        && file_identity(&fs::symlink_metadata(path).ok()?) == original)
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
    let Some(stored) = linked_products(receipt, native_store, incremental) else {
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
    let _ = file.persist(parent.join(member));
}

/// Recover only the actual successful link and bind its selected regular products to the cleaned finalized session.
fn linked_products(receipt: &File, native_store: &Path, incremental: &Path) -> Option<StoredLink> {
    let mut file = receipt.try_clone().ok()?;
    file.rewind().ok()?;
    if file.metadata().ok()?.len() > PRODUCT_LIMIT {
        return None;
    }
    let linked: LinkedObjects = serde_json::from_reader(file.take(PRODUCT_LIMIT)).ok()?;
    let reusable = finalized_in(&linked.finalized, incremental);
    let mut products = Vec::with_capacity(linked.entries.len());
    for entry in linked.entries {
        let complete = entry.completed;
        let Some(digest) =
            content_object_digest(native_store, &entry.selected).filter(|_| regular_name(&complete.saved_name))
        else {
            continue;
        };
        if reusable
            && let Ok(metadata) = fs::symlink_metadata(linked.finalized.join(&complete.saved_name))
            && metadata.is_file()
            && metadata.dev() == complete.device
            && metadata.ino() == complete.inode
            && metadata.len() == complete.length
            && (metadata.mtime(), metadata.mtime_nsec()) == complete.modified
        {
            remember_regular_digest(native_store, &metadata, digest);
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
    Some(StoredLink {
        format: FORMAT,
        products,
    })
}

#[cfg(test)]
mod tests {
    use super::{FORMAT, StoredLink, canonical_products, content_object_path, fs, linked_products};
    use crate::adapter::stable_link::tests::take_link_work;
    use crate::adapter::stable_link::{
        CompletedObject, LinkedObject, LinkedObjects, RegularDigestMemo, file_identity, settle_test_inputs,
    };
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::MetadataExt;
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
        assert_eq!(fixture.reusable(&witness)?, 1);
        assert_eq!(take_link_work().hashed(), 0);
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
            let metadata = fs::metadata(&source)?;
            let store = root.join("native-shared");
            let digest = hex::encode(Sha256::digest(OBJECT));
            let selected = content_object_path(&store, &digest).ok_or("invalid content name")?;
            let entry = CompletedObject {
                group: "regular".into(),
                source: source.clone(),
                source_identity: file_identity(&metadata),
                cached_source: restored.then(|| source.clone()),
                same_cache_file: restored,
                saved_name: "regular.o".into(),
                device: metadata.dev(),
                inode: metadata.ino(),
                length: metadata.len(),
                modified: (metadata.mtime(), metadata.mtime_nsec()),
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
            let witness =
                linked_products(self.receipt.as_file(), &self.store, &self.incremental).ok_or("missing witness")?;
            Ok(serde_json::to_vec(&witness)?)
        }

        /// Read an identity memo directly so admission cannot hide when it was written.
        fn memoized(&self) -> std::io::Result<bool> {
            let memo = RegularDigestMemo::new(&self.store, &fs::metadata(&self.source)?);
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

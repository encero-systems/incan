//! A module's admitted plan record: the page a worker restores its functions from, and the note of what it restored.

mod compact;
mod file_stamp;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Deref;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::Mutex;
use std::sync::{Arc, OnceLock};

use incan_mir_plan_native::{
    ADMITTED_MODULE_NOTE, AdmittedDefinition, AdmittedFunction, AdmittedModule, LoweringEvent,
    MAX_PLAN_MODULE_SELECTION_BYTES, PARTIAL_MODULE_NOTE, PLAN_MODULE_SELECTION_PAGE, POSITIONED_MODULE_PAGE,
    PlanModuleMember, PlanModuleReuse, PlanModuleSelectionRecord, PlanSelectedModule, PlanSelectionScope,
    REPOSITION_MODULE_PAGE, WholeModuleAdmission, decode_staged_plan_module_selection, encode_module_note,
    encode_module_placement, encode_whole_module_admission, open_lowering_event, projected_definition,
    read_plan_module_selection,
};

use internal_models_bindings::{MappedView, complete_view, take_mapped_bytes};
use sha2::{Digest, Sha256};

use crate::LoweringError;
use crate::file_access;
use crate::plan_indices::recorded_length;
use crate::resident_products::{ResidentPage, page_key, resident_full_page, resident_page};
use file_stamp::FileStamp;

pub use compact::{AuthenticatedWholeAdmission, read_plan_module_admission_notes, read_plan_module_admissions};

/// The file of a staged directory naming every page Oven offers by the immutable store frame that holds it instead of
/// a copy, one line per page: its file name, the segment file, the value's offset and length, and its content digest,
/// separated by tabs. Oven writes it once per request.
pub const FRAME_LIST: &str = "frames.list";

/// One activation's staged page directory, with a lazy inventory of pages offered by immutable store frames.
pub(crate) struct StagedFrames {
    directory: PathBuf,
    index: OnceLock<Result<HashMap<String, ListedFrame>, String>>,
}

impl StagedFrames {
    /// Bind one request's transport without reading a frame list that copy-only requests may never need.
    pub(crate) fn new(directory: &Path) -> Self {
        Self {
            directory: directory.to_path_buf(),
            index: OnceLock::new(),
        }
    }

    /// The request-private directory in which Oven staged its copies and transport metadata.
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    /// Borrow the frame named for a selected page in this activation.
    fn frame(&self, path: &Path) -> Result<Option<&ListedFrame>, String> {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("staged page has no UTF-8 name")?;
        if path.parent() != Some(self.directory()) {
            return Err("staged page belongs to a different directory".into());
        }
        let frames = self
            .index
            .get_or_init(|| read_frame_list(&self.directory.join(FRAME_LIST)))
            .as_ref()
            .map_err(Clone::clone)?;
        Ok(frames.get(name))
    }

    /// Select a positioned page when offered, otherwise the page that needs current placement.
    pub(crate) fn module_page(&self, module: &str) -> Result<PathBuf, String> {
        let basename = hex::encode(module.as_bytes());
        let placed = self.directory.join(format!("{basename}{POSITIONED_MODULE_PAGE}"));
        if placed.is_file() || self.frame(&placed)?.is_some() {
            return Ok(placed);
        }
        Ok(self.directory.join(format!("{basename}{REPOSITION_MODULE_PAGE}")))
    }

    /// Read and authenticate a page against the independent selected digest. A transport digest must agree when
    /// present.
    pub(crate) fn selected_page(&self, path: &Path, expected: &[u8; 32]) -> Result<Vec<u8>, String> {
        if self.named_content(path)?.is_some_and(|named| named != *expected) {
            return Err(format!(
                "staged page {} does not name its selected digest",
                path.display()
            ));
        }
        self.read_page(path, Some(*expected))
    }

    /// Reuse lowering's admitted directory and retain only the verified backing for selected publication events.
    pub(crate) fn publication_page(&self, path: &Path, module: &str) -> Result<Arc<PublicationPage>, String> {
        let named = self.named_content(path)?;
        let inspect = path.to_string_lossy().ends_with(REPOSITION_MODULE_PAGE);
        let read = || {
            let bytes = self.read_page(path, named)?;
            let content = named.unwrap_or_else(|| Sha256::digest(&bytes).into());
            let charge = recorded_length(bytes.len());
            let backing = transferred_view(bytes).ok_or("admitted Plan module has no backing")?;
            let directory = resident_page(&content, module, inspect, || {
                Some((read_page(&backing, module, inspect)?, charge))
            })
            .ok_or("admitted Plan module directory refused")?;
            Ok((
                PublicationPage {
                    directory,
                    backing,
                    module: module.to_owned(),
                },
                charge,
            ))
        };
        match named {
            Some(content) => resident_full_page(&page_key(&content, module, inspect), read),
            None => read().map(|(page, _)| Arc::new(page)),
        }
    }

    /// Read a page from its copy or bounded frame, checking the content pin once when supplied.
    fn read_page(&self, path: &Path, content: Option<[u8; 32]>) -> Result<Vec<u8>, String> {
        count_staged_read(path);
        let bytes = self.bytes(path)?;
        if content.is_some_and(|content| <[u8; 32]>::from(Sha256::digest(&bytes)) != content) {
            return Err(format!("staged page {} differs from its named digest", path.display()));
        }
        Ok(bytes)
    }

    /// Read the staged copy when present. Only a missing copy can use the frame transport.
    fn bytes(&self, path: &Path) -> Result<Vec<u8>, String> {
        match File::open(path) {
            Ok(file) => read_bounded_file(file, path, MAX_PLAN_MODULE_SELECTION_BYTES)
                .map_err(|error| format!("cannot read staged page {}: {error}", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let frame = self
                    .frame(path)?
                    .ok_or_else(|| format!("no staged page at {}", path.display()))?;
                framed_bytes(frame).ok_or_else(|| format!("cannot read bounded staged frame for {}", path.display()))
            }
            Err(error) => Err(format!("cannot read staged page {}: {error}", path.display())),
        }
    }

    /// Read a copy's named digest or the content bound to its frame. Unnamed ordinary copies remain request-local.
    fn named_content(&self, path: &Path) -> Result<Option<[u8; 32]>, String> {
        let mut companion = path.as_os_str().to_os_string();
        companion.push(".digest");
        let companion = Path::new(&companion);
        match File::open(companion) {
            Ok(file) => {
                let text = read_bounded_file(file, companion, 64)?;
                parse_digest(&text)
                    .map(Some)
                    .ok_or_else(|| format!("invalid staged page digest in {}", companion.display()))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(self.frame(path)?.map(|frame| frame.content))
            }
            Err(error) => Err(format!("cannot open {}: {error}", companion.display())),
        }
    }
}

/// One page a frame list offers, with its bounded segment range and content digest.
struct ListedFrame {
    segment: PathBuf,
    offset: u64,
    length: usize,
    content: [u8; 32],
}

/// Validate a full lowercase content digest at the transport boundary.
fn parse_digest(text: &[u8]) -> Option<[u8; 32]> {
    if text.len() != 64
        || !text
            .iter()
            .all(|digit| digit.is_ascii_digit() || (b'a'..=b'f').contains(digit))
    {
        return None;
    }
    hex::decode(text).ok()?.try_into().ok()
}

/// Read one bounded activation inventory, preserving the line number of a malformed or duplicate binding.
fn read_frame_list(path: &Path) -> Result<HashMap<String, ListedFrame>, String> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(error) => return Err(format!("cannot open {}: {error}", path.display())),
    };
    let bytes = read_bounded_file(file, path, MAX_PLAN_MODULE_SELECTION_BYTES)?;
    let text = std::str::from_utf8(&bytes).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut frames = HashMap::new();
    for (number, line) in text.lines().enumerate() {
        let invalid = || format!("malformed staged frame binding at {}:{}", path.display(), number + 1);
        let mut fields = line.split('\t');
        let (Some(name), Some(segment), Some(offset), Some(length), Some(content), None) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            return Err(invalid());
        };
        let frame = ListedFrame {
            segment: PathBuf::from(segment),
            offset: offset.parse().map_err(|_| invalid())?,
            length: length.parse().map_err(|_| invalid())?,
            content: parse_digest(content.as_bytes()).ok_or_else(invalid)?,
        };
        if name.is_empty() || segment.is_empty() {
            return Err(invalid());
        }
        if frames.insert(name.to_owned(), frame).is_some() {
            return Err(format!(
                "duplicate staged frame binding at {}:{}",
                path.display(),
                number + 1
            ));
        }
    }
    Ok(frames)
}

/// How many times this process read each staged page, for counted contracts.
#[cfg(test)]
static STAGED_READS: Mutex<Option<HashMap<PathBuf, u64>>> = Mutex::new(None);

/// Count one read of the staged page at `path` for `staged_page_reads`, in test builds only.
#[cfg(test)]
fn count_staged_read(path: &Path) {
    if let Ok(mut guard) = STAGED_READS.lock() {
        *guard
            .get_or_insert_with(HashMap::new)
            .entry(path.to_path_buf())
            .or_insert(0) += 1;
    }
}

/// Count nothing outside test builds, where no contract reads the counts.
#[cfg(not(test))]
fn count_staged_read(_path: &Path) {}

/// How many times this process has read and checked the staged page at `path`.
#[cfg(test)]
pub(crate) fn staged_page_reads(path: &Path) -> u64 {
    STAGED_READS
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().and_then(|reads| reads.get(path).copied()))
        .unwrap_or(0)
}

/// The bytes of the store frame range a frame list names.
fn framed_bytes(frame: &ListedFrame) -> Option<Vec<u8>> {
    let mut file = std::fs::File::open(&frame.segment).ok()?;
    read_range(&mut file, frame.offset, frame.length)
}

/// Read exactly one bounded frame from the open segment.
fn read_range(file: &mut std::fs::File, offset: u64, length: usize) -> Option<Vec<u8>> {
    let metadata = file.metadata().ok()?;
    let size = u64::try_from(length).ok()?;
    if !metadata.is_file()
        || size > MAX_PLAN_MODULE_SELECTION_BYTES
        || offset.checked_add(size).is_none_or(|end| end > metadata.len())
    {
        return None;
    }
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut bytes = vec![0; length];
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

/// Identity of one previously authenticated segment range. The selected digest is carried by the owning page.
pub(crate) struct SegmentRange {
    path: PathBuf,
    offset: u64,
    length: usize,
    stamp: FileStamp,
    past_tick: bool,
}

impl SegmentRange {
    /// Observe the opened segment range. The stamp alone does not establish a reusable read.
    fn observe(frame: &ListedFrame, file: &File) -> Option<Self> {
        Some(Self {
            path: frame.segment.clone(),
            offset: frame.offset,
            length: frame.length,
            stamp: FileStamp::opened(file)?,
            past_tick: false,
        })
    }

    /// Lend the prior authentication only if its read was beyond the recorded stamp's tick.
    pub(crate) fn authenticates(&self, current: &Self) -> bool {
        self.past_tick
            && self.path == current.path
            && self.offset == current.offset
            && self.length == current.length
            && self.stamp == current.stamp
    }
}
/// An admitted module's final events by native function name, and whether its bodies must be placed at the current
/// source's node positions.
pub struct AdmittedPage {
    pub events: HashMap<String, PlanModuleMember>,
    pub inspect_placement: bool,
    /// Effects belonging to this verified page and no other positioned namespace revision.
    pub(crate) reuse: Option<PlanModuleReuse>,
}

impl AdmittedPage {
    /// The final event of the body lowered to this native function, when the page holds one. The name carries no
    /// source position, so a body that moved in its file, as under an added comment, still finds its event.
    pub fn event(&self, function: &str) -> Option<&PlanModuleMember> {
        self.events.get(function)
    }
}

/// One module's page as one request reads it: the page this worker keeps for its content, which holds each event's
/// identity but not its bytes, and where this request's copy of the bytes is, read only for a restore the worker has
/// not kept and only when they match the page's content digest.
pub struct ModulePage {
    resident: Arc<ResidentPage>,
    frames: Option<Arc<StagedFrames>>,
    path: PathBuf,
    content: [u8; 32],
    /// This request's page bytes, read at most once and refused when they do not match `content`.
    encoded: OnceLock<Option<MappedView>>,
    module: String,
}

impl Deref for ModulePage {
    type Target = ResidentPage;

    fn deref(&self) -> &ResidentPage {
        &self.resident
    }
}

impl ModulePage {
    /// A page that admits nothing.
    fn empty() -> Self {
        Self {
            resident: ResidentPage::unkept(no_page()),
            frames: None,
            path: PathBuf::new(),
            content: [0; 32],
            encoded: OnceLock::new(),
            module: String::new(),
        }
    }

    /// The page this worker keeps for this content.
    #[cfg(test)]
    pub(crate) fn resident(&self) -> &Arc<ResidentPage> {
        &self.resident
    }

    /// Lend the admitted frame-list filename and its authenticated content for either placement mode.
    pub(crate) fn staged_selection(&self) -> Option<(&str, [u8; 32])> {
        Some((self.path.file_name()?.to_str()?, self.content))
    }

    /// Require the selected content, placement mode and event census before lending a page.
    pub(crate) fn matches_selection(&self, selected: &PlanSelectedModule) -> bool {
        self.staged_selection().is_some_and(|(_, content)| {
            selected.positioned != self.inspect_placement
                && selected.digest == hex::encode(content)
                && usize::try_from(selected.count).ok() == Some(self.events.len())
        })
    }

    /// The exact content of the positioned page this request admitted, if there was one.
    pub(crate) fn positioned_content(&self) -> Option<[u8; 32]> {
        (!self.inspect_placement)
            .then(|| self.staged_selection().map(|(_, content)| content))
            .flatten()
    }

    /// Authenticate this request's actual backing before lending a prior positioned function.
    pub(crate) fn current_positioned_bytes(&self) -> bool {
        if self.positioned_content().is_none() {
            return false;
        }
        if let Some(view) = self.encoded.get() {
            return view.is_some();
        }
        if let Some(Ok(Some(frame))) = self.frames.as_ref().map(|frames| frames.frame(&self.path))
            && frame.content == self.content
            && !self.path.is_file()
            && let Ok(mut file) = std::fs::File::open(&frame.segment)
            && let Some(mut backing) = SegmentRange::observe(frame, &file)
        {
            if self.resident.authenticated_segment(&backing) {
                return true;
            }
            backing.past_tick = backing.stamp.precedes_read(&backing.path);
            let view =
                read_range(&mut file, frame.offset, frame.length).and_then(|bytes| verified_view(bytes, &self.content));
            let verified = view.is_some();
            let _ = self.encoded.set(view);
            if verified && backing.past_tick && FileStamp::opened(&file).as_ref() == Some(&backing.stamp) {
                self.resident.remember_segment(backing);
            }
            return verified;
        }
        self.view().is_some()
    }

    /// Select a member by its native name and require an exact physical identity when it has no stable owner.
    pub(crate) fn select_event(
        &self,
        name: &str,
        identity: &str,
    ) -> Result<Option<SelectedPlanEvent<'_>>, &'static str> {
        let Some(member) = self.resident.event(name) else {
            return Ok(None);
        };
        if member.identity == member.symbol && member.symbol != identity {
            return Err("its physical symbol changed");
        }
        Ok(Some(SelectedPlanEvent { page: self, member }))
    }

    /// The bytes of the final event of the body lowered to `function`, for page verification tests.
    #[cfg(test)]
    pub fn event_bytes(&self, function: &str) -> Option<&[u8]> {
        let member = self.resident.event(function)?;
        self.view()?.0.as_bytes().get(member.event.clone())
    }

    /// Lend the event as a bounded range of the same authenticated page that supplied its directory.
    pub(crate) fn event_view(&self, function: &str) -> Option<MappedView> {
        self.member_view(self.resident.event(function)?)
    }

    /// Open the exact range of an already selected directory member.
    fn member_view(&self, member: &PlanModuleMember) -> Option<MappedView> {
        member_view(self.view()?, member)
    }

    /// Project one native fingerprint from the same authenticated backing as the admitted page directory.
    pub(crate) fn definition(&self, function: &str) -> Result<AdmittedDefinition, String> {
        let selected = self
            .resident
            .event(function)
            .ok_or("positioned module omits a selected definition")?;
        let view = self
            .member_view(selected)
            .ok_or("positioned module definition has no authenticated backing")?;
        projected_definition(&view, &self.module, function, &selected.symbol, &selected.key)
    }

    /// This request's page bytes, when they match the page's content digest.
    fn view(&self) -> Option<&MappedView> {
        page_view(&self.encoded, self.frames.as_deref()?, &self.path, &self.content)
    }
}

/// The complete immutable backing and the directory shared with lowering's same-content admission.
pub(crate) struct PublicationPage {
    directory: Arc<ResidentPage>,
    backing: MappedView,
    module: String,
}

impl PublicationPage {
    /// Lend only the member identified by the settled function's exact name and the admitted directory.
    pub(crate) fn open(&self, function: &str) -> Result<(LoweringEvent, MappedView), &'static str> {
        let member = self
            .directory
            .event(function)
            .ok_or("the settled function has no event")?;
        open_member_event(&self.module, member, &self.backing)
    }

    /// Probe the selected ranges without admitting them as events.
    #[cfg(test)]
    fn event_bytes(&self, function: &str) -> Option<&[u8]> {
        self.backing
            .0
            .as_bytes()
            .get(self.directory.event(function)?.event.clone())
    }
}

/// Bound a selected member's range against the immutable backing that supplied its directory.
fn member_view(backing: &MappedView, member: &PlanModuleMember) -> Option<MappedView> {
    let mut view = backing.clone();
    view.0 = view.0.slice(
        i64::try_from(member.event.start).ok()?,
        i64::try_from(member.event.len()).ok()?,
    )?;
    Some(view)
}

/// Admit one event and its bounded product from the exact backing that supplied the member directory.
fn open_member_event(
    module: &str,
    member: &PlanModuleMember,
    backing: &MappedView,
) -> Result<(LoweringEvent, MappedView), &'static str> {
    let view = member_view(backing, member).ok_or("its page event is gone")?;
    let (event, product) = open_lowering_event(&view).map_err(|_| "its page event does not decode")?;
    if event.key != member.key
        || event.function != member.function
        || event.identity != member.symbol
        || event.module != module
    {
        return Err("its page entry names another event");
    }
    Ok((event, product))
}

/// A checked member selection and the exact authenticated page that supplies its event.
pub(crate) struct SelectedPlanEvent<'a> {
    page: &'a ModulePage,
    member: &'a PlanModuleMember,
}

impl SelectedPlanEvent<'_> {
    /// Open the member's product range only after its event agrees with the selected directory entry and owner.
    pub(crate) fn open(&self) -> Result<(LoweringEvent, MappedView), &'static str> {
        let backing = self.page.view().ok_or("its page event is gone")?;
        open_member_event(&self.page.module, self.member, backing)
    }
}

/// Read a page's bytes into `cell` once, from its copy or its store frame, keeping them only when their digest is
/// `content`. A page that cannot be read admits nothing, as [`admitted_page`] describes.
fn page_view<'a>(
    cell: &'a OnceLock<Option<MappedView>>,
    frames: &StagedFrames,
    path: &Path,
    content: &[u8; 32],
) -> Option<&'a MappedView> {
    cell.get_or_init(|| verified_view(frames.bytes(path).ok()?, content))
        .as_ref()
}

/// Pass the backing to the range reader only when its full bytes are the selected content.
fn verified_view(bytes: Vec<u8>, content: &[u8; 32]) -> Option<MappedView> {
    (<[u8; 32]>::from(Sha256::digest(&bytes)) == *content)
        .then(|| transferred_view(bytes))
        .flatten()
}

/// Transfer the request's encoded allocation to the range reader without copying a page.
fn transferred_view(mut bytes: Vec<u8>) -> Option<MappedView> {
    complete_view(&take_mapped_bytes(&mut bytes).ok()?)
}

/// One request's exact selected graph and module inventory, checked against the digest the selector passed separately.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct PlanModuleSelection {
    digest: [u8; 32],
    record: PlanModuleSelectionRecord,
}

impl PlanModuleSelection {
    /// Supply an already typed selection for publication tests that use a synthetic independent pin.
    #[cfg(test)]
    pub(crate) fn test_selection(record: PlanModuleSelectionRecord, digest: [u8; 32]) -> Self {
        Self { record, digest }
    }

    /// Read the canonical staged descriptor under the current activation's independent selection authority. A
    /// descriptor that cannot be read, decoded or authenticated against `expected` is an admission failure.
    pub fn read(products: &Path, expected: [u8; 32]) -> Result<Self, LoweringError> {
        let refused = LoweringError::Admission;
        let path = products.join(PLAN_MODULE_SELECTION_PAGE);
        Self::verify_name(products, expected)?;
        // Oven forms this descriptor for the activation, so it has no retained store frame to read here.
        let encoded = read_selection_file(&path, MAX_PLAN_MODULE_SELECTION_BYTES).map_err(refused)?;
        if <[u8; 32]>::from(Sha256::digest(&encoded)) != expected {
            return Err(refused(
                "staged plan-module selection differs from the accepted digest".into(),
            ));
        }
        Ok(Self {
            digest: expected,
            record: decode_staged_plan_module_selection(&encoded, |ordinal| {
                let page = products.join(format!("{PLAN_MODULE_SELECTION_PAGE}.page-{ordinal}"));
                read_selection_file(&page, MAX_PLAN_MODULE_SELECTION_BYTES)
            })
            .map_err(refused)?,
        })
    }

    /// Recheck the staged selection's name after transfer. Checked recipes already carry the admitted selection and
    /// the digests of the positioned pages they can use, so this check does not reopen the descriptor or its pages.
    pub fn verify_name(products: &Path, expected: [u8; 32]) -> Result<(), LoweringError> {
        let refused = LoweringError::Admission;
        let mut companion = products.join(PLAN_MODULE_SELECTION_PAGE).into_os_string();
        companion.push(".digest");
        if read_selection_file(Path::new(&companion), 64).map_err(refused)? != hex::encode(expected).as_bytes() {
            return Err(refused(format!(
                "staged plan-module selection {} does not name the accepted digest",
                Path::new(&companion).display(),
            )));
        }
        Ok(())
    }

    /// The exact digest supplied by the graph selector.
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }

    /// The graph root, view and producer that selected the staged modules.
    pub fn scope(&self) -> &PlanSelectionScope {
        &self.record.scope
    }

    /// Resolve one module in the canonical name order the decoder already verified.
    pub fn module(&self, module: &str) -> Option<&PlanSelectedModule> {
        let modules = &self.record.modules;
        let position = modules.binary_search_by(|row| row.module.as_str().cmp(module)).ok()?;
        modules.get(position)
    }
}

/// Bound the request-private descriptor and its named digest before allocating their byte buffers.
fn read_selection_file(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|error| format!("cannot open {}: {error}", path.display()))?;
    read_bounded_file(file, path, limit)
}

/// Read an already opened staged file with a bound on both its observed length and the actual read.
fn read_bounded_file(file: File, path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let metadata = file
        .metadata()
        .map_err(|error| format!("cannot inspect {}: {error}", path.display()))?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(format!(
            "{} exceeds the staged selection file limit of {limit} bytes",
            path.display()
        ));
    }
    let capacity = usize::try_from(metadata.len()).map_err(|_| {
        format!(
            "{} of {} bytes does not fit this target's address space",
            path.display(),
            metadata.len()
        )
    })?;
    let mut bytes = Vec::with_capacity(capacity);
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    if recorded_length(bytes.len()) > limit {
        return Err(format!(
            "{} exceeds the staged selection file limit of {limit} bytes",
            path.display()
        ));
    }
    Ok(bytes)
}

/// The final events of an admitted module, by the native function name of the body each belongs to.
///
/// Bakery writes the page only for a module whose every witness still validates. No page, or a page that cannot be
/// read, does not decode or names another module, admits nothing: every body then takes the keyed route. A page is
/// known by the digest of its bytes: the one Oven names it by when it stages one, else the digest of the bytes read
/// here. A page this worker already read for that content is the page it kept, with the products it restored from it,
/// and its bytes are not read again.
pub(crate) fn admitted_page(frames: Option<&Arc<StagedFrames>>, module: &str, generation: Option<&str>) -> ModulePage {
    let (Some(frames), Some(_)) = (frames, generation) else {
        return ModulePage::empty();
    };
    let Ok(path) = frames.module_page(module) else {
        return ModulePage::empty();
    };
    let inspect = path.to_string_lossy().ends_with(REPOSITION_MODULE_PAGE);
    let encoded = OnceLock::new();
    let content = match frames.named_content(&path) {
        Ok(Some(content)) => content,
        Err(_) => return ModulePage::empty(),
        Ok(None) => {
            let Ok(bytes) = frames.bytes(&path) else {
                return ModulePage::empty();
            };
            let content = Sha256::digest(&bytes).into();
            let _ = encoded.set(transferred_view(bytes));
            content
        }
    };
    let resident = resident_page(&content, module, inspect, || {
        let view = page_view(&encoded, frames, &path, &content)?;
        let page = read_page(view, module, inspect)?;
        Some((page, recorded_length(view.0.as_bytes().len())))
    });
    let Some(resident) = resident else {
        return ModulePage::empty();
    };
    ModulePage {
        resident,
        frames: Some(Arc::clone(frames)),
        path,
        content,
        encoded,
        module: module.to_owned(),
    }
}

/// A page that admits nothing.
fn no_page() -> AdmittedPage {
    AdmittedPage {
        events: HashMap::new(),
        inspect_placement: true,
        reuse: None,
    }
}

/// Decode a module page, refusing one that names another module.
fn read_page(view: &MappedView, module: &str, inspect: bool) -> Option<AdmittedPage> {
    let (members, reuse) = read_plan_module_selection(view, module, !inspect).ok()?;
    Some(AdmittedPage {
        events: members
            .into_iter()
            .map(|member| (member.function.clone(), member))
            .collect(),
        inspect_placement: inspect,
        reuse,
    })
}

/// Distinguish fully admitted modules from modules with individual restored functions.
fn note_suffix(complete: bool) -> &'static str {
    if complete {
        ADMITTED_MODULE_NOTE
    } else {
        PARTIAL_MODULE_NOTE
    }
}

/// Settled module admissions from a single compilation request.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct PlanAdmissions {
    selection: Option<PlanModuleSelection>,
    modules: BTreeMap<String, SettledModule>,
    #[serde(skip)]
    frames: OnceLock<Arc<StagedFrames>>,
}

impl PlanAdmissions {
    /// Start the lowering request with its independently accepted module selection, when present.
    pub fn with_selection(selection: Option<PlanModuleSelection>) -> Self {
        Self {
            selection,
            modules: BTreeMap::new(),
            frames: OnceLock::new(),
        }
    }

    /// Discard the transport snapshot when the caller begins another activation with this admission object.
    pub(crate) fn begin_activation(&mut self) {
        self.frames.take();
    }

    /// Share the request's lazy index with readers that need to keep their selected page after this borrow ends.
    pub(crate) fn staged(&self, directory: &Path) -> Result<&Arc<StagedFrames>, String> {
        let frames = self.frames.get_or_init(|| Arc::new(StagedFrames::new(directory)));
        if frames.directory() != directory {
            return Err("Plan admission was rebound to a different staged directory".into());
        }
        Ok(frames)
    }

    /// The independently accepted selection for this entire request.
    pub(crate) fn selection(&self) -> Option<&PlanModuleSelection> {
        self.selection.as_ref()
    }

    /// Borrow the exact module admissions established by lowering.
    pub(crate) fn modules(&self) -> &BTreeMap<String, SettledModule> {
        &self.modules
    }
}

/// A module's exact admission note and the native inputs established for its functions, in the same order.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct SettledModule {
    #[serde(with = "crate::receipt_fields")]
    pub members: Arc<SettledMembers>,
    compact: Option<WholeModuleAdmission>,
}

/// Module evidence independent of the activation's current whole-module note.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct SettledMembers {
    pub note: AdmittedModule,
    pub products: Vec<AdmittedProduct>,
}

/// The exact product identity and helper inventory established while admitting one native function.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct AdmittedProduct {
    pub key: String,
    pub digest: String,
    pub helpers: Vec<String>,
}

impl AdmittedProduct {
    /// Project the fingerprint the native reader needs from an already authenticated member.
    pub(crate) fn definition(&self, function: &AdmittedFunction) -> AdmittedDefinition {
        AdmittedDefinition {
            function: function.function.clone(),
            identity: function.identity.clone(),
            key: self.key.clone(),
            digest: self.digest.clone(),
        }
    }
}

/// Publish the Oven note for a restored module and transfer its checked native inputs to this request's publisher.
#[allow(clippy::too_many_arguments)]
pub(crate) fn report_admitted(
    admissions: &mut PlanAdmissions,
    report: Option<&str>,
    module: &str,
    functions: Vec<AdmittedFunction>,
    evidence: Vec<AdmittedProduct>,
    ordinary: usize,
    inspected: bool,
    products: Option<&str>,
    positioned: Option<[u8; 32]>,
) -> Result<Option<Arc<SettledMembers>>, String> {
    let (Some(report), Some(directory)) = (report, products) else {
        return Ok(None);
    };
    validate_admitted_products(module, &functions, &evidence)?;
    let members = Arc::new(SettledMembers {
        note: AdmittedModule {
            module: module.to_owned(),
            complete: functions.len() == ordinary,
            functions,
            inspected,
        },
        products: evidence,
    });
    settle_members(admissions, report, directory, &members, positioned)?;
    Ok(Some(members))
}

/// Bind retained module-member evidence to this request's independently accepted page and publication scope.
pub(crate) fn settle_members(
    admissions: &mut PlanAdmissions,
    report: &str,
    directory: &str,
    members: &Arc<SettledMembers>,
    positioned: Option<[u8; 32]>,
) -> Result<(), String> {
    let note = &members.note;
    let basename = hex::encode(note.module.as_bytes());
    let selected = note_suffix(note.complete);
    let private = Path::new(directory).join("admissions");
    let root = Path::new(report);
    for suffix in [ADMITTED_MODULE_NOTE, PARTIAL_MODULE_NOTE] {
        if suffix != selected || note.functions.is_empty() {
            let path = private.join(format!("{basename}{suffix}"));
            for stale in [placement_path(&path), path, root.join(format!("{basename}{suffix}"))] {
                if stale.is_file() {
                    file_access::remove_file(&stale)?;
                }
            }
        }
    }
    if note.functions.is_empty() {
        admissions.modules.remove(&note.module);
        return Ok(());
    }
    let name = format!("{basename}{selected}");
    let compact = whole_module_candidate(admissions.selection(), note, positioned);
    if compact.is_none() {
        write_admitted_note(&private.join(&name), &root.join(&name), note)?;
    }
    admissions.modules.insert(
        note.module.clone(),
        SettledModule {
            members: Arc::clone(members),
            compact,
        },
    );
    Ok(())
}

/// Nominate a complete admission only when the worker used the exact current positioned selection.
fn whole_module_candidate(
    selection: Option<&PlanModuleSelection>,
    note: &AdmittedModule,
    positioned: Option<[u8; 32]>,
) -> Option<WholeModuleAdmission> {
    let selection = selection?;
    let selected = selection.module(&note.module)?;
    let digest = hex::encode(positioned?);
    let count = i64::try_from(note.functions.len()).ok()?;
    if !note.complete
        || note.inspected
        || !selected.positioned
        || selected.count != count
        || selected.digest != digest
        || note.functions.iter().any(|function| function.placement.is_some())
    {
        return None;
    }
    Some(WholeModuleAdmission {
        module: note.module.clone(),
        output: selected.output.clone(),
        digest,
        count,
        selection: hex::encode(selection.digest()),
    })
}

/// Emit a nominated admission once the publisher knows which declarations the scalar events already name.
pub(crate) fn publish_settled_module_note(
    directory: &Path,
    report: &Path,
    settled: &SettledModule,
    reported: &HashSet<String>,
) -> Result<Option<[u8; 32]>, String> {
    let Some(compact) = &settled.compact else {
        return Ok(None);
    };
    let basename = format!("{}{ADMITTED_MODULE_NOTE}", hex::encode(&compact.module));
    let private = directory.join(&basename);
    let diagnostic = report.join(&basename);
    if settled
        .members
        .note
        .functions
        .iter()
        .any(|function| reported.contains(&function.function))
    {
        write_admitted_note(&private, &diagnostic, &settled.members.note)?;
        return Ok(None);
    }
    let encoded = encode_whole_module_admission(compact)?;
    prepare_note_directory(&private)?;
    match incan_std_primitives::held_files::remove_file_when_free(&placement_path(&private)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    write_note_bytes(&private, &diagnostic, &encoded)?;
    Ok(Some(Sha256::digest(&encoded).into()))
}

/// Reject an incomplete or ambiguous module admission before either consumer sees it.
fn validate_admitted_products(
    module: &str,
    functions: &[AdmittedFunction],
    products: &[AdmittedProduct],
) -> Result<(), String> {
    if products.len() != functions.len() {
        return Err("admitted products are not aligned with the restored functions".into());
    }
    let mut names = HashSet::new();
    for (function, product) in functions.iter().zip(products) {
        if function.function.is_empty()
            || !names.insert(&function.function)
            || !product_hex(&product.key)
            || !product.digest.strip_prefix("sha256:").is_some_and(product_hex)
            || function
                .placement
                .as_ref()
                .is_some_and(|placement| placement.key != product.key)
        {
            return Err(format!("admitted products of {module} disagree with its note"));
        }
    }
    Ok(())
}

/// Write the request-local note Oven reads, with its sparse positions and the shared descriptor's diagnostic copy.
fn write_admitted_note(path: &Path, diagnostic: &Path, note: &AdmittedModule) -> Result<(), String> {
    let encoded = encode_module_note(note)?;
    prepare_note_directory(path)?;
    store_module_placement(&placement_path(path), note)?;
    write_note_bytes(path, diagnostic, &encoded)
}

/// Store only the note's changed placements at the companion `path`, or remove a stale companion.
pub(crate) fn store_module_placement(path: &Path, note: &AdmittedModule) -> Result<(), String> {
    match encode_module_placement(note)? {
        Some(encoded) => Ok(file_access::write_file(path, encoded)?),
        None if path.is_file() => Ok(file_access::remove_file(path)?),
        None => Ok(()),
    }
}

/// Read an admission note with its sparse placement companion, as Oven's Plan facade reads it.
#[cfg(test)]
pub(crate) fn read_module_admission(path: &Path) -> Result<AdmittedModule, String> {
    use incan_mir_plan_native::{bind_module_placement, decode_module_note};

    let note = decode_module_note(&file_access::read_file(path)?)?;
    let companion = placement_path(path);
    if !companion.is_file() {
        return Ok(note);
    }
    bind_module_placement(note, &file_access::read_file(&companion)?)
}

/// Ensure the request-private admission directory exists before emitting either note shape.
fn prepare_note_directory(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        file_access::create_dir(parent)?;
    }
    Ok(())
}

/// Preserve the exact request-private bytes in the public diagnostic copy.
fn write_note_bytes(path: &Path, diagnostic: &Path, encoded: &[u8]) -> Result<(), String> {
    file_access::write_file(path, encoded)?;
    Ok(file_access::write_file(diagnostic, encoded)?)
}

/// The coordinates beside the note Oven reads.
pub(crate) fn placement_path(note: &Path) -> PathBuf {
    PathBuf::from(format!("{}.placement", note.display()))
}

/// Match a complete lowercase SHA-256 representation used by native product keys and digests.
fn product_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Read the module notes the request made available to Oven.
#[cfg(test)]
fn read_admitted(directory: &Path) -> Result<Vec<AdmittedModule>, String> {
    let mut notes = Vec::new();
    if !directory.is_dir() {
        return Ok(notes);
    }
    let mut paths = file_access::read_dir(directory)?;
    paths.sort_by_key(|path| path.to_string_lossy().into_owned());
    for path in paths {
        let text = path.to_string_lossy();
        if !text.ends_with(ADMITTED_MODULE_NOTE) && !text.ends_with(PARTIAL_MODULE_NOTE) {
            continue;
        }
        let note = read_module_admission(&path)?;
        let name = path.file_name().map(|name| name.to_string_lossy().into_owned());
        let expected = format!("{}{}", hex::encode(note.module.as_bytes()), note_suffix(note.complete));
        if name.as_deref() != Some(expected.as_str()) {
            return Err("module admission note disagrees with its filename".into());
        }
        notes.push(note);
    }
    Ok(notes)
}

#[cfg(test)]
mod tests;

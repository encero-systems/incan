//! A stored list cut into pages, so the allowance of one stored write bounds one page and never a module.
//!
//! A list is a tree of pages. A leaf page holds entries; an index page holds a reference to each page below it: its
//! digest, the number of entries under it and, in a keyed list, its first key. A list whose entries fit one page keeps
//! that page inside its directory, read by the same code as a fetched page. Any other list keeps its top index page
//! there, and every page under it is its own item, written and admitted on its own allowance, under the same
//! dictionary as the declarations.
//!
//! Where a page ends depends only on the entries: after at least [`PAGE_MINIMUM`] entries, a page ends at an entry
//! whose content hash has its low bits clear, and at [`PAGE_MAXIMUM`] entries in any case. The same entries therefore
//! always give the same pages, and an edit of one entry rewrites its page and the index pages above it only. Equal
//! entries hash alike, so a run of them, such as the digests of byte-identical declarations, is cut only at
//! [`PAGE_MAXIMUM`], which still bounds every page.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

use super::super::{Cell, CheckedNamespaceError, Project, read_fields};
use super::field;
use super::namespace_directory::{ExecutableItemAddress, ItemBytes, encode_item, kind_bytes, open_item};

/// A page never ends before this many entries.
pub(super) const PAGE_MINIMUM: usize = 2_048;
/// Past the minimum, a page ends at an entry whose hash has these bits clear: one entry in 2,048.
const PAGE_CUT_MASK: u64 = 2_047;
/// A page always ends at this many entries.
pub(super) const PAGE_MAXIMUM: usize = 16_384;

const ENTRIES: u64 = field(b"entrs_");
const PAGES: u64 = field(b"pages_");

/// Pages of SHA-256 item digests and of required canonical identities: `list<binary>`.
pub(super) const BINARY_PAGES: u64 = field(b"pgbinr");
/// Pages of optional binary values, a roster's scope digests: `list<option<binary>>`.
pub(super) const OPTIONAL_BINARY_PAGES: u64 = field(b"pgobin");
/// Pages of optional text values, a namespace's scope digests: `list<option<string>>`.
pub(super) const OPTIONAL_TEXT_PAGES: u64 = field(b"pgostr");
/// Pages of scope slots: `list<u64>`.
pub(super) const SLOT_PAGES: u64 = field(b"pgu64_");
/// Pages of a sorted lookup: key, first position and whether the key repeats: `list<tuple<binary,u64,boolean>>`.
pub(super) const KEY_PAGES: u64 = field(b"pgkeys");
/// Pages of a roster's default owners and parameters, in canonical order: `list<tuple<string,u64>>`.
pub(super) const OWNER_PAGES: u64 = field(b"pgdflt");
/// Pages of a module's decorated binding rows, in binding order: `list<record@DecoratedBindingRow>`.
pub(super) const BINDING_PAGES: u64 = field(b"pgbind");

/// Every page kind, each the item kind its pages are stored under.
pub(super) const PAGE_KINDS: [u64; 7] = [
    BINARY_PAGES,
    OPTIONAL_BINARY_PAGES,
    OPTIONAL_TEXT_PAGES,
    SLOT_PAGES,
    KEY_PAGES,
    OWNER_PAGES,
    BINDING_PAGES,
];

/// How the entries of a keyed list are ordered: the key of one entry.
pub(super) type EntryKey = fn(&Cell) -> Result<Vec<u8>, String>;

/// One reference of an index page.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PageReference {
    pub(super) address: ExecutableItemAddress,
    count: usize,
    first: Vec<u8>,
}

/// One admitted page.
#[derive(Debug)]
pub(super) enum Page {
    Leaf(Vec<Cell>),
    Index(Vec<PageReference>),
}

/// Write lists for one source module, collecting the bytes of every page that is not kept in its directory.
pub(super) struct PageWriter<'a> {
    source: &'a str,
    items: &'a mut Vec<Vec<u8>>,
}

impl<'a> PageWriter<'a> {
    /// Add the bytes of written pages to `items`, after whatever it holds.
    pub(super) fn new(source: &'a str, items: &'a mut Vec<Vec<u8>>) -> Self {
        Self { source, items }
    }

    /// Write a list addressed by position and return its directory cell.
    pub(super) fn positional(&mut self, kind: u64, entries: Vec<Cell>) -> Result<Cell, String> {
        let hashes = entries.iter().map(cell_hash).collect();
        self.write(kind, entries, hashes, Vec::new())
    }

    /// Write a keyed list, whose entries are strictly ascending by `key`, and return its directory cell.
    pub(super) fn keyed(&mut self, kind: u64, entries: Vec<Cell>, key: EntryKey) -> Result<Cell, String> {
        let keys = entries.iter().map(key).collect::<Result<Vec<_>, _>>()?;
        if keys.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err("a keyed list must be strictly ascending".into());
        }
        let hashes = keys.iter().map(|key| bytes_hash(key)).collect();
        self.write(kind, entries, hashes, keys)
    }

    /// Cut the entries into leaf pages, then the references into index pages until one page holds them all.
    fn write(&mut self, kind: u64, entries: Vec<Cell>, hashes: Vec<u64>, keys: Vec<Vec<u8>>) -> Result<Cell, String> {
        let cuts = cut(&hashes);
        if cuts.len() <= 1 {
            return Ok(page_cell(entries, Vec::new()));
        }
        let mut entries = entries.into_iter();
        let mut start = 0;
        let mut references = Vec::with_capacity(cuts.len());
        for end in cuts {
            let page: Vec<Cell> = entries.by_ref().take(end - start).collect();
            let first = keys.get(start).cloned().unwrap_or_default();
            references.push(self.page(kind, page_cell(page, Vec::new()), end - start, first)?);
            start = end;
        }
        loop {
            let hashes: Vec<u64> = references.iter().map(|reference| reference_hash(reference)).collect();
            let cuts = cut(&hashes);
            if cuts.len() <= 1 {
                return Ok(page_cell(Vec::new(), references.iter().map(reference_cell).collect()));
            }
            let mut start = 0;
            let mut above = Vec::with_capacity(cuts.len());
            for end in cuts {
                let below = &references[start..end];
                let count = below.iter().map(|reference| reference.count).sum();
                let cell = page_cell(Vec::new(), below.iter().map(reference_cell).collect());
                above.push(self.page(kind, cell, count, below[0].first.clone())?);
                start = end;
            }
            references = above;
        }
    }

    /// Store one page as its own item and return the reference that names it.
    fn page(&mut self, kind: u64, cell: Cell, count: usize, first: Vec<u8>) -> Result<PageReference, String> {
        let bytes = encode_item(kind, cell, self.source).map_err(|error| {
            format!(
                "a page of module `{}` is larger than one stored page admits: {error}",
                self.source
            )
        })?;
        let digest = hex::encode(Sha256::digest(&bytes));
        self.items.push(bytes);
        Ok(PageReference {
            address: ExecutableItemAddress {
                kind: kind_bytes(kind),
                digest,
            },
            count,
            first,
        })
    }
}

/// The end of each page, as an exclusive position, for entries with these hashes.
fn cut(hashes: &[u64]) -> Vec<usize> {
    let mut ends = Vec::new();
    let mut start = 0;
    for (position, hash) in hashes.iter().enumerate() {
        let length = position + 1 - start;
        if length >= PAGE_MAXIMUM || (length >= PAGE_MINIMUM && hash & PAGE_CUT_MASK == 0) {
            ends.push(position + 1);
            start = position + 1;
        }
    }
    if start < hashes.len() || ends.is_empty() {
        ends.push(hashes.len());
    }
    ends
}

/// The cell of a page: its entries and its page references.
fn page_cell(entries: Vec<Cell>, pages: Vec<Cell>) -> Cell {
    Cell::Record(vec![(ENTRIES, Cell::List(entries)), (PAGES, Cell::List(pages))])
}

/// The cell of a page reference: its digest's bytes, the number of entries under it and its first key.
fn reference_cell(reference: &PageReference) -> Cell {
    Cell::Tuple(vec![
        Cell::Binary(hex::decode(&reference.address.digest).unwrap_or_default()),
        Cell::Unsigned(reference.count as u64),
        Cell::Binary(reference.first.clone()),
    ])
}

/// A reference's digest is already uniform, so its first eight bytes are its hash.
fn reference_hash(reference: &PageReference) -> u64 {
    let digest = hex::decode(&reference.address.digest).unwrap_or_default();
    digest
        .get(..8)
        .and_then(|bytes| bytes.try_into().ok())
        .map_or(0, u64::from_be_bytes)
}

/// The content hash of one entry: FNV-1a over its tagged contents, then mixed so its low bits are uniform.
fn cell_hash(cell: &Cell) -> u64 {
    let mut hash = Fnv::default();
    hash.cell(cell);
    mix(hash.0)
}

/// The mixed FNV-1a hash of `bytes`, length first.
fn bytes_hash(bytes: &[u8]) -> u64 {
    let mut hash = Fnv::default();
    hash.bytes(bytes);
    mix(hash.0)
}

/// The SplitMix64 finalizer.
fn mix(mut value: u64) -> u64 {
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    /// Add the length of `bytes`, then each byte.
    fn bytes(&mut self, bytes: &[u8]) {
        self.word(bytes.len() as u64);
        for byte in bytes {
            self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    /// Add the eight big-endian bytes of `word`.
    fn word(&mut self, word: u64) {
        for byte in word.to_be_bytes() {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    /// Add `cell`: a tag for its kind, then its contents.
    fn cell(&mut self, cell: &Cell) {
        match cell {
            Cell::Text(text) => {
                self.word(1);
                self.bytes(text.as_bytes());
            }
            Cell::Binary(bytes) => {
                self.word(2);
                self.bytes(bytes);
            }
            Cell::Boolean(value) => self.word(3 + u64::from(*value)),
            Cell::Signed(value) => {
                self.word(5);
                self.word(*value as u64);
            }
            Cell::Unsigned(value) => {
                self.word(6);
                self.word(*value);
            }
            Cell::WideSigned(value) => {
                self.word(7);
                self.bytes(&value.to_be_bytes());
            }
            Cell::WideUnsigned(value) => {
                self.word(8);
                self.bytes(&value.to_be_bytes());
            }
            Cell::Float(value) => {
                self.word(9);
                self.word(value.to_bits());
            }
            Cell::None => self.word(10),
            Cell::Some(value) => {
                self.word(11);
                self.cell(value);
            }
            Cell::List(values) | Cell::Tuple(values) => {
                self.word(12 + u64::from(matches!(cell, Cell::Tuple(_))));
                self.word(values.len() as u64);
                values.iter().for_each(|value| self.cell(value));
            }
            Cell::Map(entries) => {
                self.word(14);
                self.word(entries.len() as u64);
                for (key, value) in entries {
                    self.cell(key);
                    self.cell(value);
                }
            }
            Cell::Record(fields) | Cell::Variant(_, fields) => {
                if let Cell::Variant(tag, _) = cell {
                    self.word(15);
                    self.word(*tag);
                } else {
                    self.word(16);
                }
                self.word(fields.len() as u64);
                for (identity, value) in fields {
                    self.word(*identity);
                    self.cell(value);
                }
            }
        }
    }
}

impl Page {
    /// Read a page cell, refusing one that is neither a leaf nor an index.
    fn read(cell: Cell) -> Result<Self, String> {
        let Cell::Record(fields) = cell else {
            return Err("expected a list page".into());
        };
        let [entries, pages] = read_fields(fields, [ENTRIES, PAGES])?;
        let (Cell::List(entries), Cell::List(pages)) = (entries, pages) else {
            return Err("a list page holds lists".into());
        };
        if pages.is_empty() {
            return Ok(Self::Leaf(entries));
        }
        if !entries.is_empty() {
            return Err("a list page holds either entries or pages".into());
        }
        pages
            .into_iter()
            .map(|page| match page {
                Cell::Tuple(parts) => match <[Cell; 3]>::try_from(parts) {
                    Ok([Cell::Binary(digest), Cell::Unsigned(count), Cell::Binary(first)])
                        if digest.len() == 32 && count > 0 =>
                    {
                        Ok((digest, count, first))
                    }
                    _ => Err("a list page has an invalid page reference".into()),
                },
                _ => Err("a list page has an invalid page reference".into()),
            })
            .map(|reference| {
                reference.and_then(|(digest, count, first)| {
                    Ok(PageReference {
                        address: ExecutableItemAddress {
                            kind: Vec::new(),
                            digest: hex::encode(digest),
                        },
                        count: usize::try_from(count).map_err(|_| "a page count exceeds usize")?,
                        first,
                    })
                })
            })
            .collect::<Result<Vec<_>, String>>()
            .map(Self::Index)
    }

    /// The number of entries under this page.
    fn count(&self) -> usize {
        match self {
            Self::Leaf(entries) => entries.len(),
            Self::Index(references) => references.iter().map(|reference| reference.count).sum(),
        }
    }
}

/// One list of a directory: its top page, with every other page fetched by digest when a read reaches it.
#[derive(Debug)]
pub(super) struct PagedList {
    kind: u64,
    key: Option<EntryKey>,
    root: Arc<Page>,
}

/// The pages of one module's lists already admitted, by digest, shared by every read of the module.
pub(super) struct PageCache {
    source: String,
    pages: Mutex<HashMap<String, Arc<Page>>>,
}

/// Supply the bytes of the named pages, in their order, each authenticated under its digest.
pub(super) type PageSupply<'a, E> = dyn FnMut(&[ExecutableItemAddress]) -> Result<Vec<ItemBytes>, E> + 'a;

/// The error that refuses a stored list as invalid, with `message`.
pub(super) fn invalid<E: From<CheckedNamespaceError>>(message: impl Into<String>) -> E {
    E::from(CheckedNamespaceError::Invalid(message.into()))
}

impl PagedList {
    /// Read a list addressed by position from its directory cell.
    pub(super) fn positional(kind: u64, cell: Cell) -> Result<Self, String> {
        Self::read(kind, None, cell)
    }

    /// Read a keyed list from its directory cell.
    pub(super) fn keyed(kind: u64, key: EntryKey, cell: Cell) -> Result<Self, String> {
        Self::read(kind, Some(key), cell)
    }

    /// A list without entries, as a directory reads a declaration kind it holds no item of.
    pub(super) fn empty(kind: u64) -> Self {
        Self {
            kind,
            key: None,
            root: Arc::new(Page::Leaf(Vec::new())),
        }
    }

    /// Read a list's top page from its directory cell, giving each page reference the list's item kind; refuses a keyed
    /// leaf page whose keys are not strictly ascending.
    fn read(kind: u64, key: Option<EntryKey>, cell: Cell) -> Result<Self, String> {
        let mut root = Page::read(cell)?;
        if let Page::Index(references) = &mut root {
            for reference in references.iter_mut() {
                reference.address.kind = kind_bytes(kind);
            }
        }
        if let (Some(key), Page::Leaf(entries)) = (key, &root) {
            check_ascending(key, entries)?;
        }
        Ok(Self {
            kind,
            key,
            root: Arc::new(root),
        })
    }

    /// The number of entries.
    pub(super) fn len(&self) -> usize {
        self.root.count()
    }

    /// Whether the directory holds every entry, so that no read fetches a page.
    pub(super) fn is_whole(&self) -> bool {
        matches!(*self.root, Page::Leaf(_))
    }

    /// The entries of a list that its directory holds whole, without fetching anything.
    pub(super) fn whole(&self) -> Option<&[Cell]> {
        match &*self.root {
            Page::Leaf(entries) => Some(entries),
            Page::Index(_) => None,
        }
    }

    /// The page under `position`, as far as the cache reaches: the entry, or the reference to fetch next.
    fn step(&self, mut position: usize, cache: &PageCache) -> Result<Result<Cell, PageReference>, String> {
        let mut page = Arc::clone(&self.root);
        loop {
            let next = match &*page {
                Page::Leaf(entries) => {
                    return entries
                        .get(position)
                        .cloned()
                        .map(Ok)
                        .ok_or_else(|| "a list omits a selected entry".into());
                }
                Page::Index(references) => {
                    let mut chosen = None;
                    for reference in references {
                        if position < reference.count {
                            chosen = Some(reference);
                            break;
                        }
                        position -= reference.count;
                    }
                    let reference = chosen.ok_or("a list omits a selected entry")?;
                    match cache.held(&reference.address.digest) {
                        Some(page) => page,
                        None => return Ok(Err(reference.clone())),
                    }
                }
            };
            page = next;
        }
    }

    /// Read every entry, one demand per level of pages.
    pub(super) fn all<E: From<CheckedNamespaceError>>(
        &self,
        cache: &PageCache,
        supply: &mut PageSupply<'_, E>,
    ) -> Result<Vec<Cell>, E> {
        let [entries] = <[Vec<Cell>; 1]>::try_from(read_all(&[self], cache, supply)?)
            .map_err(|_| invalid::<E>("a list read lost its entries"))?;
        Ok(entries)
    }

    /// Find the entry with exactly `key` in a keyed list, and its position, fetching one page per level.
    pub(super) fn find<E: From<CheckedNamespaceError>>(
        &self,
        wanted: &[u8],
        cache: &PageCache,
        supply: &mut PageSupply<'_, E>,
    ) -> Result<Option<(usize, Cell)>, E> {
        let (position, found) = self.seek(wanted, cache, supply)?;
        Ok(found.map(|entry| (position, entry)))
    }

    /// The number of entries of a keyed list whose key is below `wanted`, and the entry with exactly that key when
    /// there is one, fetching one page per level.
    pub(super) fn seek<E: From<CheckedNamespaceError>>(
        &self,
        wanted: &[u8],
        cache: &PageCache,
        supply: &mut PageSupply<'_, E>,
    ) -> Result<(usize, Option<Cell>), E> {
        let key = self.key.ok_or_else(|| invalid("a positional list has no keys"))?;
        let mut page = Arc::clone(&self.root);
        let mut offset = 0;
        loop {
            let next = match &*page {
                Page::Leaf(entries) => {
                    let (mut low, mut high) = (0, entries.len());
                    while low < high {
                        let middle = low + (high - low) / 2;
                        let found = key(&entries[middle]).map_err(invalid::<E>)?;
                        match found.as_slice().cmp(wanted) {
                            std::cmp::Ordering::Less => low = middle + 1,
                            std::cmp::Ordering::Greater => high = middle,
                            std::cmp::Ordering::Equal => {
                                return Ok((offset + middle, Some(entries[middle].clone())));
                            }
                        }
                    }
                    return Ok((offset + low, None));
                }
                Page::Index(references) => {
                    let below = references.partition_point(|reference| reference.first.as_slice() <= wanted);
                    let Some(index) = below.checked_sub(1) else {
                        return Ok((0, None));
                    };
                    offset += references[..index]
                        .iter()
                        .map(|reference| reference.count)
                        .sum::<usize>();
                    let reference = &references[index];
                    match cache.held(&reference.address.digest) {
                        Some(page) => page,
                        None => {
                            cache.fetch_from(&[(self, reference.clone())], supply)?;
                            cache
                                .held(&reference.address.digest)
                                .ok_or_else(|| invalid("a list page is missing"))?
                        }
                    }
                }
            };
            page = next;
        }
    }
}

/// A sorted lookup of the keys at each position: each key once, with its first position and whether it repeats.
pub(super) fn lookup(keys: Vec<Option<Vec<u8>>>) -> Vec<Cell> {
    let mut found = BTreeMap::<Vec<u8>, (usize, bool)>::new();
    for (position, key) in keys.into_iter().enumerate() {
        if let Some(key) = key {
            found
                .entry(key)
                .and_modify(|(_, repeated)| *repeated = true)
                .or_insert((position, false));
        }
    }
    found
        .into_iter()
        .map(|(key, (position, repeated))| {
            Cell::Tuple(vec![Cell::Binary(key), position.project(), Cell::Boolean(repeated)])
        })
        .collect()
}

/// The key of one lookup entry.
pub(super) fn lookup_key(entry: &Cell) -> Result<Vec<u8>, String> {
    match entry {
        Cell::Tuple(parts) => match parts.as_slice() {
            [Cell::Binary(key), Cell::Unsigned(_), Cell::Boolean(_)] => Ok(key.clone()),
            _ => Err("a directory has an invalid lookup entry".into()),
        },
        _ => Err("a directory has an invalid lookup entry".into()),
    }
}

/// The position and repetition of one lookup entry.
pub(super) fn lookup_position(entry: Cell) -> Result<(usize, bool), String> {
    match entry {
        Cell::Tuple(parts) => match <[Cell; 3]>::try_from(parts) {
            Ok([_, position, Cell::Boolean(repeated)]) => Ok((usize::restore(position)?, repeated)),
            _ => Err("a directory has an invalid lookup entry".into()),
        },
        _ => Err("a directory has an invalid lookup entry".into()),
    }
}

/// Read every entry of each list, fetching each level of all the lists' pages in one demand.
pub(super) fn read_all<E: From<CheckedNamespaceError>>(
    lists: &[&PagedList],
    cache: &PageCache,
    supply: &mut PageSupply<'_, E>,
) -> Result<Vec<Vec<Cell>>, E> {
    let mut levels: Vec<Vec<Arc<Page>>> = lists.iter().map(|list| vec![Arc::clone(&list.root)]).collect();
    loop {
        let mut missing: Vec<(&PagedList, PageReference)> = Vec::new();
        for (list, level) in lists.iter().zip(&levels) {
            let leaves = level.iter().filter(|page| matches!(***page, Page::Leaf(_))).count();
            if leaves != 0 && leaves != level.len() {
                return Err(invalid("a list mixes entries and pages on one level"));
            }
            for page in level {
                if let Page::Index(below) = &**page {
                    missing.extend(below.iter().map(|reference| (*list, reference.clone())));
                }
            }
        }
        if missing.is_empty() {
            return Ok(levels
                .iter()
                .map(|level| {
                    level
                        .iter()
                        .flat_map(|page| match &**page {
                            Page::Leaf(entries) => entries.clone(),
                            Page::Index(_) => Vec::new(),
                        })
                        .collect()
                })
                .collect());
        }
        cache.fetch_from(&missing, supply)?;
        for level in &mut levels {
            if level.iter().all(|page| matches!(**page, Page::Leaf(_))) {
                continue;
            }
            *level = level
                .iter()
                .flat_map(|page| match &**page {
                    Page::Index(below) => below.clone(),
                    Page::Leaf(_) => Vec::new(),
                })
                .map(|reference| {
                    cache
                        .held(&reference.address.digest)
                        .ok_or_else(|| invalid("a list page is missing"))
                })
                .collect::<Result<_, E>>()?;
        }
    }
}

/// Read the entries at each position of each list, fetching what the cache lacks in one demand per level.
pub(super) fn resolve<E: From<CheckedNamespaceError>>(
    wanted: &[(&PagedList, usize)],
    cache: &PageCache,
    supply: &mut PageSupply<'_, E>,
) -> Result<Vec<Cell>, E> {
    loop {
        let mut found = Vec::with_capacity(wanted.len());
        let mut missing: Vec<(&PagedList, PageReference)> = Vec::new();
        for (list, position) in wanted {
            match list.step(*position, cache).map_err(invalid::<E>)? {
                Ok(entry) => found.push(entry),
                Err(reference) => {
                    if !missing
                        .iter()
                        .any(|(_, held)| held.address.digest == reference.address.digest)
                    {
                        missing.push((list, reference));
                    }
                }
            }
        }
        if missing.is_empty() {
            return Ok(found);
        }
        cache.fetch_from(&missing, supply)?;
    }
}

impl PageCache {
    /// An empty cache for one source module's lists.
    pub(super) fn new(source: &str) -> Self {
        Self {
            source: source.to_owned(),
            pages: Mutex::new(HashMap::new()),
        }
    }

    /// The page with `digest` if the cache holds it.
    fn held(&self, digest: &str) -> Option<Arc<Page>> {
        self.pages.lock().ok()?.get(digest).cloned()
    }

    /// Ask for the named pages in one demand, admit each on its own allowance and check it against its reference.
    fn fetch_from<E: From<CheckedNamespaceError>>(
        &self,
        missing: &[(&PagedList, PageReference)],
        supply: &mut PageSupply<'_, E>,
    ) -> Result<(), E> {
        let wanted: Vec<(&PagedList, &PageReference)> = missing
            .iter()
            .filter(|(_, reference)| self.held(&reference.address.digest).is_none())
            .map(|(list, reference)| (*list, reference))
            .collect();
        if wanted.is_empty() {
            return Ok(());
        }
        let addresses: Vec<_> = wanted.iter().map(|(_, reference)| reference.address.clone()).collect();
        let supplied = supply(&addresses)?;
        if supplied.len() != addresses.len() {
            return Err(invalid("a list page supply does not match its demand"));
        }
        for ((list, reference), bytes) in wanted.into_iter().zip(supplied) {
            if hex::encode(Sha256::digest(&bytes)) != reference.address.digest {
                return Err(invalid("a list page differs from its digest"));
            }
            let page =
                Page::read(open_item(list.kind, &bytes, &self.source).map_err(invalid::<E>)?).map_err(invalid::<E>)?;
            check_page(list, reference, &page).map_err(invalid::<E>)?;
            let mut page = page;
            if let Page::Index(references) = &mut page {
                for below in references.iter_mut() {
                    below.address.kind = kind_bytes(list.kind);
                }
            }
            self.pages
                .lock()
                .map_err(|_| invalid::<E>("a list page cache is poisoned"))?
                .insert(reference.address.digest.clone(), Arc::new(page));
        }
        Ok(())
    }
}

/// A fetched page holds exactly the entries its reference counts, starting at the key its reference names.
fn check_page(list: &PagedList, reference: &PageReference, page: &Page) -> Result<(), String> {
    if page.count() != reference.count {
        return Err("a list page differs from its reference".into());
    }
    let first = match (list.key, page) {
        (None, _) => Vec::new(),
        (Some(key), Page::Leaf(entries)) => {
            check_ascending(key, entries)?;
            entries.first().map(key).transpose()?.unwrap_or_default()
        }
        (Some(_), Page::Index(references)) => references.first().map(|below| below.first.clone()).unwrap_or_default(),
    };
    if first != reference.first {
        return Err("a list page differs from its reference".into());
    }
    Ok(())
}

/// Refuse entries whose keys are not strictly ascending.
fn check_ascending(key: EntryKey, entries: &[Cell]) -> Result<(), String> {
    let keys = entries.iter().map(key).collect::<Result<Vec<_>, _>>()?;
    if keys.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err("a keyed list is not strictly ascending".into());
    }
    Ok(())
}

/// The number of pages under the list's top page, or one when the top page holds the entries itself.
#[cfg(test)]
pub(super) fn page_count(list: &PagedList) -> usize {
    match &*list.root {
        Page::Leaf(_) => 1,
        Page::Index(references) => references.len(),
    }
}

//! The planning roster's directory and the items it names.
//!
//! The directory holds the compact module with its declaration lists emptied, the SHA-256 of each declaration and
//! default item, one paged list per kind, three sorted lookups receiver checking finds declarations by, the default
//! owners and the scope directory. Each item and each page of a list is written and admitted on its own allowance,
//! like the executable namespace's.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, OnceLock};

use incan_semantics_core::HirSourceSpan;

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::{BodyIrModule, CallableParamDefault, DefaultComputation};
use incan_semantics_core::emitted_symbol::{decode_checked_declaration_bytes, encode_checked_declaration_bytes};
use internal_models::{MappedView, PreparedWireReader};
use internal_models_native::GRAPH_OPERATION_ELEMENTS;
use internal_models_native::namespace_rows::{
    checked_projection_fields, decode_prepared_checked_projection, encode_prepared_checked_projection,
};

use super::super::super::package_tables::{adopt_table, paths_field, value_table, written_identity};
use super::super::super::{Cell, Project, read_fields, restore_executable_module_value, to_atom, to_cell};
use super::super::decorated_lists::BindingLists;
use super::super::field;
use super::super::namespace_directory::{
    BODIES, DEFAULTS, ExecutableItemAddress, ItemBytes, ItemLists, encode_item, fill_items, item_address, item_digest,
    item_refusal, kind_bytes, kind_field, open_item, split_items, unstored,
};
use super::super::paged_list::{
    KEY_PAGES, OPTIONAL_BINARY_PAGES, OWNER_PAGES, PageCache, PageWriter, PagedList, SLOT_PAGES, lookup, lookup_key,
    lookup_position, resolve,
};
use super::{NamespacePlanningError, ScopeDirectory, has_deferred_declaration, validate_scope_slots};

pub(super) static WIRE: LazyLock<Result<PreparedWireReader, String>> =
    LazyLock::new(internal_models::prepare_namespace_plan_roster_reader);

/// The directory's fields, in identity order.
const ROSTER_FIELDS: [u64; 10] = [
    field(b"bindng"),
    field(b"bodyir"),
    field(b"bodyix"),
    field(b"callix"),
    field(b"deflts"),
    field(b"extnix"),
    field(b"items_"),
    field(b"scopes"),
    field(b"slots_"),
    field(b"source"),
];
const OWNERS: u64 = field(b"owners");
const CANONICAL: u64 = 0x0deeb8fa1dbb;
const INHERITANCE: u64 = 0xa979b0141676;
pub(super) const NOMINALS: u64 = 0x3a2f9fd2cf05;
pub(super) const CALLABLES: u64 = 0x50af4d6d0e2d;

/// The bytes of the items a roster names, in the order asked, each authenticated under its digest by the supplier.
pub type RosterItems = Arc<dyn Fn(&[ExecutableItemAddress]) -> Result<Vec<ItemBytes>, String> + Send + Sync>;

/// A roster's directory and the bytes of its items, in directory order.
pub struct EncodedPlanRoster {
    pub directory: Vec<u8>,
    pub items: Vec<Vec<u8>>,
}

#[cfg(test)]
impl EncodedPlanRoster {
    /// Supply this roster's items by digest, as a snapshot does.
    pub(crate) fn supplier(&self) -> RosterItems {
        use sha2::{Digest, Sha256};
        let items: std::collections::HashMap<String, ItemBytes> = self
            .items
            .iter()
            .map(|bytes| (hex::encode(Sha256::digest(bytes)), ItemBytes::from(bytes.as_slice())))
            .collect();
        Arc::new(move |addresses: &[ExecutableItemAddress]| {
            addresses
                .iter()
                .map(|address| {
                    items
                        .get(&address.digest)
                        .cloned()
                        .ok_or_else(|| format!("missing planning roster item {}", address.digest))
                })
                .collect()
        })
    }
}

/// Collect default computations in canonical owner and parameter order before compacting the declarations.
pub(super) fn encode_defaults(module: &BodyIrModule) -> Result<(Vec<Cell>, Vec<Cell>), String> {
    let mut defaults = BTreeMap::new();
    for body in module.bodies.iter().filter(|body| has_deferred_declaration(body)) {
        for (index, param) in body.params.iter().enumerate() {
            if let CallableParamDefault::Source(default) = &param.default
                && defaults
                    .insert((body.direct_call_id.path(), index), default.as_ref())
                    .is_some()
            {
                return Err("multiple callable defaults for one selected parameter".into());
            }
        }
    }
    let (keys, values) = defaults
        .into_iter()
        .map(|((owner, slot), default)| {
            (
                Cell::Tuple(vec![Cell::Text(owner.to_owned()), slot.project()]),
                default.project(),
            )
        })
        .unzip();
    Ok((keys, values))
}

/// Write the compact checked module as a directory and one item per declaration and default computation.
pub(super) fn encode_roster(
    source: &str,
    module: &BodyIrModule,
    shell: Cell,
    scope_digests: &[Option<String>],
    slots: &[usize],
    (owners, defaults): (Vec<Cell>, Vec<Cell>),
) -> Result<EncodedPlanRoster, String> {
    let wire = WIRE.as_ref().map_err(Clone::clone)?;
    let digests = scope_digests
        .iter()
        .map(|digest| match digest {
            None => Ok(Cell::None),
            Some(digest) => {
                let digest = hex::decode(digest).map_err(|error| error.to_string())?;
                Ok(Cell::Some(Box::new(Cell::Binary(digest))))
            }
        })
        .collect::<Result<_, String>>()?;
    let Cell::Record(mut shell) = shell else {
        return Err("expected checked executable BodyIrModule".into());
    };
    let body_ids = identities(&shell, BODIES, |row| optional_identity(row))?;
    let extension_spans = identities(&shell, NOMINALS, |row| {
        Ok(match member(row, INHERITANCE)? {
            Cell::None => None,
            _ => Some(span_key(
                &written_identity(CanonicalSymbolId::restore(member(row, CANONICAL)?)?).declaration_span,
            )),
        })
    })?;
    let callable_ids = identities(&shell, CALLABLES, |row| callable_identity(row).map(Some))?;
    let (mut lists, mut items) = split_items(&mut shell, source, |kind, word, position, error| {
        item_refusal(module, source, kind, word, position, error)
    })
    .map_err(String::from)?;
    let mut default_digests = Vec::with_capacity(defaults.len());
    for (position, default) in defaults.into_iter().enumerate() {
        let bytes = encode_item(DEFAULTS, default, source).map_err(|error| {
            unstored(
                &format!("default computation {position} of module `{source}`"),
                "item",
                &error,
            )
        })?;
        default_digests.push(item_digest(&bytes));
        items.push(bytes);
    }
    lists.push((DEFAULTS, default_digests));
    let count = items.len();
    let mut pages = PageWriter::new(source, &mut items);
    let bindings = BindingLists::write(&mut shell, &mut pages)?;
    let values = [
        bindings,
        Cell::Record(shell),
        pages.keyed(KEY_PAGES, lookup(body_ids), lookup_key)?,
        pages.keyed(KEY_PAGES, lookup(callable_ids), lookup_key)?,
        Cell::Record(vec![(OWNERS, pages.keyed(OWNER_PAGES, owners, owner_key)?)]),
        pages.keyed(KEY_PAGES, lookup(extension_spans), lookup_key)?,
        ItemLists::write(lists, &mut pages)?,
        pages.positional(OPTIONAL_BINARY_PAGES, digests)?,
        pages.positional(SLOT_PAGES, slots.iter().map(Project::project).collect())?,
        Cell::Text(source.to_owned()),
    ];
    // The directory names the package declarations it holds itself by its own table.
    let mut row = Cell::Record(ROSTER_FIELDS.into_iter().zip(values).collect());
    let paths = value_table(&mut row)?;
    if let Cell::Record(fields) = &mut row {
        let at = fields.partition_point(|(identity, _)| *identity < paths_field());
        fields.insert(at, (paths_field(), paths));
    }
    let directory = encode_prepared_checked_projection(wire, &to_atom(row)).map_err(|error| {
        format!(
            "the planning roster of module `{source}`, with {count} items and pages, is larger than the \
             {GRAPH_OPERATION_ELEMENTS} elements of one stored write: {error}"
        )
    })?;
    Ok(EncodedPlanRoster { directory, items })
}

/// The key of a default owner and parameter: its owner's bytes, a zero byte and the parameter, so that keys sort as
/// the canonical order does.
fn owner_key(entry: &Cell) -> Result<Vec<u8>, String> {
    let (owner, slot) = <(String, usize)>::restore(entry.clone())?;
    if owner.is_empty() || owner.as_bytes().contains(&0) {
        return Err("invalid default parameter directory".into());
    }
    let mut key = owner.into_bytes();
    key.push(0);
    key.extend_from_slice(&(slot as u64).to_be_bytes());
    Ok(key)
}

/// The key an inherited class is found by: its declaration span.
pub(super) fn span_key(span: &HirSourceSpan) -> Vec<u8> {
    let mut key = Vec::with_capacity(49);
    key.extend_from_slice(&(span.start as u64).to_be_bytes());
    key.extend_from_slice(&(span.end as u64).to_be_bytes());
    match span.expansion {
        Some(expansion) => {
            key.push(1);
            key.extend_from_slice(&expansion);
        }
        None => key.push(0),
    }
    key
}

/// One identity per entry of a module list in the shell, before the list moves into items.
fn identities<T>(
    shell: &[(u64, Cell)],
    list: u64,
    read: impl Fn(&Cell) -> Result<T, String>,
) -> Result<Vec<T>, String> {
    match shell.iter().find(|(identity, _)| *identity == list) {
        Some((_, Cell::List(rows))) => rows.iter().map(read).collect(),
        _ => Err("checked module omits a declaration list".into()),
    }
}

/// One member of a declaration record.
fn member(row: &Cell, identity: u64) -> Result<Cell, String> {
    match row {
        Cell::Record(fields) => fields
            .iter()
            .find(|(candidate, _)| *candidate == identity)
            .map(|(_, value)| value.clone())
            .ok_or_else(|| "checked declaration omits a member".into()),
        _ => Err("expected a checked declaration record".into()),
    }
}

/// The binary form of a declaration's required canonical identity.
fn identity(row: &Cell) -> Result<Vec<u8>, String> {
    Ok(encode_checked_declaration_bytes(&written_identity(
        CanonicalSymbolId::restore(member(row, CANONICAL)?)?,
    )))
}

/// The key a Loaf callable is found by: its identity without the position of a package declaration, so the key stays
/// the same when its library moves it. Overloads share the key; a reader tells them apart by the items.
fn callable_identity(row: &Cell) -> Result<Vec<u8>, String> {
    Ok(callable_key(&CanonicalSymbolId::restore(member(row, CANONICAL)?)?))
}

/// [`callable_identity`] of `identity`.
pub(super) fn callable_key(identity: &CanonicalSymbolId) -> Vec<u8> {
    let mut key = identity.clone();
    if matches!(key.origin, incan_semantics_core::SymbolOrigin::Package { .. }) {
        key.declaration_span = HirSourceSpan::default();
    }
    encode_checked_declaration_bytes(&key)
}

/// The binary form of a body's optional canonical identity.
fn optional_identity(row: &Cell) -> Result<Option<Vec<u8>>, String> {
    Ok(Option::<CanonicalSymbolId>::restore(member(row, CANONICAL)?)?
        .map(written_identity)
        .as_ref()
        .map(encode_checked_declaration_bytes))
}

/// Decode a stored declaration identity; refuses bytes that are not one.
fn decode(bytes: &[u8]) -> Result<CanonicalSymbolId, String> {
    decode_checked_declaration_bytes(bytes).map_err(|error| error.to_string())
}

/// The directory, read once: everything but the scopes, which a scope-only consumer reads alone.
pub(super) struct RosterEntries {
    pub(super) shell: Vec<(u64, Cell)>,
    pub(super) bindings: BindingLists,
    pub(super) items: ItemLists,
    bodies: PagedList,
    callables: PagedList,
    extensions: PagedList,
    defaults: PagedList,
}

/// The sorted lookup a receiver demand consults.
#[derive(Clone, Copy)]
pub(super) enum Lookup {
    /// Bodies by canonical identity.
    Bodies,
    /// Declaration-only callables by canonical identity.
    Callables,
    /// Inherited classes by declaration span.
    Extensions,
}

/// The admitted directory bytes and the supplier of the items it names.
pub(super) struct TypedRoster {
    backing: Backing,
    source: String,
    items: RosterItems,
    pages: PageCache,
    scopes: OnceLock<Result<ScopeDirectory, NamespacePlanningError>>,
    entries: OnceLock<Result<RosterEntries, String>>,
    defaults: OnceLock<Result<Vec<(String, usize)>, String>>,
}

enum Backing {
    View(MappedView),
    Bytes(Vec<u8>),
}

impl TypedRoster {
    /// Distinguish the typed envelope from any other bytes.
    pub(super) fn is_typed(bytes: &[u8]) -> bool {
        bytes.starts_with(b"CRMB")
    }

    /// Keep a mapped directory, admitting it at its first read.
    pub(super) fn open(view: MappedView, source: &str, items: RosterItems) -> Self {
        Self::new(Backing::View(view), source, items)
    }

    /// Keep directory bytes, as the producer and the in-process readers hold them.
    pub(super) fn open_bytes(bytes: &[u8], source: &str, items: RosterItems) -> Self {
        Self::new(Backing::Bytes(bytes.to_vec()), source, items)
    }

    /// A roster over `backing` whose pages, scopes, entries and defaults are read when first asked for.
    fn new(backing: Backing, source: &str, items: RosterItems) -> Self {
        Self {
            backing,
            source: source.to_owned(),
            items,
            pages: PageCache::new(source),
            scopes: OnceLock::new(),
            entries: OnceLock::new(),
            defaults: OnceLock::new(),
        }
    }

    /// The directory bytes.
    pub(super) fn bytes(&self) -> &[u8] {
        match &self.backing {
            Backing::View(view) => view.0.as_bytes(),
            Backing::Bytes(bytes) => bytes,
        }
    }

    /// Read the named directory fields, in the order of `identities`, each with the package declarations it names
    /// where their libraries declare them now, through the directory's table.
    fn fields<const N: usize>(&self, identities: [u64; N]) -> Result<[Cell; N], String> {
        let wire = WIRE.as_ref().map_err(Clone::clone)?;
        let mut cells = match &self.backing {
            Backing::View(view) => {
                let wanted = identities
                    .iter()
                    .copied()
                    .chain([paths_field()])
                    .map(kind_bytes)
                    .collect::<Vec<_>>();
                checked_projection_fields(wire, view, &wanted)?
                    .into_iter()
                    .map(|atom| to_cell(atom).map_err(String::from))
                    .collect::<Result<Vec<_>, _>>()?
            }
            Backing::Bytes(bytes) => {
                let Cell::Record(fields) = to_cell(decode_prepared_checked_projection(wire, bytes)?)? else {
                    return Err("expected a planning roster".into());
                };
                let mut fields = fields;
                let mut take = |identity: u64| {
                    fields
                        .iter()
                        .position(|(candidate, _)| *candidate == identity)
                        .map(|at| fields.swap_remove(at).1)
                        .ok_or_else(|| "planning roster omits a directory field".to_owned())
                };
                identities
                    .iter()
                    .copied()
                    .chain([paths_field()])
                    .map(&mut take)
                    .collect::<Result<Vec<_>, _>>()?
            }
        };
        let paths = cells.pop().ok_or("planning roster omits its package path table")?;
        for cell in &mut cells {
            adopt_table(paths.clone(), cell)?;
        }
        cells
            .try_into()
            .map_err(|_| "planning roster omits a directory field".into())
    }

    /// The supplier, as the page reader asks it.
    fn supply(&self) -> impl FnMut(&[ExecutableItemAddress]) -> Result<Vec<ItemBytes>, String> + '_ {
        |addresses: &[ExecutableItemAddress]| (self.items)(addresses)
    }

    /// Bind the roster to its source without reading any list.
    pub(super) fn check_source(&self) -> Result<(), NamespacePlanningError> {
        let [source] = self
            .fields([field(b"source")])
            .map_err(NamespacePlanningError::Admission)?;
        let owner = String::restore(source).map_err(NamespacePlanningError::Projection)?;
        if owner.is_empty() || owner != self.source {
            return Err(NamespacePlanningError::Owner(
                "planning roster belongs to another namespace".into(),
            ));
        }
        Ok(())
    }

    /// Read only the scope directory, after binding the roster to its source.
    pub(super) fn scope_directory(&self) -> Result<&ScopeDirectory, NamespacePlanningError> {
        self.scopes
            .get_or_init(|| {
                let projection = NamespacePlanningError::Projection;
                self.check_source()?;
                let [scopes, slots] = self
                    .fields([field(b"scopes"), field(b"slots_")])
                    .map_err(NamespacePlanningError::Admission)?;
                let scopes = PagedList::positional(OPTIONAL_BINARY_PAGES, scopes).map_err(projection)?;
                let slots = PagedList::positional(SLOT_PAGES, slots).map_err(projection)?;
                let lists = super::super::paged_list::read_all(&[&scopes, &slots], &self.pages, &mut self.supply())
                    .map_err(projection)?;
                let [scopes, slots] = <[Vec<Cell>; 2]>::try_from(lists)
                    .map_err(|_| projection("planning roster lost its scope directory".into()))?;
                read_scope_directory(Cell::List(scopes), Cell::List(slots)).map_err(projection)
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Read the rest of the directory once, without any item or page.
    pub(super) fn entries(&self) -> Result<&RosterEntries, String> {
        self.entries
            .get_or_init(|| {
                let [bindings, shell, bodies, callables, defaults, extensions, items] = self.fields([
                    field(b"bindng"),
                    field(b"bodyir"),
                    field(b"bodyix"),
                    field(b"callix"),
                    field(b"deflts"),
                    field(b"extnix"),
                    field(b"items_"),
                ])?;
                let Cell::Record(shell) = shell else {
                    return Err("expected checked executable BodyIrModule".into());
                };
                let Cell::Record(defaults) = defaults else {
                    return Err("planning roster has no default directory".into());
                };
                let [owners] = read_fields(defaults, [OWNERS])?;
                Ok(RosterEntries {
                    shell,
                    bindings: BindingLists::read(bindings)?,
                    items: ItemLists::read(items)?,
                    bodies: PagedList::keyed(KEY_PAGES, lookup_key, bodies)?,
                    callables: PagedList::keyed(KEY_PAGES, lookup_key, callables)?,
                    extensions: PagedList::keyed(KEY_PAGES, lookup_key, extensions)?,
                    defaults: PagedList::keyed(OWNER_PAGES, owner_key, owners)?,
                })
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Find the first position a lookup names for `key`, and whether the key repeats, reading one page per level.
    pub(super) fn find(&self, lookup: Lookup, key: &[u8]) -> Result<Option<(usize, bool)>, String> {
        let entries = self.entries()?;
        let list = match lookup {
            Lookup::Bodies => &entries.bodies,
            Lookup::Callables => &entries.callables,
            Lookup::Extensions => &entries.extensions,
        };
        list.find(key, &self.pages, &mut self.supply())?
            .map(|(_, entry)| lookup_position(entry))
            .transpose()
    }

    /// The number of one kind's items.
    pub(super) fn count(&self, kind: u64) -> Result<usize, String> {
        Ok(self.entries()?.items.count(kind))
    }

    /// The address of the item at `position` of one kind, reading its page when the directory does not hold it.
    pub(super) fn address(&self, kind: u64, position: usize) -> Result<ExecutableItemAddress, String> {
        let entries = self.entries()?;
        let list = entries
            .items
            .list(kind)
            .ok_or("planning roster omits a declaration item")?;
        if position >= list.len() {
            return Err("planning roster omits a declaration item".into());
        }
        let [digest] = <[Cell; 1]>::try_from(resolve(&[(list, position)], &self.pages, &mut self.supply())?)
            .map_err(|_| "planning roster omits a declaration item")?;
        item_address(kind, digest)
    }

    /// Every item's address, in directory order, and the module shell with its binding rows back in their list,
    /// reading each level of all their pages in one demand.
    pub(super) fn all_items(&self) -> Result<(Vec<ExecutableItemAddress>, Vec<(u64, Cell)>), String> {
        let entries = self.entries()?;
        let (addresses, bindings) =
            entries
                .items
                .all_with(&entries.bindings.lists(), &self.pages, &mut self.supply())?;
        let mut shell = entries.shell.clone();
        BindingLists::fill(&mut shell, bindings)?;
        Ok((addresses, shell))
    }

    /// The row of the decorated binding whose wrapper is the body at `frame`, if one is, reading one page of each of
    /// its lists per level when the directory does not hold them whole.
    pub(super) fn binding_at(
        &self,
        frame: usize,
    ) -> Result<Option<super::super::super::executable::decorated::DecoratedBindingRow>, String> {
        self.entries()?
            .bindings
            .at_frame(frame, &self.pages, &mut self.supply())
    }

    /// Fetch items through the supplier, in the order named, in one demand.
    pub(super) fn fetch(&self, addresses: &[&ExecutableItemAddress]) -> Result<Vec<ItemBytes>, String> {
        if addresses.is_empty() {
            return Ok(Vec::new());
        }
        let owned: Vec<_> = addresses.iter().map(|address| (*address).clone()).collect();
        let supplied = (self.items)(&owned)?;
        if supplied.len() != owned.len() {
            return Err("planning roster items do not match their directory".into());
        }
        Ok(supplied)
    }

    /// Open one item of `kind` as its declaration cell.
    pub(super) fn open_item(&self, kind: u64, address: &ExecutableItemAddress) -> Result<Cell, String> {
        let [bytes] = <[ItemBytes; 1]>::try_from(self.fetch(&[address])?)
            .map_err(|_| "planning roster item is missing".to_owned())?;
        open_item(kind, &bytes, &self.source)
    }

    /// The source module the roster belongs to.
    pub(super) fn source(&self) -> &str {
        &self.source
    }

    /// Restore the whole compact module from its directory and all its declaration items, in one demand.
    pub(super) fn module(&self) -> Result<BodyIrModule, String> {
        let (addresses, mut shell) = self.all_items()?;
        let declarations: Vec<_> = addresses
            .iter()
            .filter(|address| kind_field(&address.kind).is_ok())
            .collect();
        let supplied = self.fetch(&declarations)?;
        fill_items(&mut shell, &declarations, supplied, &self.source)?;
        restore_executable_module_value(Cell::Record(shell)).map_err(String::from)
    }

    /// The default owners and parameters, in canonical order.
    pub(super) fn default_parameters(&self) -> Result<&[(String, usize)], String> {
        self.defaults
            .get_or_init(|| {
                let owners = self.entries()?.defaults.all(&self.pages, &mut self.supply())?;
                validate_defaults(
                    owners
                        .into_iter()
                        .map(<(String, usize)>::restore)
                        .collect::<Result<_, _>>()?,
                )
            })
            .as_deref()
            .map_err(Clone::clone)
    }

    /// Restore one default computation without opening another item.
    pub(super) fn default_computation(&self, index: usize) -> Result<DefaultComputation, String> {
        let address = self
            .address(DEFAULTS, index)
            .map_err(|_| "planning roster omits a default computation")?;
        DefaultComputation::restore(self.open_item(DEFAULTS, &address)?)
    }
}

/// Check the default directory is ordered and names each owner once per parameter.
fn validate_defaults(keys: Vec<(String, usize)>) -> Result<Vec<(String, usize)>, String> {
    if keys.iter().any(|(owner, _)| owner.is_empty()) || keys.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err("invalid default parameter directory".into());
    }
    Ok(keys)
}

/// Read the exact scope attachments of a roster.
fn read_scope_directory(scopes: Cell, slots: Cell) -> Result<ScopeDirectory, String> {
    let Cell::List(digests) = scopes else {
        return Err("planning roster has no scope digests".into());
    };
    let scopes = digests
        .into_iter()
        .map(|digest| match digest {
            Cell::None => Ok(None),
            Cell::Some(value) => match *value {
                Cell::Binary(digest) if digest.len() == 32 => Ok(Some(hex::encode(digest))),
                _ => Err("invalid planning scope digest"),
            },
            _ => Err("invalid planning scope digest"),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let slots = Vec::<usize>::restore(slots)?;
    validate_scope_slots(&scopes, &slots)?;
    Ok((scopes, slots))
}

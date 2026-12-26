//! A checked module's executable namespace: a directory, and one separately written item per declaration.
//!
//! The directory holds the module with its declaration lists emptied, its scope directory, and the SHA-256 of each
//! item, one paged list per declaration kind. Each item holds one declaration and its source module, and is written
//! and admitted on its own allowance, so the allowance of one stored write bounds one declaration, never a module. The
//! directory's lists are paged the same way, so it bounds one page of them, never a module either.

use super::super::{
    Cell, CheckedNamespaceError, Project, read_fields, restore_executable_module_value, to_atom, to_cell,
};
use super::field;
use super::paged_list::{
    BINARY_PAGES, OPTIONAL_TEXT_PAGES, PAGE_KINDS, PageCache, PageSupply, PageWriter, PagedList, SLOT_PAGES, resolve,
};
use super::valid_scope_digest;
use incan_semantics_core::CompilerNodeId;
use incan_semantics_core::body_ir::{Body, BodyIrModule, SharedIdentities};
use incan_semantics_core::executable_representation::visit_executable_namespace_scopes;
use internal_models::{NamespaceAtom, PreparedWireReader};
use internal_models_native::GRAPH_OPERATION_ELEMENTS;
use internal_models_native::namespace_rows::{
    checked_projection_fields, decode_prepared_checked_item, encode_prepared_checked_item,
    encode_prepared_checked_projection,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};

use super::super::executable::decorated::{DecoratedBindingRow, RebuiltBinding};
use super::super::package_tables::{AdoptedTables, PackagePathNames, adopt_table, paths_field, value_table};
use super::decorated_lists::{BindingLists, StaticEntry};

static NAMESPACE_WIRE: LazyLock<Result<PreparedWireReader, String>> =
    LazyLock::new(internal_models::prepare_executable_namespace_reader);

/// The root of each item kind, in [`ITEM_KINDS`] order, then the root of a roster's default items and of each kind of
/// list page. Every item is a bare value read under the namespace reader's dictionary, which holds each root.
static ITEM_ROOTS: LazyLock<Result<Vec<Vec<u8>>, String>> = LazyLock::new(|| {
    ITEM_KINDS
        .iter()
        .map(|(kind, _)| *kind)
        .chain([DEFAULTS])
        .chain(PAGE_KINDS)
        .map(|kind| internal_models::executable_item_root(&kind_bytes(kind)))
        .collect()
});

const NAMESPACE_FIELDS: [u64; 8] = [
    field(b"bindng"),
    field(b"bodyir"),
    field(b"form__"),
    field(b"items_"),
    field(b"paths_"),
    field(b"scopes"),
    field(b"slots_"),
    field(b"source"),
];
/// Where the directory's package path table sits in [`NAMESPACE_FIELDS`].
const DIRECTORY_PATHS: usize = 4;
const ITEM_SOURCE: u64 = field(b"source");
/// A planning roster's default computations are items of their own kind, outside the module's lists.
pub(super) const DEFAULTS: u64 = field(b"values");

// The module fields the directory reads itself; the declaration lists are items.
const MODULE_ID: u64 = 0xbf1dfac8e8f0;
pub(super) const DECORATED_BINDINGS: u64 = 0x68a753a71d25;
pub(super) const APPLICATIONS: u64 = 0xdb84b9cb4eda;
const STATICS: u64 = 0x9695e49e53d4;
pub(super) const BODIES: u64 = 0x29a71163aa38;

/// The module lists stored as one item per entry, by the list's field identity, with the word a diagnostic uses.
const ITEM_KINDS: [(u64, &str); 13] = [
    (APPLICATIONS, "decorator application"),
    (0xaddd2957ee60, "constant"),
    (0xf7f87b004a47, "type alias"),
    (0x7611a34dd065, "enum"),
    (0x50af4d6d0e2d, "Loaf callable"),
    (0x1aa2c68f9640, "native union"),
    (STATICS, "static"),
    (0x3a2f9fd2cf05, "nominal declaration"),
    (0x1483250a9cca, "fieldless enum"),
    (0x255b9de843c8, "value enum"),
    (0x8a47a875cd2e, "trait"),
    (0xfaa7a4a577c9, "trait implementation"),
    (BODIES, "function"),
];

/// One entry of a namespace directory: the module list its item belongs to and the SHA-256 of the item's bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutableItemAddress {
    /// The six-byte field identity of the module list, as the directory stores it.
    pub kind: Vec<u8>,
    /// The lowercase hexadecimal SHA-256 of the item's complete bytes.
    pub digest: String,
}

/// A namespace's directory and the bytes of its items, in directory order.
pub struct EncodedExecutableNamespace {
    pub directory: Vec<u8>,
    pub items: Vec<Vec<u8>>,
    /// Every package path the directory and its items name, with the identity each was written for: what a read of the
    /// whole namespace adopts, so a body kept decoded is lent again only while they resolve the same.
    pub tables: AdoptedTables,
}

/// What one selected read needs from the snapshot: its items in order, and its owner's scope when it has one.
pub struct ExecutableItemDemand<'a> {
    pub items: Vec<&'a ExecutableItemAddress>,
    pub scope: Option<&'a str>,
}

/// The bytes of one admitted item, shared with the reader's cache rather than copied per read.
pub type ItemBytes = Arc<[u8]>;

/// The authenticated bytes of a demand's items, in its order, and the scope it named.
pub struct ExecutableItemSupply {
    pub items: Vec<ItemBytes>,
    pub scope: Option<SharedIdentities>,
}

/// The six bytes that name a module list on the wire.
pub(super) fn kind_bytes(kind: u64) -> Vec<u8> {
    kind.to_be_bytes()[2..].to_vec()
}

/// The namespace reader, whose dictionary every item is read under.
fn namespace_wire() -> Result<&'static PreparedWireReader, String> {
    NAMESPACE_WIRE.as_ref().map_err(Clone::clone)
}

/// The root of one item kind.
fn item_root(kind: u64) -> Result<&'static [u8], String> {
    let roots = ITEM_ROOTS.as_ref().map_err(Clone::clone)?;
    ITEM_KINDS
        .iter()
        .map(|(candidate, _)| *candidate)
        .chain([DEFAULTS])
        .chain(PAGE_KINDS)
        .position(|candidate| candidate == kind)
        .map(|position| roots[position].as_slice())
        .ok_or_else(|| "executable namespace names an unknown item kind".into())
}

/// Admit one item on its own allowance and return its declaration, refusing an item of another source module.
pub(super) fn open_item(kind: u64, bytes: &[u8], source: &str) -> Result<Cell, String> {
    let atom = decode_prepared_checked_item(namespace_wire()?, item_root(kind)?, bytes)?;
    let Cell::Record(fields) = to_cell(atom)? else {
        return Err("expected checked executable item".into());
    };
    let [mut declaration, owner, paths] = read_fields(fields, [kind, ITEM_SOURCE, paths_field()])?;
    if String::restore(owner)? != source {
        return Err("executable item belongs to another source module".into());
    }
    adopt_table(paths, &mut declaration)?;
    Ok(declaration)
}

/// Encode one body as the module's body item, the form in which both its namespace directory and an owner row name it.
pub(super) fn encode_body_item(source: &str, body: Cell) -> Result<Vec<u8>, String> {
    encode_item(BODIES, body, source)
}

/// The address an owner row names its body item by.
pub(super) fn body_item_address(digest: [u8; 32]) -> ExecutableItemAddress {
    ExecutableItemAddress {
        kind: kind_bytes(BODIES),
        digest: hex::encode(digest),
    }
}

/// Admit one body item of the module on its own allowance.
pub(super) fn open_body_item(bytes: &[u8], source: &str) -> Result<Body, String> {
    Body::restore(open_item(BODIES, bytes, source)?)
}

/// Refuse a directory written in another stored form, with the reason the trace shows.
fn check_form(form: Cell) -> Result<(), String> {
    let form = u64::restore(form)?;
    let current = u64::from(super::super::super::CheckedNamespaceInterface::SCHEMA);
    if form != current {
        return Err(format!(
            "executable namespace is stale: it was written in stored form {form} and this compiler reads form \
             {current}, so the module is compiled again"
        ));
    }
    Ok(())
}

/// A directory's item digests: one paged list per declaration kind that has items, in [`ITEM_KINDS`] order, then a
/// roster's default computations.
pub(super) struct ItemLists(Vec<(u64, PagedList)>);

/// The kinds a directory may list items of, in the order it lists them.
fn listed_kinds() -> impl Iterator<Item = u64> {
    ITEM_KINDS.iter().map(|(kind, _)| *kind).chain([DEFAULTS])
}

impl ItemLists {
    /// Write each kind's digests as one paged list; a kind without items has no list.
    pub(super) fn write(lists: Vec<(u64, Vec<Cell>)>, pages: &mut PageWriter<'_>) -> Result<Cell, String> {
        lists
            .into_iter()
            .filter(|(_, digests)| !digests.is_empty())
            .map(|(kind, digests)| {
                Ok(Cell::Tuple(vec![
                    Cell::Binary(kind_bytes(kind)),
                    pages.positional(BINARY_PAGES, digests)?,
                ]))
            })
            .collect::<Result<_, String>>()
            .map(Cell::List)
    }

    /// Read the lists' top pages, refusing an unknown, repeated or misordered kind.
    pub(super) fn read(items: Cell) -> Result<Self, String> {
        let Cell::List(entries) = items else {
            return Err("executable namespace requires an item directory".into());
        };
        let mut lists: Vec<(u64, PagedList)> = Vec::new();
        let mut order = listed_kinds();
        for entry in entries {
            let Cell::Tuple(parts) = entry else {
                return Err("executable namespace has an invalid item list".into());
            };
            let Ok([Cell::Binary(kind), page]) = <[Cell; 2]>::try_from(parts) else {
                return Err("executable namespace has an invalid item list".into());
            };
            let kind = kind_field_identity(&kind)?;
            if !order.any(|listed| listed == kind) {
                return Err("executable namespace has an unknown or misordered item kind".into());
            }
            let list = PagedList::positional(BINARY_PAGES, page)?;
            if list.len() == 0 {
                return Err("executable namespace lists an empty item kind".into());
            }
            lists.push((kind, list));
        }
        Ok(Self(lists))
    }

    /// The list of one kind's items; a kind without items has an empty list.
    pub(super) fn list(&self, kind: u64) -> Option<&PagedList> {
        self.0.iter().find(|(listed, _)| *listed == kind).map(|(_, list)| list)
    }

    /// The number of one kind's items.
    pub(super) fn count(&self, kind: u64) -> usize {
        self.list(kind).map_or(0, PagedList::len)
    }

    /// Whether the directory lists no item.
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Every item's address in directory order, fetching each level of pages of all kinds in one demand.
    pub(super) fn all<E: From<CheckedNamespaceError>>(
        &self,
        cache: &PageCache,
        supply: &mut PageSupply<'_, E>,
    ) -> Result<Vec<ExecutableItemAddress>, E> {
        Ok(self.all_with(&[], cache, supply)?.0)
    }

    /// Every item's address and every entry of the `other` lists, fetching each level of all their pages in one
    /// demand.
    pub(super) fn all_with<E: From<CheckedNamespaceError>, const N: usize>(
        &self,
        other: &[&PagedList; N],
        cache: &PageCache,
        supply: &mut PageSupply<'_, E>,
    ) -> Result<(Vec<ExecutableItemAddress>, [Vec<Cell>; N]), E> {
        let lists: Vec<&PagedList> = self
            .0
            .iter()
            .map(|(_, list)| list)
            .chain(other.iter().copied())
            .collect();
        let mut entries = super::paged_list::read_all(&lists, cache, supply)?;
        let rest: [Vec<Cell>; N] = entries
            .split_off(self.0.len())
            .try_into()
            .map_err(|_| CheckedNamespaceError::Invalid("a directory read lost a list".into()))?;
        let mut addresses = Vec::new();
        for ((kind, _), digests) in self.0.iter().zip(entries) {
            for digest in digests {
                addresses.push(item_address(*kind, digest).map_err(CheckedNamespaceError::Invalid)?);
            }
        }
        Ok((addresses, rest))
    }
}

/// The address of one item from its list entry.
pub(super) fn item_address(kind: u64, digest: Cell) -> Result<ExecutableItemAddress, String> {
    match digest {
        Cell::Binary(digest) if digest.len() == 32 => Ok(ExecutableItemAddress {
            kind: kind_bytes(kind),
            digest: hex::encode(digest),
        }),
        _ => Err("executable namespace has an invalid item reference".into()),
    }
}

/// Read a paged list of scope digests written as hexadecimal text.
fn read_text_scopes(scopes: Vec<Cell>) -> Result<Vec<Option<String>>, String> {
    scopes.into_iter().map(Option::<String>::restore).collect()
}

/// Read a paged list of scope slots.
fn read_slots(slots: Vec<Cell>) -> Result<Vec<usize>, String> {
    slots.into_iter().map(usize::restore).collect()
}

/// The module field a six-byte kind names.
pub(super) fn kind_field(kind: &[u8]) -> Result<u64, String> {
    let kind = kind_field_identity(kind)?;
    ITEM_KINDS
        .iter()
        .any(|(candidate, _)| *candidate == kind)
        .then_some(kind)
        .ok_or_else(|| "executable namespace names an unknown item kind".into())
}

/// Name the declaration whose item is over the allowance of one stored write, and where it is.
pub(super) fn item_refusal(
    module: &BodyIrModule,
    source: &str,
    kind: u64,
    word: &str,
    position: usize,
    error: &str,
) -> String {
    let declaration = match module.bodies.get(position).filter(|_| kind == BODIES) {
        Some(body) => format!(
            "function `{}` at byte {} of module `{source}`",
            body.name, body.span.start
        ),
        None => format!("{word} {position} of module `{source}`"),
    };
    unstored(&declaration, "declaration", &error)
}

/// Why `what` was not written as one stored `allowance`, from the codec's error: over the allowance only when the codec
/// met a limit. Any other error means a value of `what` does not have the shape the stored record declares for it.
pub(super) fn unstored(what: &str, allowance: &str, error: &str) -> String {
    if error.starts_with(LIMIT_EXCEEDED) {
        format!("{what} is larger than one stored {allowance} admits: {error}")
    } else {
        format!(
            "{what} cannot be stored: a value it holds does not have the shape its stored {allowance} declares: {error}"
        )
    }
}

/// How the codec begins the error of a write over its allowance.
const LIMIT_EXCEEDED: &str = "Crumb request limit exceeded";

/// Validate first-use order and cardinality without materializing or opening any scope.
pub(super) fn validate_scope_slots(scopes: &[Option<String>], slots: &[usize]) -> Result<(), String> {
    let mut used = 0;
    for &slot in slots {
        if slot >= scopes.len() || slot > used {
            return Err("executable namespace names an invalid nominal scope slot".into());
        }
        if slot == used {
            used += 1;
        }
    }
    let unique: BTreeSet<_> = scopes.iter().collect();
    if used != scopes.len()
        || unique.len() != scopes.len()
        || unique.into_iter().flatten().any(|digest| !valid_scope_digest(digest))
    {
        return Err("executable namespace has an invalid nominal scope directory".into());
    }
    Ok(())
}

/// Write the namespace as its directory and one item per declaration, each scope published once for the namespace.
/// With `names`, the directory and each item carry the package path table of the declarations they name.
pub fn encode_graph_executable_namespace(
    source: &str,
    module: &mut BodyIrModule,
    scopes: &[Option<String>],
    slots: &[usize],
    names: Option<&PackagePathNames<'_>>,
) -> Result<EncodedExecutableNamespace, CheckedNamespaceError> {
    validate_scope_slots(scopes, slots).map_err(CheckedNamespaceError::Invalid)?;
    let empty = SharedIdentities::default();
    let mut original = Vec::with_capacity(slots.len());
    visit_executable_namespace_scopes(module, |scope| {
        original.push(std::mem::replace(scope, Arc::clone(&empty)));
    });
    let valid = !source.is_empty()
        && original.len() == slots.len()
        && original
            .iter()
            .zip(slots)
            .all(|(scope, slot)| scopes[*slot].is_some() != scope.is_empty());
    let mut refusal = None;
    let encoded = valid.then(|| {
        let module_ref = &*module;
        PackagePathNames::write_named(
            names,
            || match super::super::executable_module_value(module_ref) {
                Ok(body) => body,
                Err(error) => {
                    refusal = Some(error);
                    Cell::None
                }
            },
            |body| encode_directory(source, module_ref, body, scopes, slots),
        )
    });
    let mut original = original.into_iter();
    visit_executable_namespace_scopes(module, |scope| {
        if let Some(saved) = original.next() {
            *scope = saved;
        }
    });
    if let Some(error) = refusal {
        return Err(error);
    }
    let (encoded, tables) = encoded.ok_or_else(|| {
        CheckedNamespaceError::Invalid("executable namespace scope directory does not cover its exact owners".into())
    })??;
    Ok(EncodedExecutableNamespace { tables, ..encoded? })
}

/// Split a projected module into its items and write its directory, inside the projection's naming scope.
fn encode_directory(
    source: &str,
    module: &BodyIrModule,
    body: Cell,
    scopes: &[Option<String>],
    slots: &[usize],
) -> Result<EncodedExecutableNamespace, CheckedNamespaceError> {
    let Cell::Record(mut shell) = body else {
        return Err(CheckedNamespaceError::Invalid(
            "expected checked executable BodyIrModule".into(),
        ));
    };
    let (lists, mut items) = split_items(&mut shell, source, |kind, word, position, error| {
        item_refusal(module, source, kind, word, position, error)
    })?;
    let declarations = items.len();
    let mut pages = PageWriter::new(source, &mut items);
    let invalid = CheckedNamespaceError::Invalid;
    let bindings = BindingLists::write(&mut shell, &mut pages).map_err(invalid)?;
    let mut values = vec![
        bindings,
        Cell::Record(shell),
        u64::from(super::super::super::CheckedNamespaceInterface::SCHEMA).project(),
        ItemLists::write(lists, &mut pages).map_err(invalid)?,
        pages
            .positional(OPTIONAL_TEXT_PAGES, scopes.iter().map(Project::project).collect())
            .map_err(invalid)?,
        pages
            .positional(SLOT_PAGES, slots.iter().map(Project::project).collect())
            .map_err(invalid)?,
        Cell::Text(source.to_owned()),
    ];
    // The directory's own table covers what is left of the module and its binding rows.
    let mut named = Cell::List(values.drain(..2).collect());
    let paths = value_table(&mut named).map_err(invalid)?;
    let Cell::List(named) = named else {
        return Err(invalid("the directory lost its module".into()));
    };
    values.splice(0..0, named);
    values.insert(DIRECTORY_PATHS, paths);
    let wire = NAMESPACE_WIRE
        .as_ref()
        .map_err(|error| CheckedNamespaceError::Codec(error.clone()))?;
    let directory = encode_prepared_checked_projection(
        wire,
        &to_atom(Cell::Record(NAMESPACE_FIELDS.into_iter().zip(values).collect())),
    )
    .map_err(|error| {
        CheckedNamespaceError::Invalid(format!(
            "the directory of module `{source}`, with {declarations} declarations, is larger than the {} elements \
             of one stored write: {error}",
            GRAPH_OPERATION_ELEMENTS,
        ))
    })?;
    Ok(EncodedExecutableNamespace {
        directory,
        items,
        tables: AdoptedTables::written(Vec::new()),
    })
}

/// Encode one declaration as an item of `kind`, with its source module and the package path table of the declarations
/// it names.
pub(super) fn encode_item(kind: u64, mut declaration: Cell, source: &str) -> Result<Vec<u8>, String> {
    let paths = value_table(&mut declaration)?;
    let item = Cell::Record(vec![
        (kind, declaration),
        (ITEM_SOURCE, Cell::Text(source.to_owned())),
        (paths_field(), paths),
    ]);
    encode_prepared_checked_item(namespace_wire()?, item_root(kind)?, &to_atom(item))
}

/// Move each declaration list of a module record into one item per entry, leaving the lists in `shell` empty.
///
/// Returns each kind's item digests, in [`ITEM_KINDS`] order, and the items' bytes in the same order. `refusal` names
/// a declaration over the allowance of one stored write from its kind, word, position and the codec's error.
pub(super) fn split_items(
    shell: &mut [(u64, Cell)],
    source: &str,
    refusal: impl Fn(u64, &str, usize, &str) -> String,
) -> Result<(Vec<(u64, Vec<Cell>)>, Vec<Vec<u8>>), CheckedNamespaceError> {
    let mut lists = Vec::with_capacity(ITEM_KINDS.len());
    let mut items = Vec::new();
    for (kind, word) in ITEM_KINDS {
        let list = shell
            .iter_mut()
            .find(|(identity, _)| *identity == kind)
            .ok_or_else(|| CheckedNamespaceError::Invalid("checked module omits a declaration list".into()))?;
        let Cell::List(declarations) = std::mem::replace(&mut list.1, Cell::List(Vec::new())) else {
            return Err(CheckedNamespaceError::Invalid(
                "expected a checked declaration list".into(),
            ));
        };
        let mut digests = Vec::with_capacity(declarations.len());
        for (position, declaration) in declarations.into_iter().enumerate() {
            let bytes = encode_item(kind, declaration, source)
                .map_err(|error| CheckedNamespaceError::Invalid(refusal(kind, word, position, &error)))?;
            digests.push(item_digest(&bytes));
            items.push(bytes);
        }
        lists.push((kind, digests));
    }
    Ok((lists, items))
}

/// The list entry naming an item: the SHA-256 of its bytes.
pub(super) fn item_digest(bytes: &[u8]) -> Cell {
    Cell::Binary(Sha256::digest(bytes).to_vec())
}

/// Put each admitted item of a module list back into that list in `shell`, in the order supplied.
pub(super) fn fill_items(
    shell: &mut [(u64, Cell)],
    addresses: &[&ExecutableItemAddress],
    supplied: Vec<ItemBytes>,
    source: &str,
) -> Result<(), String> {
    if supplied.len() != addresses.len() {
        return Err("checked items do not match their directory".into());
    }
    for (address, bytes) in addresses.iter().zip(supplied) {
        let kind = kind_field(&address.kind)?;
        let declaration = open_item(kind, &bytes, source)?;
        match shell.iter_mut().find(|(identity, _)| *identity == kind) {
            Some((_, Cell::List(list))) => list.push(declaration),
            _ => return Err("checked module omits a declaration list".into()),
        }
    }
    Ok(())
}

/// Restore a namespace from its directory and its items, then install each owner's independently admitted scope.
///
/// `items` returns the bytes of the named items or list pages in their order, each already authenticated under its
/// digest. A directory whose lists it holds whole asks once, for the items; one with pages first asks for each level
/// of them. The resolvers' errors are the caller's own; a namespace that does not restore converts into it.
pub fn restore_graph_executable_namespace<E: From<CheckedNamespaceError>>(
    value: NamespaceAtom,
    expected_source: &str,
    mut items: impl FnMut(&[ExecutableItemAddress]) -> Result<Vec<ItemBytes>, E>,
    mut resolve: impl FnMut(&str) -> Result<SharedIdentities, E>,
) -> Result<BodyIrModule, E> {
    let directory = NamespaceDirectory::read(value, expected_source).map_err(CheckedNamespaceError::Invalid)?;
    let cache = PageCache::new(&directory.source);
    let [rows, frames, storage] = directory.bindings.lists();
    let (addresses, [scopes, slots, rows, frames, storage]) = directory.items.all_with(
        &[&directory.scopes, &directory.slots, rows, frames, storage],
        &cache,
        &mut items,
    )?;
    let invalid = CheckedNamespaceError::Invalid;
    let scopes = read_text_scopes(scopes).map_err(invalid)?;
    let slots = read_slots(slots).map_err(invalid)?;
    validate_scope_slots(&scopes, &slots).map_err(invalid)?;
    let supplied = if addresses.is_empty() {
        Vec::new()
    } else {
        items(&addresses)?
    };
    let mut module = directory.restore(&addresses, supplied, [rows, frames, storage], slots.len())?;
    let maps = scopes
        .into_iter()
        .map(|scope| match scope {
            Some(digest) => resolve(&digest),
            None => Ok(SharedIdentities::default()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut position = 0;
    visit_executable_namespace_scopes(&mut module, |scope| {
        *scope = Arc::clone(&maps[slots[position]]);
        position += 1;
    });
    Ok(module)
}

/// A namespace directory read without any of its items or pages.
struct NamespaceDirectory {
    bindings: BindingLists,
    shell: Vec<(u64, Cell)>,
    items: ItemLists,
    scopes: PagedList,
    slots: PagedList,
    source: String,
}

impl NamespaceDirectory {
    /// Read and check a directory's form, source module and scope directory.
    fn read(value: NamespaceAtom, expected_source: &str) -> Result<Self, String> {
        let Cell::Record(fields) = to_cell(value)? else {
            return Err("expected checked executable namespace".into());
        };
        Self::from_fields(read_fields(fields, NAMESPACE_FIELDS)?, expected_source)
    }

    /// Check the eight directory fields in [`NAMESPACE_FIELDS`] order and adopt its package path table. A scope
    /// directory held whole is checked here; a paged one is checked by a whole restore, and a selected read checks the
    /// slot it reads.
    fn from_fields(
        [bindings, shell, form, items, paths, scopes, slots, source]: [Cell; 8],
        expected: &str,
    ) -> Result<Self, String> {
        check_form(form)?;
        let mut named = Cell::List(vec![bindings, shell]);
        adopt_table(paths, &mut named)?;
        let Cell::List(named) = named else {
            return Err("the directory lost its module".into());
        };
        let Ok([bindings, shell]) = <[Cell; 2]>::try_from(named) else {
            return Err("the directory lost its module".into());
        };
        let source = String::restore(source)?;
        if source.is_empty() || source != expected {
            return Err("executable namespace belongs to another source module".into());
        }
        let Cell::Record(shell) = shell else {
            return Err("expected checked executable BodyIrModule".into());
        };
        let scopes = PagedList::positional(OPTIONAL_TEXT_PAGES, scopes)?;
        let slots = PagedList::positional(SLOT_PAGES, slots)?;
        if let (Some(scopes), Some(slots)) = (scopes.whole(), slots.whole()) {
            validate_scope_slots(&read_text_scopes(scopes.to_vec())?, &read_slots(slots.to_vec())?)?;
        }
        Ok(Self {
            bindings: BindingLists::read(bindings)?,
            shell,
            items: ItemLists::read(items)?,
            scopes,
            slots,
            source,
        })
    }

    /// Put each admitted item and the binding rows back in their module lists and restore the whole module, before
    /// any scope is resolved.
    fn restore(
        self,
        addresses: &[ExecutableItemAddress],
        supplied: Vec<ItemBytes>,
        bindings: [Vec<Cell>; 3],
        owners_expected: usize,
    ) -> Result<BodyIrModule, CheckedNamespaceError> {
        let invalid = CheckedNamespaceError::Invalid;
        let mut shell = self.shell;
        let addresses: Vec<_> = addresses.iter().collect();
        fill_items(&mut shell, &addresses, supplied, &self.source).map_err(invalid)?;
        BindingLists::fill(&mut shell, bindings).map_err(invalid)?;
        let mut module = restore_executable_module_value(Cell::Record(shell))?;
        let mut owners = 0;
        let mut has_inline_scope = false;
        visit_executable_namespace_scopes(&mut module, |scope| {
            owners += 1;
            has_inline_scope |= !scope.is_empty();
        });
        if owners != owners_expected || has_inline_scope {
            return Err(invalid("executable namespace has conflicting scope ownership".into()));
        }
        Ok(module)
    }
}

/// Select the computed static range in the existing graph order. Decorator initializers
/// follow this range, while ordinary scopes and model defaults precede it.
pub fn static_initializer_scope_range(
    module: &BodyIrModule,
    scope_count: usize,
) -> Result<std::ops::Range<usize>, String> {
    use incan_semantics_core::body_ir::StaticInitializer;
    let computed_statics = module
        .static_declarations
        .iter()
        .filter(|declaration| matches!(declaration.initial, StaticInitializer::Computed(_)))
        .count();
    let decorator_initializers = module
        .decorated_bindings
        .iter()
        .filter(|binding| binding.initializer.is_some())
        .count();
    let end = scope_count
        .checked_sub(decorator_initializers)
        .ok_or("missing decorator scope owners")?;
    let start = end
        .checked_sub(computed_statics)
        .filter(|start| *start >= module.bodies.len())
        .ok_or("missing static initializer scope owners")?;
    Ok(start..end)
}

/// One selected namespace's directory: it reads a demanded body's items and scope together, and nothing else.
///
/// A list the directory holds whole needs no fetch. A paged list fetches the page under a read once, through the
/// same demand as items, and keeps it decoded for every later read.
pub struct GraphExecutableBodyRows {
    source: String,
    bodies: PagedList,
    statics: PagedList,
    applications: PagedList,
    bindings: BindingLists,
    scopes: PagedList,
    slots: PagedList,
    pages: PageCache,
}

/// What a selected read asks the snapshot for.
type ItemFetch<'f> = dyn FnMut(ExecutableItemDemand<'_>) -> Result<ExecutableItemSupply, String> + 'f;

impl GraphExecutableBodyRows {
    /// Validate the directory against the source and declaration roster already admitted by the request.
    pub fn open(
        reader: &internal_models::PreparedWireReader,
        view: &internal_models::MappedView,
        source: &str,
        module: &CompilerNodeId,
        bodies: usize,
        scope_owners: usize,
    ) -> Result<Self, String> {
        let identities = NAMESPACE_FIELDS.map(kind_bytes);
        let cells = checked_projection_fields(reader, view, &identities)?
            .into_iter()
            .map(|atom| to_cell(atom).map_err(String::from))
            .collect::<Result<Vec<_>, _>>()?;
        let cells: [Cell; 8] = cells
            .try_into()
            .map_err(|_| "executable namespace omits a directory field")?;
        let directory = NamespaceDirectory::from_fields(cells, source)?;
        let mut shell = directory.shell;
        let mut take = |identity: u64| {
            shell
                .iter_mut()
                .find(|(candidate, _)| *candidate == identity)
                .map(|(_, cell)| std::mem::replace(cell, Cell::None))
                .ok_or("checked module omits a directory field")
        };
        if &CompilerNodeId::restore(take(MODULE_ID)?)? != module {
            return Err("executable namespace belongs to another source module".into());
        }
        if directory.items.count(BODIES) != bodies || directory.slots.len() != scope_owners {
            return Err("executable namespace has conflicting scope ownership".into());
        }
        let [mut applications, mut statics, mut body_items] = [(); 3].map(|()| PagedList::empty(BINARY_PAGES));
        for (kind, list) in directory.items.0 {
            match kind {
                APPLICATIONS => applications = list,
                STATICS => statics = list,
                BODIES => body_items = list,
                _ => {}
            }
        }
        Ok(Self {
            pages: PageCache::new(&directory.source),
            source: directory.source,
            bodies: body_items,
            statics,
            applications,
            bindings: directory.bindings,
            scopes: directory.scopes,
            slots: directory.slots,
        })
    }

    /// Read one checked frame, rebuilding a decorated binding's wrapper from its original, with its scope, in one
    /// demand.
    pub fn body(
        &self,
        position: usize,
        frame: &Body,
        mut fetch: impl FnMut(ExecutableItemDemand<'_>) -> Result<ExecutableItemSupply, String>,
    ) -> Result<Body, String> {
        let row = self
            .bindings
            .at_frame(position, &self.pages, &mut page_supply(&mut fetch))?;
        let mut wanted = vec![(BODIES, position)];
        if let Some(row) = &row {
            wanted.push((APPLICATIONS, row.application));
        }
        let (items, scope) = self.addresses(&wanted, Some(position), &mut fetch)?;
        let (mut supplied, scope) = self.fetch_owned(items, scope, &mut fetch)?;
        let body = self.open_body(supplied.next())?;
        let body = match row {
            Some(row) => self.rebuild_row(&row, &body, supplied.next())?.wrapper,
            None => body,
        };
        Self::restore_body_scope(body, frame, scope)
    }

    /// Restore the selected static's computed body with its admitted nominal scope, in one demand.
    pub fn static_initializer(
        &self,
        position: usize,
        frame: &Body,
        scope_position: usize,
        mut fetch: impl FnMut(ExecutableItemDemand<'_>) -> Result<ExecutableItemSupply, String>,
    ) -> Result<Body, String> {
        use incan_semantics_core::body_ir::{StaticDeclaration, StaticInitializer};

        let entry = self
            .bindings
            .at_static(position, &self.pages, &mut page_supply(&mut fetch))?;
        let body = match entry {
            StaticEntry::Decorated(row) => {
                let wanted = [(BODIES, row.frame), (APPLICATIONS, row.application)];
                let (items, scope) = self.addresses(&wanted, Some(scope_position), &mut fetch)?;
                let (mut supplied, scope) = self.fetch_owned(items, scope, &mut fetch)?;
                let original = self.open_body(supplied.next())?;
                (
                    self.rebuild_row(&row, &original, supplied.next())?.initializer()?,
                    scope,
                )
            }
            StaticEntry::Stored(stored) => {
                let (items, scope) = self.addresses(&[(STATICS, stored)], Some(scope_position), &mut fetch)?;
                let (mut supplied, scope) = self.fetch_owned(items, scope, &mut fetch)?;
                let bytes = supplied.next().ok_or("executable namespace omits a demanded item")?;
                let declaration = StaticDeclaration::restore(open_item(STATICS, &bytes, &self.source)?)?;
                let StaticInitializer::Computed(body) = declaration.initial else {
                    return Err("selected namespace storage has no computed initializer".into());
                };
                (*body, scope)
            }
        };
        let (body, scope) = body;
        Self::restore_body_scope(body, frame, scope)
    }

    /// Restore the exact decorated original through the selected declaration, whose frame holds its scope.
    pub fn decorator_original(
        &self,
        position: usize,
        frame: &Body,
        mut fetch: impl FnMut(ExecutableItemDemand<'_>) -> Result<ExecutableItemSupply, String>,
    ) -> Result<Body, String> {
        let row = self.bindings.row(position, &self.pages, &mut page_supply(&mut fetch))?;
        let (items, _) = self.addresses(&[(BODIES, row.frame)], None, &mut fetch)?;
        let supplied = fetch(ExecutableItemDemand {
            items: items.iter().collect(),
            scope: None,
        })?;
        let body = self.open_body(supplied.items.into_iter().next())?;
        Self::restore_embedded_scope(body, frame)
    }

    /// Restore the independently addressed generic decorator computation and its nominal scope.
    pub fn decorator_initializer(
        &self,
        position: usize,
        frame: &Body,
        mut fetch: impl FnMut(ExecutableItemDemand<'_>) -> Result<ExecutableItemSupply, String>,
    ) -> Result<Body, String> {
        let row = self.bindings.row(position, &self.pages, &mut page_supply(&mut fetch))?;
        if row.storage.is_some() {
            return Err("selected checked decorator has no per-instance initializer".into());
        }
        let wanted = [(BODIES, row.frame), (APPLICATIONS, row.application)];
        let (items, _) = self.addresses(&wanted, None, &mut fetch)?;
        let supplied = fetch(ExecutableItemDemand {
            items: items.iter().collect(),
            scope: None,
        })?;
        let mut supplied = supplied.items.into_iter();
        let original = self.open_body(supplied.next())?;
        let body = self.rebuild_row(&row, &original, supplied.next())?.initializer()?;
        Self::restore_embedded_scope(body, frame)
    }

    /// The list of one kind's items.
    fn list(&self, kind: u64) -> &PagedList {
        match kind {
            BODIES => &self.bodies,
            STATICS => &self.statics,
            _ => &self.applications,
        }
    }

    /// The addresses of the wanted items, and the scope digest of the owner at `scope_position`, reading any page they
    /// lie on that is not held yet; a directory that holds its lists whole fetches nothing.
    fn addresses(
        &self,
        wanted: &[(u64, usize)],
        scope_position: Option<usize>,
        fetch: &mut ItemFetch<'_>,
    ) -> Result<(Vec<ExecutableItemAddress>, Option<String>), String> {
        let mut supply = page_supply(fetch);
        for (kind, position) in wanted {
            if *position >= self.list(*kind).len() {
                return Err("executable namespace omits a selected declaration".into());
            }
        }
        let mut lists: Vec<(&PagedList, usize)> = wanted
            .iter()
            .map(|(kind, position)| (self.list(*kind), *position))
            .collect();
        if let Some(scope_position) = scope_position {
            if scope_position >= self.slots.len() {
                return Err("executable namespace omits its selected scope owner".into());
            }
            lists.push((&self.slots, scope_position));
        }
        let mut entries = resolve(&lists, &self.pages, &mut supply)?;
        let scope = match scope_position {
            Some(_) => {
                let slot = entries
                    .pop()
                    .map(usize::restore)
                    .transpose()?
                    .ok_or("executable namespace omits a slot")?;
                if slot >= self.scopes.len() {
                    return Err("executable namespace names an invalid nominal scope slot".into());
                }
                let [scope] = <[Cell; 1]>::try_from(resolve(&[(&self.scopes, slot)], &self.pages, &mut supply)?)
                    .map_err(|_| "executable namespace omits its selected scope")?;
                let scope = Option::<String>::restore(scope)?;
                if scope.as_deref().is_some_and(|digest| !valid_scope_digest(digest)) {
                    return Err("executable namespace has an invalid nominal scope directory".into());
                }
                scope
            }
            None => None,
        };
        let items = wanted
            .iter()
            .zip(entries)
            .map(|((kind, _), digest)| item_address(*kind, digest))
            .collect::<Result<_, _>>()?;
        Ok((items, scope))
    }

    /// Ask for the items and the owner's scope together, and check what comes back.
    fn fetch_owned(
        &self,
        items: Vec<ExecutableItemAddress>,
        scope: Option<String>,
        fetch: &mut ItemFetch<'_>,
    ) -> Result<(std::vec::IntoIter<ItemBytes>, Option<SharedIdentities>), String> {
        let count = items.len();
        let supplied = fetch(ExecutableItemDemand {
            items: items.iter().collect(),
            scope: scope.as_deref(),
        })?;
        if supplied.items.len() != count || supplied.scope.is_some() != scope.is_some() {
            return Err("executable item supply does not match its demand".into());
        }
        Ok((supplied.items.into_iter(), supplied.scope))
    }

    /// Admit one body item.
    fn open_body(&self, bytes: Option<ItemBytes>) -> Result<Body, String> {
        let bytes = bytes.ok_or("executable namespace omits a demanded item")?;
        Body::restore(open_item(BODIES, &bytes, &self.source)?)
    }

    /// Rebuild a binding from its original and the one stored application its row points at.
    fn rebuild_row(
        &self,
        row: &DecoratedBindingRow,
        original: &Body,
        application: Option<ItemBytes>,
    ) -> Result<RebuiltBinding, String> {
        let bytes = application.ok_or("executable namespace omits a demanded item")?;
        let stored = open_item(APPLICATIONS, &bytes, &self.source)?;
        row.rebuild(&crate::body_ir::DecoratorApplication::restore(stored)?, original)
    }

    /// The admitted planning roster retains the full nominal map on embedded frames.
    fn restore_embedded_scope(body: Body, frame: &Body) -> Result<Body, String> {
        Self::restore_body_scope(body, frame, Some(Arc::clone(&frame.named_type_identities)))
    }

    /// Check the selected owner and empty wire scope before attaching the map supplied by the admitted records.
    fn restore_body_scope(mut body: Body, frame: &Body, scope: Option<SharedIdentities>) -> Result<Body, String> {
        Self::verify_owner(&body, frame)?;
        if !body.named_type_identities.is_empty() {
            return Err("executable namespace has conflicting scope ownership".into());
        }
        if let Some(scope) = scope {
            body.named_type_identities = scope;
        }
        Ok(body)
    }

    /// Bind an opened executable to the same canonical and direct-call authority that selected its address.
    fn verify_owner(body: &Body, frame: &Body) -> Result<(), String> {
        if body.direct_call_id != frame.direct_call_id || body.canonical != frame.canonical {
            return Err(format!(
                "namespace executable omits its selected frame {}",
                frame.direct_call_id,
            ));
        }
        Ok(())
    }
}

/// The supplier of a selected read's list pages: the read's own fetch, asking for no scope.
fn page_supply<'f>(
    fetch: &'f mut ItemFetch<'_>,
) -> impl FnMut(&[ExecutableItemAddress]) -> Result<Vec<ItemBytes>, String> + 'f {
    |addresses: &[ExecutableItemAddress]| {
        Ok(fetch(ExecutableItemDemand {
            items: addresses.iter().collect(),
            scope: None,
        })?
        .items)
    }
}

/// A six-byte member identity as the number a record cell keys it by.
pub(super) fn kind_field_identity(identity: &[u8]) -> Result<u64, String> {
    let bytes: [u8; 6] = identity.try_into().map_err(|_| "member identity is not six bytes")?;
    Ok(u64::from_be_bytes([
        0, 0, bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5],
    ]))
}

/// A namespace's items by digest, as a snapshot supplies them, counting the demands made of it.
#[cfg(test)]
pub(crate) struct NamespaceItems {
    items: std::collections::HashMap<String, ItemBytes>,
    demands: std::cell::Cell<usize>,
}

#[cfg(test)]
impl NamespaceItems {
    /// Key each item of an encoded namespace by the digest its directory names it by.
    pub(crate) fn new(encoded: &EncodedExecutableNamespace) -> Self {
        let items = encoded
            .items
            .iter()
            .map(|bytes| (hex::encode(Sha256::digest(bytes)), ItemBytes::from(bytes.as_slice())))
            .collect();
        Self {
            items,
            demands: std::cell::Cell::new(0),
        }
    }

    /// Supply every named item, as a whole restore asks for them, in one demand.
    pub(crate) fn all(&self, addresses: &[ExecutableItemAddress]) -> Result<Vec<ItemBytes>, CheckedNamespaceError> {
        self.demands.set(self.demands.get() + 1);
        addresses
            .iter()
            .map(|address| self.item(address).map_err(CheckedNamespaceError::Invalid))
            .collect()
    }

    /// Supply one selected read's items and its scope from `scope`, in one demand.
    pub(crate) fn supply(
        &self,
        demand: ExecutableItemDemand<'_>,
        scope: impl FnOnce(&str) -> Result<SharedIdentities, String>,
    ) -> Result<ExecutableItemSupply, String> {
        self.demands.set(self.demands.get() + 1);
        Ok(ExecutableItemSupply {
            items: demand
                .items
                .into_iter()
                .map(|address| self.item(address))
                .collect::<Result<_, _>>()?,
            scope: demand.scope.map(scope).transpose()?,
        })
    }

    /// The demands made so far.
    pub(crate) fn demands(&self) -> usize {
        self.demands.get()
    }

    /// The stored bytes of all items.
    pub(crate) fn bytes(&self) -> usize {
        self.items.values().map(|bytes| bytes.len()).sum()
    }

    /// The stored bytes of the item at `address`; refuses an address this supply does not hold.
    fn item(&self, address: &ExecutableItemAddress) -> Result<ItemBytes, String> {
        self.items
            .get(&address.digest)
            .cloned()
            .ok_or_else(|| format!("missing executable item {}", address.digest))
    }
}

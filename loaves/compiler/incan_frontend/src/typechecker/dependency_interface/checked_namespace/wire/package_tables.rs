//! Each stored Body IR value's own package path table: the namespace directory, each item, each scope and each owner
//! frame names the package declarations it holds by rows of a table it carries itself.
//!
//! A value is projected inside a [`PackageRows`] writing scope, which numbers every package identity of the projection
//! by one row. [`NamedRows`] then names each of those rows by its path once, and while the projection is split into its
//! values, [`value_table`] gives each value the table of the rows it holds: its paths in path order, its marked spans
//! renumbered to them. A row the namer cannot name keeps its span, and is counted. Because a value's table holds only
//! paths, and its rows are numbered by them, its bytes and its digest stay the same when a library moves a declaration.
//!
//! A read opens a [`PackagePathResolver`]'s reading scope. Each value's table is resolved through the resolver, which
//! caches each path's identity for the request and is the one place that refuses a path naming no declaration or more
//! than one. Each marked span of the value becomes the span its path's declaration has now, before the value is
//! restored, so the restored identity is the one the library declares now. A read reports the paths it adopted and a
//! digest of the identities they resolved to, which a cache of decoded values compares before it serves one again.

use std::cell::{Cell as Counter, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use incan_semantics_core::emitted_symbol::{decode_package_path_bytes, encode_package_path_bytes};
use incan_semantics_core::stable_identity::package_path::PackageDeclarationPath;
use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin, encode_checked_declaration_identity};
use sha2::{Digest, Sha256};

use super::package_rows::{OpenScope, PackageRows, Scope, for_each_mark, set_row, with_scope, within};
use super::{Cell, CheckedNamespaceError, Project};
use crate::package_paths::PackagePathRefusal;

/// The six-byte member identity of a Body IR value's package path table.
pub(crate) const PATHS_FIELD: &[u8; 6] = b"paths_";

/// Names package identities by their stable paths for the tables of the values one compilation writes. Each identity is
/// named once; an identity of the compiled package itself, or one the path writer refuses, has no path, and the values
/// that hold it keep its span.
pub struct PackagePathNames<'a> {
    path: &'a dyn Fn(&CanonicalSymbolId) -> Result<PackageDeclarationPath, PackagePathRefusal>,
    own_library: Option<&'a str>,
    named: RefCell<HashMap<CanonicalSymbolId, Option<PackageDeclarationPath>>>,
    positioned: Counter<usize>,
    tables: TableCounts,
}

/// What the tables of the values written so far hold: how many values carry a table that names a path, and the bytes
/// of the paths those tables hold.
#[derive(Default)]
struct TableCounts {
    named: Counter<usize>,
    path_bytes: Counter<usize>,
}

impl TableCounts {
    /// Add `other`'s counts to these.
    fn add(&self, other: &Self) {
        self.named.set(self.named.get() + other.named.get());
        self.path_bytes.set(self.path_bytes.get() + other.path_bytes.get());
    }
}

impl<'a> PackagePathNames<'a> {
    /// Name identities with `path`, leaving out the declarations of `own_library`, the package being compiled.
    pub fn new(
        path: &'a dyn Fn(&CanonicalSymbolId) -> Result<PackageDeclarationPath, PackagePathRefusal>,
        own_library: Option<&'a str>,
    ) -> Self {
        Self {
            path,
            own_library,
            named: RefCell::default(),
            positioned: Counter::new(0),
            tables: TableCounts::default(),
        }
    }

    /// The path of `identity`, or none when it keeps its span.
    fn name(&self, identity: &CanonicalSymbolId) -> Option<PackageDeclarationPath> {
        if let Some(named) = self.named.borrow().get(identity) {
            return named.clone();
        }
        let own = matches!(&identity.origin, SymbolOrigin::Package { library, .. }
            if self.own_library.is_some_and(|own| own == library));
        let named = if own { None } else { (self.path)(identity).ok() };
        self.named.borrow_mut().insert(identity.clone(), named.clone());
        named
    }

    /// How many package identities the values written so far keep with their spans, counted once per value.
    pub fn positioned(&self) -> usize {
        self.positioned.get()
    }

    /// How many values written so far carry a table that names at least one path.
    pub fn named_values(&self) -> usize {
        self.tables.named.get()
    }

    /// The bytes of the paths the tables of the values written so far hold, each path counted once per table.
    pub fn path_bytes(&self) -> usize {
        self.tables.path_bytes.get()
    }

    /// Project inside a writing scope, then run `encode` while the projection's rows are named, so that each value it
    /// splits the projection into takes its own table with [`value_table`]. Without names, the projection keeps every
    /// span and every value an empty table.
    pub(crate) fn write<T>(
        names: Option<&Self>,
        project: impl FnOnce() -> Cell,
        encode: impl FnOnce(Cell) -> T,
    ) -> Result<T, CheckedNamespaceError> {
        Self::write_named(names, project, encode).map(|(value, _)| value)
    }

    /// [`Self::write`], with every path the projection's values name and the identity each was written for: what a
    /// read of all of them would adopt.
    pub(crate) fn write_named<T>(
        names: Option<&Self>,
        project: impl FnOnce() -> Cell,
        encode: impl FnOnce(Cell) -> T,
    ) -> Result<(T, AdoptedTables), CheckedNamespaceError> {
        let mut rows = PackageRows::default();
        let cell = Self::sitting(names, &mut rows, project)?;
        Self::encode_rows(names, &rows, || encode(cell))
    }

    /// Project one part of a value inside `rows`' writing scope, when there are names; a value projected in several
    /// sittings keeps one table. Without names, the projection keeps every span.
    pub(crate) fn sitting<T>(
        names: Option<&Self>,
        rows: &mut PackageRows,
        project: impl FnOnce() -> T,
    ) -> Result<T, CheckedNamespaceError> {
        match names {
            Some(_) => rows.write(project),
            None => Ok(project()),
        }
    }

    /// Run `encode` while the rows projected in [`Self::sitting`]s are named, as [`Self::write_named`] does.
    pub(crate) fn encode_rows<T>(
        names: Option<&Self>,
        rows: &PackageRows,
        encode: impl FnOnce() -> T,
    ) -> Result<(T, AdoptedTables), CheckedNamespaceError> {
        let none = || AdoptedTables::written(Vec::new());
        let Some(names) = names.filter(|_| !rows.identities().is_empty()) else {
            return Ok((encode(), none()));
        };
        let named = Arc::new(NamedRows::new(rows, names));
        let (value, _) = within(Scope::Naming(Arc::clone(&named)), encode).map_err(CheckedNamespaceError::Invalid)?;
        names.positioned.set(names.positioned.get() + named.positioned.get());
        names.tables.add(&named.tables);
        Ok((value, named.written()))
    }
}

/// The rows of one projection with the path of each, or none for a row that keeps its span.
pub(crate) struct NamedRows {
    identities: Vec<CanonicalSymbolId>,
    paths: Vec<Option<PackageDeclarationPath>>,
    positioned: Counter<usize>,
    tables: TableCounts,
}

impl NamedRows {
    /// The identity row `row` was written for.
    pub(super) fn written_for(&self, row: usize) -> Option<&CanonicalSymbolId> {
        self.identities.get(row)
    }

    /// Name every row of `rows`. Two rows with one path are declarations the path cannot tell apart: both keep their
    /// spans.
    fn new(rows: &PackageRows, names: &PackagePathNames<'_>) -> Self {
        let identities = rows.identities().to_vec();
        let mut paths = identities
            .iter()
            .map(|identity| names.name(identity))
            .collect::<Vec<_>>();
        let mut seen = HashMap::<PackageDeclarationPath, usize>::new();
        let mut shared = Vec::new();
        for (row, path) in paths.iter().enumerate() {
            if let Some(path) = path
                && let Some(earlier) = seen.insert(path.clone(), row)
            {
                shared.extend([earlier, row]);
            }
        }
        for row in shared {
            paths[row] = None;
        }
        Self {
            identities,
            paths,
            positioned: Counter::new(0),
            tables: TableCounts::default(),
        }
    }

    /// Every named row's path, in path order, with the identity it was written for.
    fn written(&self) -> AdoptedTables {
        let named = self
            .paths
            .iter()
            .zip(&self.identities)
            .filter_map(|(path, identity)| Some((path.as_ref()?, identity)))
            .collect::<BTreeMap<_, _>>();
        AdoptedTables::written(
            named
                .into_iter()
                .map(|(path, identity)| (path.clone(), identity.clone()))
                .collect(),
        )
    }
}

/// The package path table of one value split from a named projection: its rows renumbered to the table, which holds
/// their paths in path order, and every row without a path given back its span. Outside a naming scope a value holds no
/// row, and its table is empty.
pub(crate) fn value_table(value: &mut Cell) -> Result<Cell, String> {
    named_table(value).map(|(table, _)| table)
}

/// [`value_table`], with the table as a read of the value would adopt it: its paths and what they name in the
/// compilation that writes it.
pub(crate) fn named_table(value: &mut Cell) -> Result<(Cell, AdoptedTables), String> {
    let named = with_scope(|scope| match scope {
        Some(Scope::Naming(named)) => Some(Arc::clone(named)),
        _ => None,
    });
    let Some(named) = named else {
        return Ok((Cell::List(Vec::new()), AdoptedTables::written(Vec::new())));
    };
    let mut held = BTreeMap::<&PackageDeclarationPath, usize>::new();
    let mut identities = HashMap::<&PackageDeclarationPath, &CanonicalSymbolId>::new();
    let mut positioned = HashSet::new();
    let mut fault = None;
    for_each_mark(value, &mut |_, row| match named.paths.get(row) {
        Some(Some(path)) => {
            held.insert(path, 0);
            identities.insert(path, &named.identities[row]);
        }
        Some(None) => {
            positioned.insert(row);
        }
        None => fault = Some("a package path row past its projection"),
    });
    if let Some(fault) = fault {
        return Err(fault.into());
    }
    for (local, row) in held.values_mut().enumerate() {
        *row = local;
    }
    for_each_mark(value, &mut |fields, row| match &named.paths[row] {
        Some(path) => set_row(fields, held[path]),
        None => {
            let span = named.identities[row].declaration_span.project();
            let Cell::Record(span) = span else {
                return;
            };
            *fields = span;
        }
    });
    named.positioned.set(named.positioned.get() + positioned.len());
    let written = held
        .keys()
        .map(|path| ((*path).clone(), identities[path].clone()))
        .collect::<Vec<_>>();
    let table = held
        .into_keys()
        .map(|path| Cell::Binary(encode_package_path_bytes(path)))
        .collect::<Vec<_>>();
    if !table.is_empty() {
        named.tables.named.set(named.tables.named.get() + 1);
        let bytes = table.iter().map(|path| match path {
            Cell::Binary(bytes) => bytes.len(),
            _ => 0,
        });
        named
            .tables
            .path_bytes
            .set(named.tables.path_bytes.get() + bytes.sum::<usize>());
    }
    let table = Cell::List(table);
    Ok((table, AdoptedTables::written(written)))
}

/// The resolver of the request now being served.
static BOUND: std::sync::RwLock<Option<Arc<PackagePathResolver>>> = std::sync::RwLock::new(None);

/// Resolves package declaration paths to the identities the libraries declare now, once per path for one request.
pub struct PackagePathResolver {
    resolve: Box<dyn Fn(&PackageDeclarationPath) -> Result<CanonicalSymbolId, PackagePathRefusal> + Send + Sync>,
    resolved: Mutex<HashMap<PackageDeclarationPath, Result<CanonicalSymbolId, PackagePathRefusal>>>,
}

impl std::fmt::Debug for PackagePathResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PackagePathResolver").finish_non_exhaustive()
    }
}

impl PackagePathResolver {
    /// A resolver that resolves each path with `resolve`.
    pub fn new(
        resolve: impl Fn(&PackageDeclarationPath) -> Result<CanonicalSymbolId, PackagePathRefusal> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            resolve: Box::new(resolve),
            resolved: Mutex::default(),
        })
    }

    /// A resolver that reads each path against `loaves`, as the libraries declare it now.
    pub fn from_loaves(loaves: Arc<crate::loaf_index::LoafIndex>) -> Arc<Self> {
        let checker = Mutex::new(None::<crate::typechecker::TypeChecker>);
        Self::new(move |path| {
            let mut checker = checker
                .lock()
                .map_err(|_| PackagePathRefusal::Unreadable("the package path resolver is poisoned".into()))?;
            let checker = checker.get_or_insert_with(|| {
                let mut checker = crate::typechecker::TypeChecker::new();
                checker.set_loaves(Arc::clone(&loaves));
                checker
            });
            checker.resolve_package_path(path)
        })
    }

    /// Make this the resolver of the request now being served: a value read outside an explicit read resolves through
    /// it. The next request's resolver replaces it.
    pub fn bind(self: &Arc<Self>) {
        if let Ok(mut bound) = BOUND.write() {
            *bound = Some(Arc::clone(self));
        }
    }

    /// The resolver of the request now being served.
    pub fn bound() -> Option<Arc<Self>> {
        BOUND.read().ok().and_then(|bound| bound.clone())
    }

    /// The identity `path` names now. A path naming no declaration, or more than one, is refused.
    pub fn resolve(&self, path: &PackageDeclarationPath) -> Result<CanonicalSymbolId, PackagePathRefusal> {
        if let Some(resolved) = self.lock()?.get(path) {
            return resolved.clone();
        }
        let resolved = (self.resolve)(path);
        self.lock()?.insert(path.clone(), resolved.clone());
        resolved
    }

    /// The table of paths this request resolved, or a refusal when a panicking resolve poisoned it.
    fn lock(
        &self,
    ) -> Result<
        std::sync::MutexGuard<'_, HashMap<PackageDeclarationPath, Result<CanonicalSymbolId, PackagePathRefusal>>>,
        PackagePathRefusal,
    > {
        self.resolved
            .lock()
            .map_err(|_| PackagePathRefusal::Unreadable("the package path resolver is poisoned".into()))
    }

    /// Run `read` inside this resolver's reading scope, or inside the one already open on this thread, and report the
    /// tables it adopted. A read inside an open reading scope shares its rows; what it adopts counts for both.
    pub fn read<T>(self: &Arc<Self>, read: impl FnOnce() -> T) -> Result<(T, AdoptedTables), CheckedNamespaceError> {
        let nested = with_scope(|scope| match scope {
            Some(Scope::Reading(reading)) => {
                reading.frames.push(Frame::default());
                Ok(true)
            }
            None => Ok(false),
            Some(_) => Err(CheckedNamespaceError::Invalid(
                "a package path read inside another package path scope".into(),
            )),
        })?;
        if nested {
            let value = read();
            let frame = with_scope(|scope| match scope {
                Some(Scope::Reading(reading)) => reading.frames.pop(),
                _ => None,
            });
            return Self::adopted(value, frame);
        }
        let open = OpenScope::enter(Scope::Reading(ReadingRows {
            resolver: Arc::clone(self),
            frames: vec![Frame::default()],
            refused: None,
        }))
        .map_err(CheckedNamespaceError::Invalid)?;
        let value = read();
        let Some(Scope::Reading(mut reading)) = open.close() else {
            return Err(CheckedNamespaceError::Invalid(
                "the package path read closed early".into(),
            ));
        };
        if let Some(refusal) = reading.refused.take() {
            return Err(CheckedNamespaceError::PackagePath(refusal));
        }
        Self::adopted(value, reading.frames.pop())
    }

    /// The tables a closed frame adopted, with the digest of what they resolved to.
    fn adopted<T>(value: T, frame: Option<Frame>) -> Result<(T, AdoptedTables), CheckedNamespaceError> {
        let frame = frame.ok_or_else(|| CheckedNamespaceError::Invalid("a package path read lost its frame".into()))?;
        Ok((
            value,
            AdoptedTables {
                digest: digest(&frame.identities),
                paths: frame.paths.into(),
            },
        ))
    }

    /// Whether `tables` resolve now to the identities they resolved to when their value was read. A path refused now is
    /// not current.
    pub fn current(&self, tables: &AdoptedTables) -> bool {
        tables
            .paths
            .iter()
            .map(|path| self.resolve(path))
            .collect::<Result<Vec<_>, _>>()
            .is_ok_and(|identities| digest(&identities) == tables.digest)
    }
}

/// Join what a read on another thread adopted to the read open on this one: its tables count for this read's value too,
/// and its refusal refuses this read. Outside a read there is nothing to join.
pub fn join_read(read: Result<&AdoptedTables, &PackagePathRefusal>) {
    with_scope(|scope| {
        let Some(Scope::Reading(reading)) = scope else {
            return;
        };
        match read {
            // A path refused here is recorded by `adopt` and refuses the read.
            Ok(tables) => {
                for path in tables.paths.iter() {
                    // A refusal is kept in the read; the identity is not needed here.
                    let _ = reading.adopt(path.clone());
                }
            }
            Err(refusal) => {
                reading.refused.get_or_insert_with(|| refusal.clone());
            }
        }
    });
}

/// The digest of resolved identities, in table order.
fn digest(identities: &[CanonicalSymbolId]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for identity in identities {
        let encoded = encode_checked_declaration_identity(identity);
        hasher.update((encoded.len() as u64).to_le_bytes());
        hasher.update(encoded.as_bytes());
    }
    hasher.finalize().into()
}

/// The package path tables one read adopted, in the order it adopted them, each path once, and the digest of the
/// identities they resolved to. A cache of decoded values keeps these with each value it serves again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdoptedTables {
    pub paths: Arc<[PackageDeclarationPath]>,
    pub digest: [u8; 32],
}

impl AdoptedTables {
    /// The tables of a value this compilation wrote: each path with the identity it was written for.
    pub(crate) fn written(written: Vec<(PackageDeclarationPath, CanonicalSymbolId)>) -> Self {
        let (paths, identities): (Vec<_>, Vec<_>) = written.into_iter().unzip();
        Self {
            digest: digest(&identities),
            paths: paths.into(),
        }
    }
}

/// One read's part of an open reading scope: the paths it adopted, each once, and their identities.
#[derive(Default)]
pub(crate) struct Frame {
    paths: Vec<PackageDeclarationPath>,
    identities: Vec<CanonicalSymbolId>,
    seen: HashSet<PackageDeclarationPath>,
}

/// An open read: the resolver its tables are resolved through, the frames of the reads nested in it, and the first
/// refusal, which fails the outermost read whatever its value made of the error.
pub(crate) struct ReadingRows {
    resolver: Arc<PackagePathResolver>,
    frames: Vec<Frame>,
    refused: Option<PackagePathRefusal>,
}

impl ReadingRows {
    /// The identity `path` names now; every open frame adopts it.
    fn adopt(&mut self, path: PackageDeclarationPath) -> Result<CanonicalSymbolId, String> {
        let identity = self.resolver.resolve(&path).map_err(|refusal| {
            let message = format!("a stored package path is refused: {refusal}");
            self.refused.get_or_insert(refusal);
            message
        })?;
        for frame in &mut self.frames {
            if frame.seen.insert(path.clone()) {
                frame.paths.push(path.clone());
                frame.identities.push(identity.clone());
            }
        }
        Ok(identity)
    }
}

/// Adopt the package path table `table` of one value read back: each marked span of `value` becomes the span of the
/// identity its row's path names now, as the open read resolves it. A value without a table needs no read; one with a
/// table outside a read is refused.
pub(crate) fn adopt_table(table: Cell, value: &mut Cell) -> Result<(), String> {
    let Cell::List(entries) = table else {
        return Err("a package path table is a list".into());
    };
    if entries.is_empty() {
        return Ok(());
    }
    let paths = entries
        .into_iter()
        .map(|entry| match entry {
            Cell::Binary(bytes) => {
                decode_package_path_bytes(&bytes).map_err(|error| format!("a stored package path: {error}"))
            }
            _ => Err("a package path is a byte string".into()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let identities = with_scope(|scope| match scope {
        Some(Scope::Reading(reading)) => Some(
            paths
                .iter()
                .cloned()
                .map(|path| reading.adopt(path))
                .collect::<Result<Vec<_>, _>>(),
        ),
        _ => None,
    });
    let identities: Vec<CanonicalSymbolId> = match identities {
        Some(identities) => identities?,
        // A value read where no read keeps its tables resolves through the request's resolver.
        None => {
            let resolver = PackagePathResolver::bound()
                .ok_or("a package path table read before the request's Loaves were bound")?;
            paths
                .iter()
                .map(|path| {
                    resolver
                        .resolve(path)
                        .map_err(|refusal| format!("a stored package path is refused: {refusal}"))
                })
                .collect::<Result<_, _>>()?
        }
    };
    let mut fault = None;
    for_each_mark(value, &mut |fields, row| match identities.get(row) {
        Some(identity) => {
            if let Cell::Record(span) = identity.declaration_span.project() {
                *fields = span;
            }
        }
        None => fault = Some("a package path row past its table"),
    });
    fault.map_or(Ok(()), |fault| Err(fault.into()))
}

/// The field identity of a value's table as the projection ABI's integer.
pub(crate) const fn paths_field() -> u64 {
    u64::from_be_bytes([
        0,
        0,
        PATHS_FIELD[0],
        PATHS_FIELD[1],
        PATHS_FIELD[2],
        PATHS_FIELD[3],
        PATHS_FIELD[4],
        PATHS_FIELD[5],
    ])
}

#[cfg(test)]
#[path = "package_tables_tests.rs"]
mod tests;

/// The prefix of a declaration a stored planning text names by its stable path, followed by the path's bytes in hex.
const PATH_TEXT_PREFIX: &str = "path:";

impl PackagePathNames<'_> {
    /// The text a stored planning value names `identity` by: its stable path when it has one, so the text stays the
    /// same when its library moves it; otherwise its checked identity, span included, counted as positioned.
    pub fn identity_text(&self, identity: &CanonicalSymbolId) -> String {
        if matches!(identity.origin, SymbolOrigin::Package { .. }) {
            if let Some(path) = self.name(identity) {
                return format!("{PATH_TEXT_PREFIX}{}", hex::encode(encode_package_path_bytes(&path)));
            }
            self.positioned.set(self.positioned.get() + 1);
        }
        encode_checked_declaration_identity(identity)
    }
}

/// The declaration a stored planning text names, as its library declares it now: a path resolves through the
/// request's resolver, and a refused path fails the read, as a refused row of a table does.
pub fn read_identity_text(text: &str) -> Result<CanonicalSymbolId, String> {
    let Some(hex_path) = text.strip_prefix(PATH_TEXT_PREFIX) else {
        return incan_semantics_core::decode_checked_declaration_identity(text)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "a stored declaration text names no declaration".into());
    };
    let bytes = hex::decode(hex_path).map_err(|error| format!("a stored package path: {error}"))?;
    let path = decode_package_path_bytes(&bytes).map_err(|error| format!("a stored package path: {error}"))?;
    // An open read adopts the path, as it adopts a table's; elsewhere the request's resolver reads it.
    let mut path = Some(path);
    let adopted = with_scope(|scope| match scope {
        Some(Scope::Reading(reading)) => path.take().map(|path| reading.adopt(path)),
        _ => None,
    });
    if let Some(adopted) = adopted {
        return adopted;
    }
    let path = path.ok_or("a stored package path was taken by no read")?;
    let resolver =
        PackagePathResolver::bound().ok_or("a stored package path read before the request's Loaves were bound")?;
    resolver
        .resolve(&path)
        .map_err(|refusal| format!("a stored package path is refused: {refusal}"))
}

/// The identity a cell restored inside a naming scope was projected from: a marked span names its projection's row,
/// which holds the identity as the checker had it. Any other identity is as restored.
pub(crate) fn written_identity(identity: CanonicalSymbolId) -> CanonicalSymbolId {
    let Some(row) = super::package_rows::stored_row(&identity.declaration_span) else {
        return identity;
    };
    with_scope(|scope| match scope {
        Some(Scope::Naming(named)) => named.identities.get(row).cloned(),
        _ => None,
    })
    .unwrap_or(identity)
}

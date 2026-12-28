//! Dependency package identities in a stored namespace record, named by rows of its package path table.
//!
//! A dependency declaration can move after a record is written. Inside a writing scope, each dependency identity is
//! written with the row of its path in the record's table in place of its span: the span field carries
//! [`PACKAGE_PATH_ROW`] as its expansion and the row as its range, a value no source span has. The table holds each
//! path once, in the paths' own order, so neither the table nor the rows change when the library moves a declaration.
//! Restoring resolves every row against the library as it is now before anything is read, and each marked span is
//! replaced by the identity its row resolved to; a marked span outside a restoring scope is refused. Source-owned
//! declarations retain the exact spans admitted with their namespace and never enter its dependency path table. This
//! module is the only reader and writer of the marker.

use std::cell::RefCell;
use std::collections::HashMap;

use incan_semantics_core::stable_identity::package_path::{PackageDeclarationPath, PackagePathStep};
use incan_semantics_core::stable_identity::{StableDeclarationId, StableDeclarationLocation};
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, PACKAGE_PATH_ROW, SymbolOrigin};

use super::{Cell, CheckedNamespaceError, Project, read_fields, source_span_field_ids};
use crate::package_paths::PackagePathRefusal;

/// The namespace interface field holding the package path table.
pub(super) const PACKAGE_PATHS: u64 = 0x27afa8ccc6c0;
const PATH_ORIGIN: u64 = 0x181fdd46fc4a;
const PATH_STEPS: u64 = 0xb7595e2a8639;

model! { PackagePathStep {
    namespace: 0x9359f3bb2efa,
    name: 0x82a3537ff0db,
    kind: 0x0b27c158feb3,
    signature: 0x1a2fc26dc7ea,
    generated: 0xe0cb800a5ccd,
} }

impl Project for PackageDeclarationPath {
    /// Project the origin and every step, the top-level declaration first.
    fn project(&self) -> Cell {
        let declaration = self.declaration();
        let top = PackagePathStep {
            namespace: declaration.namespace,
            name: declaration.declaration_name.clone(),
            kind: declaration.kind.clone(),
            signature: declaration.signature.clone(),
            generated: false,
        };
        let steps = std::iter::once(top)
            .chain(self.steps().iter().cloned())
            .collect::<Vec<_>>();
        Cell::Record(vec![
            (PATH_ORIGIN, declaration.origin.project()),
            (PATH_STEPS, steps.project()),
        ])
    }

    /// Restore a path whose first step is a package's top-level declaration.
    fn restore(value: Cell) -> Result<Self, String> {
        let Cell::Record(fields) = value else {
            return Err("expected namespace model PackageDeclarationPath".into());
        };
        let [origin, steps] = read_fields(fields, [PATH_ORIGIN, PATH_STEPS])?;
        let mut steps = Vec::<PackagePathStep>::restore(steps)?.into_iter();
        let top = steps.next().ok_or("a package path names no declaration")?;
        let declaration = StableDeclarationId {
            namespace: top.namespace,
            origin: SymbolOrigin::restore(origin)?,
            declaration_name: top.name,
            kind: top.kind,
            location: StableDeclarationLocation::ModuleLevel,
            signature: top.signature,
        };
        PackageDeclarationPath::new(declaration, steps.collect())
            .ok_or_else(|| "a package path starts outside a package".into())
    }
}

/// The package identities one stored record has named so far, by row. A record written in several sittings keeps one
/// table: each sitting writes inside [`PackageRows::write`], which numbers an identity seen before by its earlier row.
#[derive(Debug, Default)]
pub struct PackageRows {
    rows: Vec<CanonicalSymbolId>,
    index: HashMap<CanonicalSymbolId, usize>,
    /// Source declarations keep their admitted spans; only dependencies need a movable package path.
    own_package: Option<Box<str>>,
}

impl PackageRows {
    /// Run `write` inside this table's scope: dependency identities become rows, while the configured source package
    /// keeps its admitted spans. The same rule applies to identities passed through [`stored_identity`].
    pub fn write<T>(&mut self, write: impl FnOnce() -> T) -> Result<T, CheckedNamespaceError> {
        let open = OpenScope::enter(Scope::Writing(std::mem::take(self))).map_err(CheckedNamespaceError::Invalid)?;
        let written = write();
        let Some(Scope::Writing(rows)) = open.close() else {
            return Err(CheckedNamespaceError::Invalid(
                "the package path scope closed early".into(),
            ));
        };
        *self = rows;
        Ok(written)
    }

    /// The identities named so far, by row.
    pub fn identities(&self) -> &[CanonicalSymbolId] {
        &self.rows
    }

    /// Each row's path, in row order. Two rows with one path name declarations the path cannot tell apart.
    pub fn paths(
        &self,
        path: impl Fn(&CanonicalSymbolId) -> Result<PackageDeclarationPath, PackagePathRefusal>,
    ) -> Result<Vec<PackageDeclarationPath>, PackagePathRefusal> {
        let paths = self.rows.iter().map(path).collect::<Result<Vec<_>, _>>()?;
        let mut sorted = paths.iter().collect::<Vec<_>>();
        sorted.sort();
        if sorted.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(PackagePathRefusal::Ambiguous);
        }
        Ok(paths)
    }
}

/// The identities a stored record's package path table resolved to against the libraries as they are now, by row.
#[derive(Debug, Clone, Default)]
pub struct ResolvedRows(std::sync::Arc<[CanonicalSymbolId]>);

impl ResolvedRows {
    /// Resolve every path of a stored table. A path that names no declaration, or more than one, refuses the table.
    pub fn resolve(
        paths: &[PackageDeclarationPath],
        resolve: impl Fn(&PackageDeclarationPath) -> Result<CanonicalSymbolId, PackagePathRefusal>,
    ) -> Result<Self, PackagePathRefusal> {
        Ok(Self(paths.iter().map(resolve).collect::<Result<_, _>>()?))
    }

    /// Run `restore` inside this table's restoring scope: each marked span it reads becomes its row's identity.
    pub fn restore<T>(&self, restore: impl FnOnce() -> Result<T, String>) -> Result<T, CheckedNamespaceError> {
        let open = OpenScope::enter(Scope::Restoring(self.0.clone())).map_err(CheckedNamespaceError::Restore)?;
        let restored = restore().map_err(CheckedNamespaceError::Restore);
        drop(open);
        restored
    }
}

/// The open scope of this thread: the table a write is filling, the identities a restore's rows resolved to, the
/// paths of a projection's rows while its values are split into their own tables, or the rows a read has adopted.
pub(super) enum Scope {
    Writing(PackageRows),
    Restoring(std::sync::Arc<[CanonicalSymbolId]>),
    Naming(std::sync::Arc<super::package_tables::NamedRows>),
    Reading(super::package_tables::ReadingRows),
}

thread_local! {
    static SCOPE: RefCell<Option<Scope>> = const { RefCell::new(None) };
}

/// Closes this thread's scope however the projection or restore it surrounds ends.
pub(super) struct OpenScope;

impl OpenScope {
    /// Open `scope` on this thread; scopes do not nest.
    pub(super) fn enter(scope: Scope) -> Result<Self, String> {
        SCOPE.with(|open| {
            let mut open = open.borrow_mut();
            if open.is_some() {
                return Err("a package path scope is already open".into());
            }
            *open = Some(scope);
            Ok(Self)
        })
    }

    /// Close the scope and return what it holds.
    pub(super) fn close(self) -> Option<Scope> {
        SCOPE.with(|open| open.borrow_mut().take())
    }
}

impl Drop for OpenScope {
    fn drop(&mut self) {
        SCOPE.with(|open| open.borrow_mut().take());
    }
}

/// Give a dependency identity its path-row marker inside a writing scope. The configured source package keeps its
/// admitted span rather than asking a dependency to resolve its own declarations.
pub(super) fn stored_span(identity: &CanonicalSymbolId) -> HirSourceSpan {
    if !matches!(identity.origin, SymbolOrigin::Package { .. }) {
        return identity.declaration_span;
    }
    SCOPE.with(|open| match open.borrow_mut().as_mut() {
        Some(Scope::Writing(PackageRows {
            rows,
            index,
            own_package,
        })) => {
            if matches!(&identity.origin, SymbolOrigin::Package { library, .. }
                if own_package.as_deref() == Some(library.as_str()))
            {
                return identity.declaration_span;
            }
            let row = *index.entry(identity.clone()).or_insert_with(|| {
                rows.push(identity.clone());
                rows.len() - 1
            });
            HirSourceSpan {
                start: row,
                end: row,
                expansion: Some(PACKAGE_PATH_ROW),
            }
        }
        _ => identity.declaration_span,
    })
}

/// Store the identity with the dependency path marker or admitted source span selected by the current writing scope.
pub fn stored_identity(identity: &CanonicalSymbolId) -> CanonicalSymbolId {
    CanonicalSymbolId {
        declaration_span: stored_span(identity),
        ..identity.clone()
    }
}

/// The identity a byte or text field read back: one whose span names a row becomes the identity that row resolved to
/// in this thread's restoring scope; any other is as it was stored.
pub fn current_identity(stored: CanonicalSymbolId) -> Result<CanonicalSymbolId, String> {
    match stored_row(&stored.declaration_span) {
        Some(row) => restored_identity(stored, row),
        None => Ok(stored),
    }
}

/// The row a stored span names in place of a source range, if it carries the marker.
pub(super) fn stored_row(span: &HirSourceSpan) -> Option<usize> {
    (span.expansion == Some(PACKAGE_PATH_ROW)).then_some(span.start)
}

/// The identity a marked span's row resolved to in this thread's restoring scope. The stored identity keeps its
/// namespace, origin, name and kind, which the resolved identity must have too.
pub(super) fn restored_identity(stored: CanonicalSymbolId, row: usize) -> Result<CanonicalSymbolId, String> {
    SCOPE.with(|open| match open.borrow().as_ref() {
        Some(Scope::Restoring(rows)) => {
            let current = rows.get(row).ok_or("a package path row past its table")?;
            let same = current.namespace == stored.namespace
                && current.origin == stored.origin
                && current.declaration_name == stored.declaration_name
                && current.kind == stored.kind
                && stored.scope_discriminant.is_none();
            if !same {
                return Err("a package path row names another declaration".into());
            }
            if stored_row(&current.declaration_span).is_some() {
                return Err("a resolved package identity carries a row marker".into());
            }
            Ok(current.clone())
        }
        // A value being encoded reads back the identity each row was written for.
        Some(Scope::Naming(named)) => named
            .written_for(row)
            .cloned()
            .ok_or_else(|| "a package path row past its table".into()),
        _ => Err("a package path row outside a package path scope".into()),
    })
}

/// Project dependency paths inside a writing scope while source-owned identities keep their spans. The table holds
/// each path once, in the paths' order, and the projection's rows are renumbered to match it.
pub(super) fn project_with_package_paths(
    project: impl FnOnce() -> Cell,
    path: impl Fn(&CanonicalSymbolId) -> Result<PackageDeclarationPath, PackagePathRefusal>,
    own_package: Option<&str>,
) -> Result<(Cell, Vec<PackageDeclarationPath>), CheckedNamespaceError> {
    let mut rows = PackageRows {
        own_package: own_package.map(Box::from),
        ..PackageRows::default()
    };
    let mut cell = rows.write(project)?;
    let mut paths = rows
        .paths(path)?
        .into_iter()
        .enumerate()
        .map(|(row, path)| (path, row))
        .collect::<Vec<_>>();
    paths.sort();
    let mut renumbered = vec![0; paths.len()];
    for (row, (_, written)) in paths.iter().enumerate() {
        renumbered[*written] = row;
    }
    renumber_rows(&mut cell, &renumbered);
    Ok((cell, paths.into_iter().map(|(path, _)| path).collect()))
}

/// Resolve every path of a stored record's table, then restore inside a scope that replaces each marked span by its
/// row's identity.
pub(super) fn restore_with_package_paths<T>(
    paths: &[PackageDeclarationPath],
    resolve: impl Fn(&PackageDeclarationPath) -> Result<CanonicalSymbolId, PackagePathRefusal>,
    restore: impl FnOnce() -> Result<T, String>,
) -> Result<T, CheckedNamespaceError> {
    ResolvedRows::resolve(paths, resolve)?.restore(restore)
}

/// Rewrite each marked span's row by `renumbered`.
fn renumber_rows(cell: &mut Cell, renumbered: &[usize]) {
    for_each_mark(cell, &mut |fields, row| {
        set_row(fields, renumbered.get(row).copied().unwrap_or(row));
    });
}

/// Call `visit` with the fields and the row of each span record in `cell` that carries the marker, once each.
pub(super) fn for_each_mark(cell: &mut Cell, visit: &mut dyn FnMut(&mut Vec<(u64, Cell)>, usize)) {
    match cell {
        Cell::Record(fields) => {
            if let Some(row) = marked_row(fields) {
                visit(fields, row);
                return;
            }
            fields.iter_mut().for_each(|(_, value)| for_each_mark(value, visit));
        }
        Cell::Variant(_, fields) => fields.iter_mut().for_each(|(_, value)| for_each_mark(value, visit)),
        Cell::Some(value) => for_each_mark(value, visit),
        Cell::List(values) | Cell::Tuple(values) => values.iter_mut().for_each(|value| for_each_mark(value, visit)),
        Cell::Map(entries) => entries.iter_mut().for_each(|(key, value)| {
            for_each_mark(key, visit);
            for_each_mark(value, visit);
        }),
        _ => {}
    }
}

/// Make a marked span record name `row`.
pub(super) fn set_row(fields: &mut [(u64, Cell)], row: usize) {
    let [start, end, _] = source_span_field_ids();
    let row = row.project();
    for (id, value) in fields.iter_mut() {
        if *id == start || *id == end {
            *value = row.clone();
        }
    }
}

/// Run `inside` with `scope` open on this thread, then close it and return what it holds. A scope already open
/// refuses.
pub(super) fn within<T>(scope: Scope, inside: impl FnOnce() -> T) -> Result<(T, Option<Scope>), String> {
    let open = OpenScope::enter(scope)?;
    let value = inside();
    Ok((value, open.close()))
}

/// Run `visit` on this thread's open scope, or with `None` when no scope is open.
pub(super) fn with_scope<T>(visit: impl FnOnce(Option<&mut Scope>) -> T) -> T {
    SCOPE.with(|open| visit(open.borrow_mut().as_mut()))
}

/// The row a span record's fields carry, if its expansion is the marker.
fn marked_row(fields: &[(u64, Cell)]) -> Option<usize> {
    let [start, _, expansion] = source_span_field_ids();
    let marked = fields.iter().any(|(id, value)| {
        *id == expansion
            && matches!(value, Cell::Some(inner) if matches!(&**inner, Cell::Binary(bytes) if bytes[..] == PACKAGE_PATH_ROW[..]))
    });
    if !marked {
        return None;
    }
    fields.iter().find_map(|(id, value)| match value {
        Cell::Unsigned(row) if *id == start => usize::try_from(*row).ok(),
        _ => None,
    })
}

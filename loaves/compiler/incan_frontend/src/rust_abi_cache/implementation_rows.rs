//! Retain authenticated implementation rows while their selected cache or publication remains open.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex};

use super::{LibraryDeclarationKey, RustAbiCache, strings::PathProjection};
use incan_lang::interop::RustImplementedTrait;

const RETAINED_ROWS: usize = 8_192;
const RETAINED_SOURCE_BYTES: usize = 4 * 1024 * 1024;

/// One compilation's restored implementations, keyed by admitted reader and exact spelling row.
#[derive(Debug, Default)]
pub(crate) struct CheckedImplementations {
    readers: HashMap<usize, (Arc<RustAbiCache>, CheckedImplementationRows)>,
}

/// Implementation projections of one admitted reader under one unit's fixed native type bindings.
#[derive(Debug, Default)]
pub(crate) struct CheckedImplementationRows(RefCell<BTreeMap<LibraryDeclarationKey, (RustImplementedTrait, bool)>>);

impl CheckedImplementations {
    /// Keep a reader alive while it supplies memo entries, so a new reader cannot reuse its key.
    pub(crate) fn for_reader(&mut self, cache: &Arc<RustAbiCache>) -> &CheckedImplementationRows {
        &self
            .readers
            .entry(Arc::as_ptr(cache).addr())
            .or_insert_with(|| (Arc::clone(cache), CheckedImplementationRows::default()))
            .1
    }
}

/// The metadata a consumer needs from a signature lookup.
#[derive(Clone, Copy)]
pub(crate) enum RustSignatureView<'a> {
    /// One look at the item, possibly observing its exact type names during extraction.
    Metadata,
    /// Publish defining signatures alongside any changed consumer spellings.
    Publication,
    /// Share implementation payloads for this projection and preserve defining signatures for mutable witnesses.
    Checking(&'a CheckedImplementationRows, bool),
}

impl RustSignatureView<'_> {
    /// Publication and mutable checkout witnesses need both the defining and projected values.
    pub(crate) fn keeps_definition(self) -> bool {
        matches!(self, Self::Publication | Self::Checking(_, true))
    }

    /// Share a projected template and report its spelling changes even when this lookup uses the memo.
    pub(crate) fn implementation<E>(
        self,
        key: &LibraryDeclarationKey,
        project: Option<&PathProjection<'_>>,
        changed: &Cell<bool>,
        read: impl FnOnce(Option<&PathProjection<'_>>) -> Result<RustImplementedTrait, E>,
    ) -> Result<RustImplementedTrait, E> {
        let (template, renamed) = self.memo_implementation(key, || {
            let projected = Cell::new(false);
            let observe = |display: &str| {
                let selected = project.and_then(|project| project(display));
                projected.set(projected.get() || selected.is_some());
                selected
            };
            let template = read(project.map(|_| &observe as &PathProjection<'_>))?;
            Ok((template, projected.get()))
        })?;
        changed.set(changed.get() || renamed);
        Ok(template)
    }

    /// Reuse the implementation projection and its spelling evidence under this selection.
    fn memo_implementation<E>(
        self,
        key: &LibraryDeclarationKey,
        read: impl FnOnce() -> Result<(RustImplementedTrait, bool), E>,
    ) -> Result<(RustImplementedTrait, bool), E> {
        let Self::Checking(rows, _) = self else {
            return read();
        };
        let mut rows = rows.0.borrow_mut();
        if let Some(template) = rows.get(key) {
            return Ok(template.clone());
        }
        let template = read()?;
        rows.insert(key.clone(), template.clone());
        Ok(template)
    }
}

/// One reader's immutable implementation signatures, before applying any consuming unit's public names.
pub(crate) struct ImplementationRows<T> {
    retained: Mutex<Retained<T>>,
}

struct Retained<T> {
    rows: BTreeMap<LibraryDeclarationKey, Arc<T>>,
    source_bytes: usize,
}

impl<T> Default for ImplementationRows<T> {
    /// Begin with no decoded facts. Reader admission does not touch any implementation payload.
    fn default() -> Self {
        Self {
            retained: Mutex::new(Retained {
                rows: BTreeMap::new(),
                source_bytes: 0,
            }),
        }
    }
}

impl<T> fmt::Debug for ImplementationRows<T> {
    /// Identify the memo without opening or dumping retained compiler facts.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("ImplementationRows").finish_non_exhaustive()
    }
}

impl<T> ImplementationRows<T> {
    /// Authenticate and decode a missed row once while budget remains. Transfer immutable facts by shared handle;
    /// any name projection is applied only after the caller has released the memo lock.
    pub(crate) fn retain<E>(
        &self,
        key: &LibraryDeclarationKey,
        poisoned: impl FnOnce() -> E,
        read: impl FnOnce() -> Result<(T, usize), E>,
    ) -> Result<Arc<T>, E> {
        let mut retained = self.retained.lock().map_err(|_| poisoned())?;
        if let Some(row) = retained.rows.get(key) {
            return Ok(Arc::clone(row));
        }
        let (row, source_bytes) = read()?;
        let row = Arc::new(row);
        let admitted = retained
            .source_bytes
            .saturating_add(source_bytes)
            .saturating_add(key.identity.len());
        if retained.rows.len() < RETAINED_ROWS && admitted <= RETAINED_SOURCE_BYTES {
            retained.rows.insert(key.clone(), Arc::clone(&row));
            retained.source_bytes = admitted;
        }
        Ok(row)
    }
}

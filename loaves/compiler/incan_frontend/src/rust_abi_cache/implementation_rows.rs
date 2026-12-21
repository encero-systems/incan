//! Retain authenticated implementation rows while their selected cache or publication remains open.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex};

use super::{LibraryDeclarationKey, RustAbiCache};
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
pub(crate) struct CheckedImplementationRows(RefCell<BTreeMap<LibraryDeclarationKey, CheckedImplementation>>);

/// A projected template and the name change its cached reuse must report to each declaration.
#[derive(Debug)]
struct CheckedImplementation {
    template: RustImplementedTrait,
    projected: bool,
}

/// Track name changes through one declaration or implementation restoration.
pub(crate) struct NameProjection<'a> {
    select: Option<&'a (dyn Fn(&str) -> Option<String> + 'a)>,
    changed: Cell<bool>,
}

impl<'a> NameProjection<'a> {
    /// Start tracking with the consumer's fixed name selection, if it projects names.
    pub(crate) fn new(select: Option<&'a (dyn Fn(&str) -> Option<String> + 'a)>) -> Self {
        Self {
            select,
            changed: Cell::new(false),
        }
    }

    /// The displayed name, recording a change for the containing signature.
    pub(crate) fn name(&self, name: &str) -> Option<String> {
        let projected = self.select.and_then(|select| select(name));
        self.observe(projected.is_some());
        projected
    }

    /// Whether a local name or an implementation spelling changed.
    pub(crate) fn changed(&self) -> bool {
        self.changed.get()
    }

    /// Borrow the tracking resolver only for reads with a projection.
    pub(crate) fn read<T>(&self, read: impl FnOnce(Option<&dyn Fn(&str) -> Option<String>>) -> T) -> T {
        let resolve = |name: &str| self.name(name);
        read(self.select.map(|_| &resolve as &dyn Fn(&str) -> Option<String>))
    }

    /// Carry name changes through the memo without another name resolution.
    fn observe(&self, changed: bool) {
        if changed {
            self.changed.set(true);
        }
    }
}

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
    /// Share checked implementation payloads across all lookups with this exact projection.
    Checking(&'a CheckedImplementationRows),
    /// Capture the defining signature while sharing checked implementation projections.
    Witness(&'a CheckedImplementationRows),
}

impl RustSignatureView<'_> {
    /// Publication and graph witnesses retain both the defining and the projected values.
    pub(crate) fn keeps_definition(self) -> bool {
        matches!(self, Self::Publication | Self::Witness(_))
    }

    /// Reuse an authenticated template and its name changes under the same reader and selection.
    pub(crate) fn implementation<E>(
        self,
        key: &LibraryDeclarationKey,
        names: &NameProjection<'_>,
        read: impl FnOnce(&NameProjection<'_>) -> Result<RustImplementedTrait, E>,
    ) -> Result<RustImplementedTrait, E> {
        let (Self::Checking(rows) | Self::Witness(rows)) = self else {
            return read(names);
        };
        let mut rows = rows.0.borrow_mut();
        if let Some(retained) = rows.get(key) {
            names.observe(retained.projected);
            return Ok(retained.template.clone());
        }
        let projection = NameProjection::new(names.select);
        let template = read(&projection)?;
        let projected = projection.changed();
        names.observe(projected);
        rows.insert(
            key.clone(),
            CheckedImplementation {
                template: template.clone(),
                projected,
            },
        );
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

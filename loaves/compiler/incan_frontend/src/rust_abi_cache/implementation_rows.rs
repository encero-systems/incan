//! Retain authenticated implementation rows while their selected cache or publication remains open.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use super::LibraryDeclarationKey;

const RETAINED_ROWS: usize = 8_192;
const RETAINED_SOURCE_BYTES: usize = 4 * 1024 * 1024;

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

//! Share admitted Loaf completion indexes for as long as a live document uses them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use incan_syntax::editor_loaves::EditorLoaves;

type Slots = Mutex<HashMap<String, Weak<LoafIndex>>>;

/// The indexes referenced by current documents and outstanding loads.
#[derive(Clone, Default)]
pub(super) struct LoafIndexes(Arc<Slots>);

impl LoafIndexes {
    /// Share a load for the requested digest and admit only the index the checked document named.
    pub(super) fn acquire(&self, digest: &str, fetch: impl FnOnce() -> Option<EditorLoaves>) -> Option<Arc<LoafIndex>> {
        let index = {
            let mut slots = self.0.lock().ok()?;
            if let Some(existing) = slots.get(digest).and_then(Weak::upgrade) {
                existing
            } else {
                let index = Arc::new(LoafIndex {
                    digest: digest.to_owned(),
                    slots: Arc::downgrade(&self.0),
                    loading: Mutex::new(()),
                    admitted: OnceLock::new(),
                });
                slots.insert(digest.to_owned(), Arc::downgrade(&index));
                index
            }
        };
        index.load(fetch)?;
        Some(index)
    }
}

/// One digest's immutable index once loaded. Each requesting document retains the slot it acquired.
#[derive(Debug)]
pub(super) struct LoafIndex {
    digest: String,
    slots: Weak<Slots>,
    loading: Mutex<()>,
    admitted: OnceLock<EditorLoaves>,
}

impl LoafIndex {
    /// Read the admitted index without taking the load lock.
    pub(super) fn admitted(&self) -> Option<&EditorLoaves> {
        self.admitted.get()
    }

    /// Allow only one loader to ask Oven at a time for this digest.
    fn load(&self, fetch: impl FnOnce() -> Option<EditorLoaves>) -> Option<()> {
        if self.admitted.get().is_none() {
            let _loading = self.loading.lock().ok()?;
            if self.admitted.get().is_none() {
                let observed = fetch()?;
                if observed.digest != self.digest {
                    return None;
                }
                let _ = self.admitted.set(observed);
            }
        }
        Some(())
    }
}

impl Drop for LoafIndex {
    /// Retire the dead slot unless a concurrent request already installed its successor.
    fn drop(&mut self) {
        if let Some(slots) = self.slots.upgrade()
            && let Ok(mut slots) = slots.lock()
            && slots
                .get(&self.digest)
                .is_some_and(|entry| std::ptr::eq(entry.as_ptr(), self))
        {
            slots.remove(&self.digest);
        }
    }
}

#[cfg(test)]
mod tests {
    use incan_syntax::editor_loaves::EDITOR_LOAVES_SCHEMA;

    use super::{Arc, EditorLoaves, LoafIndexes};

    /// Retain a single load across live leases, drop the last slot, and refuse a different digest.
    #[test]
    fn live_documents_share_an_index_until_the_last_lease_ends() -> Result<(), Box<dyn std::error::Error>> {
        let indexes = LoafIndexes::default();
        let fetch = || {
            Some(EditorLoaves {
                schema: EDITOR_LOAVES_SCHEMA.to_owned(),
                digest: "provided".into(),
                loaves: Vec::new(),
            })
        };
        assert!(indexes.acquire("different", fetch).is_none());
        let first = indexes.acquire("provided", fetch).ok_or("index was refused")?;
        let other = indexes
            .acquire("provided", || None)
            .ok_or("live index was not shared")?;
        assert!(Arc::ptr_eq(&first, &other));
        drop(first);
        assert!(indexes.0.lock().map_err(|_| "poisoned slots")?.contains_key("provided"));
        drop(other);
        assert!(indexes.0.lock().map_err(|_| "poisoned slots")?.is_empty());
        Ok(())
    }
}

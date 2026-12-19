//! Arbitration and retained byte accounting for fully decoded module pages.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::{MAX_FULL_PAGE_BYTES, MAX_PAGES};

type Content = [u8; 32];
type OpenPage<Page> = Mutex<Option<Arc<Page>>>;

/// Full pages and claims share the roster lock. Page bytes are read outside it.
pub(super) struct FullPages<Page> {
    pages: HashMap<Content, Arc<Page>>,
    bytes: u64,
    opening: HashMap<Content, (Arc<OpenPage<Page>>, usize)>,
}

/// The caller's participation in the read of one content digest.
struct PageClaim<'a, Page> {
    cache: &'a Mutex<Option<FullPages<Page>>>,
    content: Content,
    page: Arc<OpenPage<Page>>,
}

impl<Page> Drop for PageClaim<'_, Page> {
    /// Release the temporary roster entry when there are no other readers.
    fn drop(&mut self) {
        if let Ok(mut guard) = self.cache.lock()
            && let Some(cache) = guard.as_mut()
            && let Some((_, readers)) = cache.opening.get_mut(&self.content)
        {
            *readers -= 1;
            if *readers == 0 {
                cache.opening.remove(&self.content);
            }
        }
    }
}

impl<Page> FullPages<Page> {
    /// Drop settled entries at idle without invalidating active claims.
    pub(super) fn clear(&mut self) {
        self.pages = HashMap::new();
        self.bytes = 0;
    }

    /// The count and total encoded charge of retained pages.
    pub(super) fn inventory(&self) -> (usize, u64) {
        (self.pages.len(), self.bytes)
    }

    /// Read one content at a time for this digest. A refusal frees the claim without caching the error.
    pub(super) fn read<E>(
        cache: &Mutex<Option<Self>>,
        content: Content,
        read: impl FnOnce() -> Result<(Page, u64), E>,
    ) -> Result<Arc<Page>, E> {
        let claim = {
            let Ok(mut guard) = cache.lock() else {
                return read().map(|(page, _)| Arc::new(page));
            };
            let full = guard.get_or_insert_with(|| Self {
                pages: HashMap::new(),
                bytes: 0,
                opening: HashMap::new(),
            });
            if let Some(page) = full.pages.get(&content) {
                return Ok(Arc::clone(page));
            }
            let (page, readers) = full.opening.entry(content).or_default();
            *readers += 1;
            PageClaim {
                cache,
                content,
                page: Arc::clone(page),
            }
        };
        let Ok(mut opened) = claim.page.lock() else {
            return read().map(|(page, _)| Arc::new(page));
        };
        if let Some(page) = &*opened {
            return Ok(Arc::clone(page));
        }
        let (page, bytes) = read()?;
        let page = Arc::new(page);
        if bytes <= MAX_FULL_PAGE_BYTES
            && let Ok(mut guard) = cache.lock()
            && let Some(full) = guard.as_mut()
        {
            full.retain(content, Arc::clone(&page), bytes);
        }
        *opened = Some(Arc::clone(&page));
        Ok(page)
    }

    /// Settle one admitted value and its byte charge while the claim owns this content.
    fn retain(&mut self, content: Content, page: Arc<Page>, bytes: u64) {
        if self.pages.len() >= MAX_PAGES || self.bytes.saturating_add(bytes) > MAX_FULL_PAGE_BYTES {
            self.clear();
        }
        self.pages.insert(content, page);
        self.bytes += bytes;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use incan_mir_plan_native::PlanModuleValue;

    use super::{FullPages, MAX_FULL_PAGE_BYTES};

    /// A page that cannot be retained must leave existing entries eligible for reuse.
    #[test]
    fn oversized_full_page_does_not_evict_resident_content() -> Result<(), &'static str> {
        let cache = Mutex::new(None);
        let small = [19; 32];
        let large = [20; 32];
        let first = FullPages::read(&cache, small, || Ok::<_, &'static str>((page("small"), 1)))?;
        let current = FullPages::read(&cache, large, || {
            Ok::<_, &'static str>((page("large"), MAX_FULL_PAGE_BYTES + 1))
        })?;
        assert_eq!(current.module, "large");
        let retained = FullPages::read(&cache, small, || Err("the small page was evicted"))?;
        assert!(Arc::ptr_eq(&first, &retained));
        assert_eq!(inventory(&cache)?, (1, 1));
        Ok(())
    }

    /// Callers for one digest share content and byte accounting, while a failed decode can retry.
    #[test]
    fn full_page_claim_releases_on_refusal_and_settles_success_once() -> Result<(), &'static str> {
        let cache = Mutex::new(None);
        let content = [21; 32];
        assert!(FullPages::read(&cache, content, || Err("cold refusal")).is_err());
        assert_eq!(inventory(&cache)?, (0, 0));
        let reached = std::sync::Barrier::new(2);
        let (first, second) = std::thread::scope(|scope| {
            let second = scope.spawn(|| {
                reached.wait();
                FullPages::read(&cache, content, || Ok::<_, &'static str>((page("shared"), 7)))
            });
            reached.wait();
            let first = FullPages::read(&cache, content, || Ok::<_, &'static str>((page("shared"), 7)));
            let second = second.join().map_err(|_| "second reader panicked")?;
            Ok::<_, &'static str>((first?, second?))
        })?;
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(inventory(&cache)?, (1, 7));
        Ok(())
    }

    /// Inspect a test store after callers have released every claim.
    fn inventory(cache: &Mutex<Option<FullPages<PlanModuleValue>>>) -> Result<(usize, u64), &'static str> {
        let held = cache.lock().map_err(|_| "cache poisoned")?;
        let held = held.as_ref().ok_or("absent cache")?;
        assert!(held.opening.is_empty());
        Ok(held.inventory())
    }

    /// Construct a page with no event payload to exercise the directory cache's retention rules.
    fn page(module: &str) -> PlanModuleValue {
        PlanModuleValue {
            module: module.to_owned(),
            functions: Vec::new(),
        }
    }
}

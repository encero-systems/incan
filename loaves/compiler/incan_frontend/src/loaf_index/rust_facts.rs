//! Rust facts admitted by this unit's bounded extractions.

use super::LoafIndex;
use crate::rust_abi_cache::{NativeDeclaration, NativeLookup, RustAbiCache};
use incan_lang::interop::RustItemMetadata;
use std::sync::Arc;

/// One memoized winning lookup with its original declaration retained alongside the shared checker projection.
#[derive(Debug)]
pub(super) struct ResolvedRustFact {
    pub(super) item: Arc<RustItemMetadata>,
    declaration: Option<Arc<NativeDeclaration>>,
}

impl LoafIndex {
    /// Rust metadata for one path, in the ordinary shipped, linked and extracted resolution order.
    pub fn rust_abi_item(&self, path: &str) -> Option<Arc<RustItemMetadata>> {
        self.rust_abi_fact(path, |fact| Arc::clone(&fact.item))
    }

    /// Return the defining origin of the same selected lookup, including on an already resolved path.
    pub fn rust_abi_origin(&self, path: &str) -> Option<Arc<NativeDeclaration>> {
        self.rust_abi_fact(path, |fact| fact.declaration.clone())?
    }

    /// Keep a found declaration and metadata together, rather than trying to infer the source of a memo hit.
    fn rust_abi_fact<T>(&self, path: &str, project: impl FnOnce(&ResolvedRustFact) -> T) -> Option<T> {
        if let Some(resolved) = self.resolved_rust_items.lock().ok()?.get(path) {
            return Some(project(resolved));
        }
        let lookup = self.resolve_rust_fact(
            path,
            |item| NativeLookup::from(item.clone()),
            RustAbiCache::get_with_origin,
        )?;
        let resolved = ResolvedRustFact {
            item: Arc::new(lookup.item),
            declaration: lookup.declaration.map(Arc::new),
        };
        let result = project(&resolved);
        if let Ok(mut items) = self.resolved_rust_items.lock() {
            items.insert(path.to_owned(), resolved);
        }
        Some(result)
    }

    /// Native storage records admitted by this unit's bounded extractions, including the private types those
    /// extractions followed. Publication copies them beside the public types they support.
    pub fn extracted_thread_safety_paths(&self) -> impl Iterator<Item = &str> {
        self.rust_fact_caches
            .iter()
            .flat_map(|cache| cache.thread_safety_paths())
    }
}

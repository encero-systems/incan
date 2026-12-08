//! Rust facts admitted by this unit's bounded extractions.

use super::{LoafIndex, LoafIndexError, LoafNamespace};
use crate::rust_abi_cache::{LibraryDeclarationKey, NativeDeclaration, NativeLookup, RustAbiCache};
use incan_lang::interop::RustItemMetadata;
use std::collections::BTreeSet;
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

    /// Name the same selected Rust definition without rehydrating whole checker items after checking releases them.
    pub fn rust_declaration_identity(&self, path: &str) -> Option<(String, LibraryDeclarationKey)> {
        self.resolve_rust_fact(path, |_| None, RustAbiCache::declaration_identity)?
    }

    /// Report a checker's read while the winning metadata and declaration share the resolution memo entry.
    pub(crate) fn read_rust_abi_item(
        &self,
        path: &str,
        mut observe: impl FnMut(bool, Option<&NativeDeclaration>),
    ) -> Option<Arc<RustItemMetadata>> {
        let item = self.rust_abi_fact(path, |fact| {
            observe(true, fact.declaration.as_deref());
            Arc::clone(&fact.item)
        });
        if item.is_none() {
            observe(false, None);
        }
        item
    }

    /// Record the authority of an already attached item without re-reading its metadata or granting an unrelated
    /// indexed item authority over a checked import.
    pub(crate) fn attached_rust_origin(&self, path: &str, item: &RustItemMetadata) -> Option<Arc<NativeDeclaration>> {
        let resolved = self.resolved_rust_items.lock().ok()?;
        let selected = resolved.get(path)?;
        std::ptr::eq(selected.item.as_ref(), item).then(|| selected.declaration.clone())?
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

    /// Native storage records admitted by this unit's bounded set, including the private types extraction followed.
    /// Publication copies them beside the public types they support.
    pub fn extracted_thread_safety_paths(&self) -> impl Iterator<Item = &str> {
        self.rust_fact_cache
            .iter()
            .flat_map(|cache| cache.thread_safety_paths())
    }

    /// Name the dependency Loaves' published Rust selectors, including those reached through an Incan interface.
    /// Frozen standard inputs use the compiler generation and need no project graph entry.
    pub fn published_rust_record_paths(&self) -> Result<BTreeSet<String>, LoafIndexError> {
        let mut paths = BTreeSet::new();
        for entry in self.entries.values() {
            if matches!(entry.namespace, LoafNamespace::Dependency { .. }) {
                paths.extend(entry.summary()?.rust_paths.iter().cloned());
            }
        }
        Ok(paths)
    }
}

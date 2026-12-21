//! Project a Rust fact through the admitted Loaf's shared lookup and cache.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use incan_lang::interop::RustItemMetadata;

use super::{LoafIndex, LoafIndexError, LoafNamespace};
use crate::rust_abi_cache::{RustAbiCache, RustAbiCacheError, RustTypeAliasLookup};

impl LoafIndex {
    /// Alias-only Rust metadata for `canonical_path`, following the full-item lookup order without expanding a cache
    /// record's methods, trait implementations, fields or variants.
    ///
    /// A full item already resolved for another purpose remains the authority. Otherwise, encoded caches project the
    /// two alias fields directly and create no parallel memo or second metadata table.
    pub(crate) fn rust_type_alias(&self, canonical_path: &str) -> Option<RustTypeAliasLookup> {
        self.rust_type_alias_with(canonical_path, |path, id| self.preferred_rust_type(path, id))
    }

    /// Read an alias through the same memo and lookup order using a caller-owned type projection.
    pub(super) fn rust_type_alias_with(
        &self,
        canonical_path: &str,
        select: impl for<'a> Fn(&'a str, crate::rust_abi_cache::RustTypeIdentity) -> Option<std::borrow::Cow<'a, str>>,
    ) -> Option<RustTypeAliasLookup> {
        if let Some(resolved) = self.resolved_rust_items.lock().ok()?.projected.get(canonical_path) {
            return Some(RustTypeAliasLookup::from_item(&resolved.item));
        }
        self.resolve_rust_fact(canonical_path, RustTypeAliasLookup::from_item, |cache, path| {
            cache.get_type_alias_with_type_projection(path, &select)
        })
    }

    /// Resolve one projection through the common Rust-fact lookup order, without adding a parallel memo or provider
    /// traversal. A private indexed snapshot belongs to its producer's closure, where visible paths and
    /// implementations can differ from the unit's. For a crate the unit declares, only explicit dependency reexports
    /// precede the unit's own caches and extraction. A checked metadata extraction can attest current imports from
    /// a build that also contained unavailable crates. Its contents cannot answer for those roots.
    pub(super) fn resolve_rust_fact<T>(
        &self,
        canonical_path: &str,
        project_item: impl Fn(&RustItemMetadata) -> T,
        mut read_cache: impl FnMut(&Arc<RustAbiCache>, &str) -> Result<Option<T>, RustAbiCacheError>,
    ) -> Option<T> {
        let owner = canonical_path.strip_prefix("dyn ").unwrap_or(canonical_path);
        let root = owner.split("::").next().unwrap_or(owner);
        let declared = self.declared_rust_crates.contains(root);
        let shipping = || {
            self.entries
                .values()
                .filter(move |entry| !(declared && matches!(entry.namespace, LoafNamespace::Standard { .. })))
        };
        // A Loaf whose demand fails is skipped here; `validate_demands` reports its retained failure.
        for entry in shipping().filter(|entry| entry.summary().is_ok_and(|s| s.rust_paths.contains(canonical_path))) {
            match entry.rust_abi_cache() {
                Ok(Some(cache)) => {
                    if let Some(item) = self.cache_fact(read_cache(&cache, canonical_path), || entry.dir.clone()) {
                        return Some(item);
                    }
                    continue;
                }
                Ok(None) => {}
                Err(error) => {
                    let _ = self.rust_abi_failure.set(error);
                    continue;
                }
            }
            let Ok(entry) = entry.demand() else {
                continue;
            };
            if let Some(item) = entry
                .artifact
                .manifest
                .rust_abi
                .as_ref()
                .and_then(|abi| abi.get(canonical_path))
            {
                return Some(project_item(item));
            }
        }
        // A path no summary names may still be in any shipped cache; each is read by its summary's digest, so the
        // lookup demands no manifest. An unreadable cache is retained like an unreadable fact.
        for entry in shipping().filter(|entry| !declared && entry.summary().is_ok_and(|s| s.rust_abi_cache)) {
            let cache = match entry.rust_abi_cache() {
                Ok(Some(cache)) => cache,
                Ok(None) => continue,
                Err(error) => {
                    let _ = self.rust_abi_failure.set(error);
                    continue;
                }
            };
            if let Some(item) = self.cache_fact(read_cache(&cache, canonical_path), || entry.dir.clone()) {
                return Some(item);
            }
        }
        for binding in &self.rust_abi_caches {
            if declared && binding.library.as_deref().is_some_and(|library| library != root) {
                continue;
            }
            let cache = &binding.cache;
            if let Some(item) = self.cache_fact(read_cache(cache, canonical_path), || {
                cache
                    .source_path()
                    .map_or_else(|| PathBuf::from("toolchain Rust records"), Path::to_path_buf)
            }) {
                return Some(item);
            }
        }
        if !self.unadmitted_rust.contains_key(root)
            && let Some(cache) = &self.rust_fact_cache
            && let Some(item) = self.cache_fact(read_cache(cache, canonical_path), || {
                cache
                    .source_path()
                    .map_or_else(|| PathBuf::from("selected Rust records"), Path::to_path_buf)
            })
        {
            return Some(item);
        }
        #[cfg(test)]
        if let Some(item) = self.rust_facts.get(canonical_path) {
            return Some(project_item(item));
        }
        None
    }

    /// Admit one projected cache read while retaining a failure for [`Self::validate_demands`].
    pub(super) fn cache_fact<T>(
        &self,
        result: Result<Option<T>, RustAbiCacheError>,
        origin: impl FnOnce() -> PathBuf,
    ) -> Option<T> {
        match result {
            Ok(item) => item,
            Err(failure) => {
                let _ = self.rust_abi_failure.set(LoafIndexError::Unreadable {
                    path: origin(),
                    reason: failure.to_string(),
                });
                None
            }
        }
    }
}

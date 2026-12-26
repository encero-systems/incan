//! Rust facts admitted by this unit's bounded extractions.

use super::{
    LoafIndex, LoafIndexError, LoafNamespace, RustLookupCapture, RustLookupError, RustLookupWitness, RustWitnessError,
};
use crate::rust_abi_cache::{
    CheckedImplementations, LibraryDeclarationKey, NativeDeclaration, NativeLookup, RustAbiCache, RustPublicRoot,
    RustSignatureView, RustTypeIdentity, select_rust_type, type_paths,
};
use incan_lang::interop::metadata::{
    rust_lookup_is_frozen, rust_reexport_key, rust_reexport_owner, rust_type_alias_key, rust_type_alias_owner,
};
use incan_lang::interop::{RustItemKind, RustItemMetadata, rust_thread_safety_key};
use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

/// One admitted cache and the native receipt namespace that may answer separately declared paths.
#[derive(Clone, Debug)]
pub(super) struct BoundRustAbi {
    pub(super) cache: Arc<RustAbiCache>,
    pub(super) library: Option<String>,
    /// Receipt path as selected by Oven, retaining its native publication directory.
    pub(super) receipt: Option<std::path::PathBuf>,
    /// Aliases whose exact artifacts share this receipt's native publication.
    pub(super) aliases: Vec<String>,
}

impl BoundRustAbi {
    /// Match a published Rust ABI receipt to an archive in the same native publication view.
    fn names_artifact(&self, artifact: &Path) -> bool {
        let Some(directory) = self.receipt.as_deref().and_then(Path::parent) else {
            return false;
        };
        let Some(library) = self.library.as_deref() else {
            return false;
        };
        let Some(leaf) = artifact.file_name().and_then(|leaf| leaf.to_str()) else {
            return false;
        };
        Some(directory) == artifact.parent()
            && leaf
                .strip_prefix("lib")
                .and_then(|stem| stem.strip_prefix(library))
                .is_some_and(|suffix| suffix.starts_with(['-', '.']))
    }
}

/// One memoized winning lookup with its original declaration retained alongside the shared checker projection.
#[derive(Debug)]
pub(super) struct ResolvedRustFact {
    pub(super) item: Arc<RustItemMetadata>,
    declaration: Option<Arc<NativeDeclaration>>,
    public_type: Option<String>,
    projected_signature: bool,
}

/// Decoded items shared by every checker in this compilation and released together after checking.
#[derive(Debug, Default)]
pub(super) struct ResolvedRustItems {
    /// Direct lookups use the unit's provider order and project names for its native bindings.
    pub(super) projected: HashMap<String, ResolvedRustFact>,
    /// The paths a direct lookup found in no provider. A provider added later releases them with every other answer.
    absent: HashSet<String>,
    /// Implementation rows shared by the direct metadata projections of this unit.
    implementations: CheckedImplementations,
    /// An explicit re-export keeps its producer's spelling. The selected Loaf key and path jointly name the item.
    reexports: HashMap<String, HashMap<String, ResolvedRustFact>>,
}

impl ResolvedRustFact {
    /// Fingerprint the authenticated native values already held by this resolver entry.
    fn witness(&self, path: &str) -> Result<RustLookupWitness, RustWitnessError> {
        RustLookupWitness::item(path, &self.item, self.declaration.as_deref(), self.projected_signature)
    }
}

/// Return only a changed spelling, which lets the metadata reader keep its original text otherwise.
fn projected_rust_type<'a>(
    path: &'a str,
    identity: RustTypeIdentity,
    roots: impl Iterator<Item = (&'a str, &'a RustPublicRoot)>,
) -> Option<String> {
    match select_rust_type(path, identity, roots)? {
        std::borrow::Cow::Owned(path) => Some(path),
        std::borrow::Cow::Borrowed(_) => None,
    }
}

impl LoafIndex {
    /// Share the unprojected ABI item shipped by the exact Loaf defining this public Rust re-export.
    pub(crate) fn indexed_rust_reexport(&self, key: &str, path: &str) -> Option<Arc<RustItemMetadata>> {
        let entry = self.entries.get(key)?;
        let mut items = self.resolved_rust_items.lock().ok()?;
        if let Some(item) = items.reexports.get(key).and_then(|items| items.get(path)) {
            return Some(Arc::clone(&item.item));
        }
        let cache = match entry.indexed_rust_reexports() {
            Ok(cache) => cache?,
            Err(error) => {
                self.demands.rust(error);
                return None;
            }
        };
        let lookup = self.cache_fact(cache.get_with_origin(path, self), || entry.dir.clone())?;
        let item = Arc::new(lookup.item);
        let fact = ResolvedRustFact {
            item: Arc::clone(&item),
            declaration: lookup.declaration.map(Arc::new),
            public_type: lookup.public_type,
            projected_signature: lookup.defining_kind.is_some(),
        };
        if !self.demands.trial_refused() {
            items
                .reexports
                .entry(key.to_owned())
                .or_default()
                .insert(path.to_owned(), fact);
        }
        Some(item)
    }

    /// Select public type names through the native bindings in this exact unit description.
    pub fn bind_rust_crates<'a>(&mut self, crates: impl IntoIterator<Item = (&'a str, &'a Path)>) {
        let crates = crates.into_iter().collect::<Vec<_>>();
        self.bound_rust_crates = crates.iter().map(|(name, _)| (*name).to_owned()).collect();
        for binding in &mut self.rust_abi_caches {
            binding.aliases = crates
                .iter()
                .filter(|(_, artifact)| binding.names_artifact(artifact))
                .map(|(alias, _)| (*alias).to_owned())
                .collect();
        }
        self.forget_resolved_rust_items();
    }

    /// Keep a linked library's receipt name alongside its canonical shared cache handle. The canonical payload
    /// filename may be a digest. A library's private API observations grant no authority over another declared crate.
    pub fn admit_rust_abi_cache(&mut self, path: &Path) -> Result<(), LoafIndexError> {
        let cache = Self::read_rust_abi_cache(path)?;
        // A graph's set describes one library, the crate its publication is named for.
        let library = crate::rust_abi_cache::is_graph_fact_set(path).then(|| cache.publication_name().to_owned());
        let receipt = library.as_ref().map(|_| path.to_owned());
        self.rust_abi_caches.push(BoundRustAbi {
            cache,
            library,
            receipt,
            aliases: Vec::new(),
        });
        self.forget_resolved_rust_items();
        Ok(())
    }

    /// Identify declared native roots already represented by a completed library publication.
    pub fn has_linked_rust_abi(&self, root: &str) -> bool {
        self.rust_abi_caches
            .iter()
            .any(|binding| binding.library.as_deref() == Some(root))
    }

    /// Rust metadata for one path, in the ordinary shipped, linked and extracted resolution order.
    pub fn rust_abi_item(&self, path: &str) -> Option<Arc<RustItemMetadata>> {
        self.rust_abi_fact(path, |fact| Arc::clone(&fact.item))
    }

    /// Check whether an admitted set indexes this storage selector without decoding its payload until checking reads
    /// it.
    pub fn has_rust_thread_safety(&self, owner: &str) -> bool {
        self.resolve_rust_fact(
            &rust_thread_safety_key(owner),
            |item| matches!(item.kind, RustItemKind::ThreadSafety(_)),
            |cache, path| Ok(cache.contains(path).then_some(true)),
        )
        .unwrap_or(false)
    }

    /// Return the defining origin of the same selected lookup, including on an already resolved path.
    pub fn rust_abi_origin(&self, path: &str) -> Option<Arc<NativeDeclaration>> {
        self.rust_abi_fact(path, |fact| fact.declaration.clone())?
    }

    /// Read names exported by the native bindings of this unit. A Rust dependency answers for its own public
    /// tree independently of whether that crate supplied any of the unit's imported declarations.
    pub fn rust_public_roots(&self) -> impl Iterator<Item = (&str, &RustPublicRoot)> {
        let linked = self
            .rust_abi_caches
            .iter()
            .filter_map(|binding| {
                if binding.aliases.is_empty() {
                    return None;
                }
                let library = binding.library.as_deref()?;
                let names = self.cache_fact(binding.cache.type_names(self), || cache_origin(&binding.cache))?;
                let root = names.roots.get(library)?;
                Some(binding.aliases.iter().map(move |alias| (alias.as_str(), root)))
            })
            .flatten();
        let acquired = self.rust_fact_cache.iter().flat_map(|cache| {
            self.cache_fact(cache.type_names(self), || cache_origin(cache))
                .into_iter()
                .flat_map(|names| &names.roots)
                .filter(|(root, _)| self.bound_rust_crates.contains(root.as_str()))
                .map(|(root, paths)| (root.as_str(), paths))
        });
        linked.chain(acquired)
    }

    /// Find a public name of the exact native definition without changing its declaration identity.
    pub fn select_rust_type(&self, path: &str, identity: RustTypeIdentity) -> Option<String> {
        projected_rust_type(path, identity, self.rust_public_roots())
    }

    /// Keep a witnessed defining name when this unit binds it, or select its public re-export.
    pub(super) fn preferred_rust_type<'a>(&self, path: &'a str, identity: RustTypeIdentity) -> Option<Cow<'a, str>> {
        select_rust_type(path, identity, self.rust_public_roots())
    }

    /// An already projected default can enter explicit storage only through roots this unit can link.
    pub(crate) fn rust_default_roots_bound(&self, display: &str) -> bool {
        type_paths(display).all(|(_, path)| {
            path.trim_start_matches("::").split_once("::").is_none_or(|(root, _)| {
                matches!(root, "std" | "core" | "alloc") || self.bound_rust_crates.contains(root)
            })
        })
    }

    /// Observe the nominal type identities of a selected declaration when planning its bounded extraction.
    pub fn observe_rust_type_names(&self, path: &str, observe: impl Fn(&str, RustTypeIdentity)) {
        self.resolve_rust_fact(
            path,
            |_| (),
            |cache, path| {
                cache
                    .get_with_type_projection(
                        path,
                        |path, id| {
                            observe(path, id);
                            None
                        },
                        RustSignatureView::Metadata,
                        self,
                    )
                    .map(|lookup| lookup.map(|_| ()))
            },
        );
    }

    /// Read the winning checker projections and defining signatures for one publication. The batch shares the
    /// exact unit's public root inventory, opened when its first projected type needs a route.
    pub fn rust_abi_records<'a>(
        &'a self,
        paths: impl IntoIterator<Item = &'a str>,
    ) -> impl Iterator<Item = (&'a str, Option<NativeLookup>)> {
        let roots = OnceCell::new();
        paths.into_iter().map(move |path| {
            let item = self.resolve_rust_fact(
                path,
                |item| NativeLookup::from(item.clone()),
                |cache, path| {
                    cache.get_with_type_projection(
                        path,
                        |name, id| {
                            let roots = roots.get_or_init(|| self.rust_public_roots().collect::<Vec<_>>());
                            select_rust_type(name, id, roots.iter().copied())
                        },
                        RustSignatureView::Publication,
                        self,
                    )
                },
            );
            (path, item)
        })
    }

    /// Name the same selected Rust definition without rehydrating whole checker items after checking releases them.
    pub fn rust_declaration_identity(&self, path: &str) -> Option<(String, LibraryDeclarationKey)> {
        self.resolve_rust_fact(path, |_| None, |cache, path| cache.declaration_identity(path))?
    }

    /// Bind publication evidence before checking. A retry supplies the same capture under the same Rust inputs.
    pub fn capture_rust_lookup_witnesses(&mut self, capture: &RustLookupCapture) {
        self.rust_witnesses = Some(capture.clone());
        self.forget_resolved_rust_items();
    }

    /// Borrow the evidence already collected by checking. Restored owner rows may refer to a prior graph witness.
    pub fn observed_rust_lookup(&self, selector: &str) -> Result<Option<Arc<RustLookupWitness>>, RustLookupError> {
        self.demands
            .observe(self.rust_witnesses.as_ref(), |capture| {
                let witnesses = capture.0.lock().map_err(|_| RustLookupError::Unavailable {
                    selector: selector.to_owned(),
                })?;
                witnesses
                    .get(selector)
                    .cloned()
                    .transpose()
                    .map_err(|source| RustLookupError::Witness {
                        selector: selector.to_owned(),
                        source,
                    })
            })
            .unwrap_or(Ok(None))
    }

    /// Capture the proof of a candidate-produced memo so a later consumer can witness its exact shared answer.
    pub(crate) fn retain_candidate_witnesses<'a>(
        &self,
        selectors: impl Iterator<Item = &'a str>,
    ) -> Option<RustLookupCapture> {
        self.demands
            .observe(self.rust_witnesses.as_ref(), |capture| capture.select(selectors))
            .flatten()
    }

    /// Publish memo witnesses through the active demand sink, without re-reading the Rust declarations.
    pub(crate) fn replay_candidate_witnesses(&self, witnesses: &RustLookupCapture) {
        self.demands
            .observe(self.rust_witnesses.as_ref(), |capture| capture.replay(witnesses));
    }

    /// A memo reached after a candidate refusal has no reusable proof of lookup precedence.
    pub(crate) fn candidate_rust_read_refused(&self) -> bool {
        self.demands.trial_refused()
    }

    /// Revalidate exact graph selectors, sharing the bound root inventory for one preparation.
    pub fn validate_rust_lookups<'a>(
        &'a self,
        selectors: impl IntoIterator<Item = &'a str>,
    ) -> impl Iterator<Item = (&'a str, Result<Arc<RustLookupWitness>, RustLookupError>)> {
        let roots = OnceCell::new();
        selectors.into_iter().map(move |selector| {
            let witness = self.validate_rust_lookup(selector, |path, id| {
                select_rust_type(
                    path,
                    id,
                    roots
                        .get_or_init(|| self.rust_public_roots().collect::<Vec<_>>())
                        .iter()
                        .copied(),
                )
            });
            (selector, witness)
        })
    }

    /// Resolve a previous graph's selector through the same authority and projection as a live checker read.
    fn validate_rust_lookup(
        &self,
        selector: &str,
        select: impl for<'a> Fn(&'a str, RustTypeIdentity) -> Option<Cow<'a, str>>,
    ) -> Result<Arc<RustLookupWitness>, RustLookupError> {
        if let Some(path) = rust_type_alias_owner(selector) {
            self.read_rust_type_alias_with(path, &select);
        } else if let Some((library, path)) = rust_reexport_owner(selector) {
            if let Some(item) = self.indexed_rust_reexport(library, path) {
                self.read_attached_rust_item(path, &item, |_, _, _| {});
            } else {
                let _ = self.witness_rust_lookup(selector, || Ok(RustLookupWitness::default()));
            }
        } else {
            self.read_rust_abi_item_with(selector, |_, _, _| {}, &select);
        }
        self.observed_rust_lookup(selector)?
            .ok_or_else(|| RustLookupError::Missing {
                selector: selector.to_owned(),
            })
    }

    /// Report a checker's read while the winning metadata and declaration share the resolution memo entry.
    pub(crate) fn read_rust_abi_item(
        &self,
        path: &str,
        observe: impl FnMut(bool, Option<&NativeDeclaration>, Option<&RustLookupWitness>),
    ) -> Option<Arc<RustItemMetadata>> {
        self.read_rust_abi_item_with(path, observe, |path, id| self.preferred_rust_type(path, id))
    }

    /// Witness a checked read using the caller's bound name selection.
    fn read_rust_abi_item_with(
        &self,
        path: &str,
        mut observe: impl FnMut(bool, Option<&NativeDeclaration>, Option<&RustLookupWitness>),
        select: impl for<'a> Fn(&'a str, RustTypeIdentity) -> Option<Cow<'a, str>>,
    ) -> Option<Arc<RustItemMetadata>> {
        let item = self.rust_abi_fact_with(path, select, |fact| {
            let witness = self.witness_rust_lookup(path, || fact.witness(path));
            observe(true, fact.declaration.as_deref(), witness.as_deref());
            Arc::clone(&fact.item)
        });
        if item.is_none() {
            let witness = self.witness_rust_lookup(path, || Ok(RustLookupWitness::default()));
            observe(false, None, witness.as_deref());
        }
        item
    }

    /// The attached declaration of a type for which no public name route of this unit selects a carrier. This unit's
    /// signatures then display the declaration's own definition, whatever name the publishing Loaf displayed.
    pub(crate) fn unselected_rust_type_origin(
        &self,
        path: &str,
        item: &RustItemMetadata,
    ) -> Option<Arc<NativeDeclaration>> {
        let resolved = self.resolved_rust_items.lock().ok()?;
        let fact = resolved.projected.get(path)?;
        (std::ptr::eq(fact.item.as_ref(), item) && fact.public_type.is_none()).then(|| fact.declaration.clone())?
    }

    /// Record the authority of an already attached item without re-reading its metadata or granting an unrelated
    /// indexed item authority over a checked import.
    pub(crate) fn attached_rust_origin(&self, path: &str, item: &RustItemMetadata) -> Option<Arc<NativeDeclaration>> {
        let resolved = self.resolved_rust_items.lock().ok()?;
        let selected = resolved.projected.get(path)?;
        std::ptr::eq(selected.item.as_ref(), item).then(|| selected.declaration.clone())?
    }

    /// Witness a symbol's exact attached winner. Explicit Loaf re-exports carry their own resolver scope.
    pub(crate) fn read_attached_rust_item(
        &self,
        path: &str,
        item: &RustItemMetadata,
        observe: impl FnOnce(&str, Option<&NativeDeclaration>, Option<&RustLookupWitness>),
    ) {
        let Ok(resolved) = self.resolved_rust_items.lock() else {
            return observe(path, None, None);
        };
        let names_item = |fact: &&ResolvedRustFact| std::ptr::eq(fact.item.as_ref(), item);
        for selector in [path, item.canonical_path.as_str()] {
            if let Some(fact) = resolved.projected.get(selector).filter(names_item) {
                let witness = self.witness_rust_lookup(selector, || fact.witness(selector));
                return observe(selector, fact.declaration.as_deref(), witness.as_deref());
            }
        }
        for (library, exported) in &resolved.reexports {
            for candidate in [path, item.canonical_path.as_str()] {
                if let Some(fact) = exported.get(candidate).filter(names_item) {
                    let selector = rust_reexport_key(library, candidate);
                    let witness = self.witness_rust_lookup(&selector, || fact.witness(&selector));
                    return observe(&selector, fact.declaration.as_deref(), witness.as_deref());
                }
            }
        }
        observe(path, None, None);
    }

    /// Witness the cheap alias projection without decoding any candidate methods or implementations.
    pub(crate) fn read_rust_type_alias(&self, path: &str) -> Option<crate::rust_abi_cache::RustTypeAliasLookup> {
        self.read_rust_type_alias_with(path, |path, id| self.preferred_rust_type(path, id))
    }

    /// Witness the alias projection using the caller's bound name selection.
    fn read_rust_type_alias_with(
        &self,
        path: &str,
        select: impl for<'a> Fn(&'a str, RustTypeIdentity) -> Option<Cow<'a, str>>,
    ) -> Option<crate::rust_abi_cache::RustTypeAliasLookup> {
        let alias = self.rust_type_alias_with(path, select);
        if self.rust_witnesses.is_some() && !rust_lookup_is_frozen(path) {
            let _ = self.witness_rust_lookup(&rust_type_alias_key(path), || RustLookupWitness::alias(alias.as_ref()));
        }
        alias
    }

    /// Retain the answer alongside the first exact read; repeat reads share its compact witness.
    fn witness_rust_lookup(
        &self,
        selector: &str,
        witness: impl FnOnce() -> Result<RustLookupWitness, RustWitnessError>,
    ) -> Option<Arc<RustLookupWitness>> {
        if rust_lookup_is_frozen(selector) {
            return None;
        }
        self.demands
            .observe(self.rust_witnesses.as_ref(), |capture| {
                let mut witnesses = capture.0.lock().ok()?;
                if let Some(retained) = witnesses.get(selector) {
                    return retained.as_ref().ok().cloned();
                }
                let retained = witness().map(Arc::new);
                let observed = retained.as_ref().ok().cloned();
                witnesses.insert(selector.to_owned(), retained);
                observed
            })
            .flatten()
    }

    /// Read the already witnessed carrier of a selected native type without another ABI lookup, when it differs
    /// from `path`.
    pub(crate) fn projected_rust_type_name(&self, path: &str) -> Option<String> {
        self.resolved_rust_items
            .lock()
            .ok()?
            .projected
            .get(path)?
            .public_type
            .clone()
            .filter(|selected| selected != path)
    }

    /// Keep a found declaration and metadata together, rather than trying to infer the source of a memo hit.
    fn rust_abi_fact<T>(&self, path: &str, project: impl FnOnce(&ResolvedRustFact) -> T) -> Option<T> {
        self.rust_abi_fact_with(path, |path, id| self.preferred_rust_type(path, id), project)
    }

    /// Resolve and memoize the ordinary native fact using the caller's bound name selection.
    fn rust_abi_fact_with<T>(
        &self,
        path: &str,
        select: impl for<'a> Fn(&'a str, RustTypeIdentity) -> Option<Cow<'a, str>>,
        project: impl FnOnce(&ResolvedRustFact) -> T,
    ) -> Option<T> {
        let keep_signature = self.rust_witnesses.is_some() && !rust_lookup_is_frozen(path);
        let mut items = self.resolved_rust_items.lock().ok()?;
        if let Some(resolved) = items.projected.get(path) {
            return Some(project(resolved));
        }
        if items.absent.contains(path) {
            return None;
        }
        let lookup = self.resolve_rust_fact(
            path,
            |item| NativeLookup::from(item.clone()),
            |cache, path| {
                if !cache.answers(path) {
                    return Ok(None);
                }
                let templates = items.implementations.for_reader(cache);
                let view = if keep_signature {
                    RustSignatureView::Witness(templates)
                } else {
                    RustSignatureView::Checking(templates)
                };
                cache.get_with_type_projection(path, &select, view, self)
            },
        );
        // An absence after a refused trial read is not shared, as an answer isn't.
        let Some(lookup) = lookup else {
            if !self.demands.trial_refused() {
                items.absent.insert(path.to_owned());
            }
            return None;
        };
        let resolved = ResolvedRustFact {
            item: Arc::new(lookup.item),
            declaration: lookup.declaration.map(Arc::new),
            public_type: lookup.public_type,
            projected_signature: lookup.defining_kind.is_some(),
        };
        let result = project(&resolved);
        if !self.demands.trial_refused() {
            items.projected.insert(path.to_owned(), resolved);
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

    /// Retain the native storage selected by public Rust type re-exports, including any parts already supplied by a
    /// linked cache. Consumers of the Loaf may use those types without declaring the native crate themselves.
    pub fn reexported_thread_safety_paths<'a>(
        &self,
        public_paths: impl IntoIterator<Item = &'a str>,
        visited: &mut BTreeSet<String>,
    ) -> BTreeSet<String> {
        let mut pending = BTreeSet::new();
        for path in public_paths.into_iter().filter(|path| !rust_lookup_is_frozen(path)) {
            let Some(item) = self.rust_abi_item(path) else {
                continue;
            };
            if let RustItemKind::Type(info) = &item.kind {
                if let Some(target) = &info.alias_target {
                    pending.extend(type_paths(target).map(|(_, path)| path.to_owned()));
                } else {
                    pending.insert(item.definition_path.as_deref().unwrap_or(path).to_owned());
                }
            }
        }
        let mut selected = BTreeSet::new();
        while let Some(path) = pending.pop_first() {
            if rust_lookup_is_frozen(&path) || !visited.insert(path.clone()) {
                continue;
            }
            let selector = rust_thread_safety_key(&path);
            let Some(record) = self.rust_abi_item(&selector) else {
                continue;
            };
            let RustItemKind::ThreadSafety(storage) = &record.kind else {
                continue;
            };
            selected.insert(selector);
            let predicates = storage
                .implementations
                .iter()
                .flat_map(|implementation| implementation.template.bounds.iter().map(|bound| &bound.self_type));
            let types = storage
                .parts
                .iter()
                .flatten()
                .chain(storage.type_param_defaults.iter().flatten())
                .chain(predicates);
            pending.extend(types.flat_map(|display| type_paths(display).map(|(_, path)| path.to_owned())));
        }
        selected
    }

    /// Name the dependency Loaves' published Rust selectors, including those reached through an Incan interface.
    /// Frozen standard inputs use the compiler generation and need no project graph entry. The set is built once per
    /// inventory: every unit's clone of this index shares it.
    pub fn published_rust_record_paths(&self) -> Result<Arc<BTreeSet<String>>, LoafIndexError> {
        if let Some(paths) = self.published_rust_paths.get() {
            return Ok(Arc::clone(paths));
        }
        let mut paths = BTreeSet::new();
        for entry in self.entries.values() {
            if matches!(entry.namespace, LoafNamespace::Dependency { .. }) {
                paths.extend(entry.summary()?.rust_paths.iter().cloned());
            }
        }
        Ok(Arc::clone(self.published_rust_paths.get_or_init(|| Arc::new(paths))))
    }
}

/// Locate a naming-record refusal at its cache, including in-memory compiler facts.
fn cache_origin(cache: &RustAbiCache) -> std::path::PathBuf {
    cache.source_path().to_path_buf()
}

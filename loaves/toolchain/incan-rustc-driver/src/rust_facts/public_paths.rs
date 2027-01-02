//! Keep the defining spelling in published signatures and record the public paths a dependent can bind.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::rc::Rc;

use incan_frontend::rust_abi_cache::{RustPublicRoot, RustTypeIdentity, RustTypeNames, select_rust_type};
use rustc_data_structures::unord::UnordSet;
use rustc_hir::def::DefKind;
use rustc_hir::def_id::{CrateNum, DefId, DefPathHash, LOCAL_CRATE, StableCrateId};
use rustc_middle::ty::{self, Ty, TyCtxt};
use rustc_session::cstore::ExternCrateSource;

thread_local! {
    /// Public paths by stable definition identity, filled one crate at a time. Stable identities stay valid across
    /// the facts sessions of one process.
    static PUBLIC_PATHS: RefCell<PublicPaths> = RefCell::new(PublicPaths::default());
    static LOCAL_EXPORT_PATHS: RefCell<Option<LocalPaths>> = const { RefCell::new(None) };
}

#[derive(Default)]
struct LocalPaths {
    local: HashMap<DefId, String>,
    /// Validate each rendered spelling once against this extraction's exact rustc bindings.
    resolved: HashMap<String, Option<DefId>>,
    repeated_reads: usize,
    definitions: BTreeMap<String, RustTypeIdentity>,
    ambiguous: HashSet<String>,
    duplicate_crate_names: HashSet<u64>,
    distinct: BTreeMap<RustTypeIdentity, String>,
    /// The standard crates this crate imports by name, read once for the extraction's fixed bindings.
    standard: Option<Rc<[StandardImport]>>,
}

/// A standard crate imported by an authored `extern crate` item.
struct StandardImport {
    /// Where the item sits in the importing crate, as rustc prints it: `producer::std`.
    bound: String,
    /// The crate's own name: `std`.
    name: String,
}

/// Scope the producer's public re-exports to its extraction. Session-local definition IDs cannot escape this pass.
pub(super) struct LocalExportPaths(Option<LocalPaths>);

impl LocalExportPaths {
    /// Name a published nominal by the shortest public lookup this record set can answer.
    pub(super) fn enter(tcx: TyCtxt<'_>, entries: &[(String, DefId)]) -> Self {
        Self::enter_paths(tcx, entries.iter().map(|(path, def)| (path.as_str(), *def)))
    }

    /// Public-tree naming considers binding visibility independently of the resolved definition's visibility.
    pub(super) fn enter_public(tcx: TyCtxt<'_>, entries: &[super::crate_discovery::PublicItem]) -> Self {
        Self::enter_paths(
            tcx,
            entries
                .iter()
                .filter(|entry| entry.source_visible)
                .map(|entry| (entry.path.as_str(), entry.definition)),
        )
    }

    /// Share the naming policy between checked mixed headers and a Rust crate's public-tree observations.
    fn enter_paths<'a>(tcx: TyCtxt<'_>, entries: impl Iterator<Item = (&'a str, DefId)>) -> Self {
        let mut paths = LocalPaths::default();
        for (path, def) in entries {
            if !def.is_local() || !nominal_kind(tcx.def_kind(def)) || super::resolve(tcx, path, false) != Some(def) {
                continue;
            }
            let selected = paths.local.entry(def).or_insert_with(|| path.to_owned());
            if (path.len(), path) < (selected.len(), selected.as_str()) {
                path.clone_into(selected);
            }
        }
        Self(LOCAL_EXPORT_PATHS.with(|current| current.replace(Some(paths))))
    }

    /// Retain defining spellings. A bounded consumer request also knows when the same crate name identifies
    /// multiple compiled crates, so an already valid public spelling can keep their metadata distinct.
    pub(super) fn bounded(consumer: Option<TyCtxt<'_>>) -> Self {
        let mut paths = LocalPaths::default();
        if let Some(tcx) = consumer {
            let mut names = HashMap::new();
            for &krate in tcx.crates(()) {
                let id = tcx.stable_crate_id(krate).as_u64();
                if let Some(other) = names.insert(tcx.crate_name(krate), id) {
                    paths.duplicate_crate_names.extend([other, id]);
                }
            }
        }
        Self(LOCAL_EXPORT_PATHS.with(|current| current.replace(Some(paths))))
    }

    /// Resolve types from coexisting versions against the same witnessed bindings as other consumer projections.
    /// Keep a distinct spelling in the bounded facts before textual types from the two versions can collide.
    pub(super) fn distinguish_crate_versions<'a>(&self, roots: impl Iterator<Item = (&'a str, &'a RustPublicRoot)>) {
        LOCAL_EXPORT_PATHS.with_borrow_mut(|current| {
            let Some(paths) = current.as_mut().filter(|paths| !paths.duplicate_crate_names.is_empty()) else {
                return;
            };
            let roots = roots.collect::<Vec<_>>();
            let identities = roots
                .iter()
                .flat_map(|(_, root)| root.paths.keys().copied())
                .filter(|identity| paths.duplicate_crate_names.contains(&identity.crate_id))
                .collect::<std::collections::BTreeSet<_>>();
            for identity in identities {
                if let Some(selected) = select_rust_type("", identity, roots.iter().copied()) {
                    paths.distinct.insert(identity, selected.into_owned());
                }
            }
        });
    }

    /// Keep the recorded definitions independent of the public roots selected by this extraction.
    pub(super) fn type_names(&self, roots: BTreeMap<String, RustPublicRoot>) -> RustTypeNames {
        let definitions = LOCAL_EXPORT_PATHS.with_borrow_mut(|current| {
            current
                .as_mut()
                .map(|paths| {
                    tracing::debug!(
                        target: "incan::invocation",
                        resolved_spellings = paths.resolved.len(),
                        reused_resolutions = paths.repeated_reads,
                        "Rust extraction public path resolutions",
                    );
                    std::mem::take(&mut paths.definitions)
                })
                .unwrap_or_default()
        });
        RustTypeNames { definitions, roots }
    }
}

impl Drop for LocalExportPaths {
    /// Restore the previous naming scope before the observer leaves its rustc session.
    fn drop(&mut self) {
        LOCAL_EXPORT_PATHS.with(|current| current.replace(self.0.take()));
    }
}

/// Mark the ordinary observer's final use of public-name lookup data, including names earlier checks populated.
/// The memo remains available throughout observation and is released before LLVM begins; other extraction routes
/// keep their existing process memo.
#[must_use = "keep the guard until the observation's last public-name lookup"]
pub(crate) struct ObservationPaths;

impl ObservationPaths {
    /// Keep already-computed paths reusable until the ordinary observer has staged all its output.
    pub(crate) fn enter() -> Self {
        Self
    }
}

impl Drop for ObservationPaths {
    /// Drop the completed memo, including its backing allocations, before the free-heap boundary runs.
    fn drop(&mut self) {
        PUBLIC_PATHS.with_borrow_mut(std::mem::take);
    }
}

/// The crates already walked and the shortest public path found for each of their nominals.
#[derive(Default)]
struct PublicPaths {
    walked: HashSet<StableCrateId>,
    paths: HashMap<DefPathHash, String>,
}

impl PublicPaths {
    /// Record each nominal owned by this crate under its shortest public path through the defining root.
    fn walk(&mut self, tcx: TyCtxt<'_>, krate: CrateNum) {
        if !self.walked.insert(tcx.stable_crate_id(krate)) {
            return;
        }
        walk_public(tcx, tcx.crate_name(krate).to_string(), krate, false, |def, path| {
            self.paths.insert(tcx.def_path_hash(def), path);
        });
    }
}

/// Walk public modules breadth-first through re-exports, visiting each module and type at most once per root. A shared
/// name grants no public route when it exports distinct nominal definitions.
fn walk_public(
    tcx: TyCtxt<'_>,
    root: String,
    krate: CrateNum,
    follow_reexports: bool,
    mut record: impl FnMut(DefId, String),
) {
    let root_def = krate.as_def_id();
    let mut pending = VecDeque::from([(root, root_def)]);
    let mut visited = HashSet::from([root_def]);
    while let Some((path, module)) = pending.pop_front() {
        let mut children = super::crate_discovery::module_children(tcx, module)
            .iter()
            .filter(|child| child.vis.is_public() && child.ident.name != rustc_span::kw::Underscore)
            .filter_map(|child| Some((child.ident.name.as_str(), child.res.opt_def_id()?)))
            .filter(|(_, def)| follow_reexports || def.krate == krate)
            .filter(|(_, def)| tcx.def_kind(*def) == DefKind::Mod || nominal_kind(tcx.def_kind(*def)))
            .collect::<Vec<_>>();
        children.sort_unstable_by_key(|(name, def)| (*name, tcx.def_path_hash(*def)));
        for same_name in children.chunk_by(|(left, _), (right, _)| left == right) {
            let Some(&(name, def)) = same_name.first() else {
                continue;
            };
            if same_name.iter().any(|(_, candidate)| *candidate != def) {
                continue;
            }
            let kind = tcx.def_kind(def);
            if (kind == DefKind::Mod || nominal_kind(kind)) && visited.insert(def) {
                let path = if path.is_empty() {
                    name.to_owned()
                } else {
                    format!("{path}::{name}")
                };
                if kind == DefKind::Mod {
                    pending.push_back((path, def));
                } else {
                    record(def, path);
                }
            }
        }
    }
}

/// Publish public routes to foreign nominals using the same metadata walk for local and already compiled crates.
pub(super) fn crate_public_root(tcx: TyCtxt<'_>, krate: CrateNum) -> RustPublicRoot {
    let mut paths = BTreeMap::new();
    walk_public(tcx, String::new(), krate, true, |def, path| {
        paths.insert(type_identity(tcx, def), path);
    });
    // A function-only crate needs no native type identity in its name record. Keep the empty record stable
    // across producer body edits so it carries the same declaration payload.
    let crate_id = if paths.is_empty() {
        0
    } else {
        tcx.stable_crate_id(krate).as_u64()
    };
    RustPublicRoot { crate_id, paths }
}

/// Obtain rustc's crate-qualified, span-free identity of one nominal from this compilation.
pub(super) fn type_identity(tcx: TyCtxt<'_>, def: DefId) -> RustTypeIdentity {
    let identity = tcx.def_path_hash(def);
    RustTypeIdentity {
        crate_id: identity.stable_crate_id().as_u64(),
        local_id: identity.local_hash().as_u64(),
    }
}

/// Read the defining crate's source-visible path without following its foreign exports.
fn defining_path(tcx: TyCtxt<'_>, def: DefId) -> Option<String> {
    PUBLIC_PATHS.with_borrow_mut(|memo| {
        memo.walk(tcx, def.krate);
        memo.paths.get(&tcx.def_path_hash(def)).cloned()
    })
}

/// A kind that can occur as the owner of a type or trait path.
fn nominal_kind(kind: DefKind) -> bool {
    matches!(
        kind,
        DefKind::Struct | DefKind::Enum | DefKind::Union | DefKind::TyAlias | DefKind::Trait | DefKind::ForeignTy
    )
}

/// Keep publication signatures in their defining namespace. Readers select public names using their own bindings.
pub(super) fn public_path(tcx: TyCtxt<'_>, def: DefId) -> Option<String> {
    let (publishing, published) = LOCAL_EXPORT_PATHS.with_borrow(|active| {
        (
            active.is_some(),
            active.as_ref().and_then(|paths| {
                paths
                    .local
                    .get(&def)
                    .or_else(|| {
                        paths
                            .duplicate_crate_names
                            .contains(&tcx.stable_crate_id(def.krate).as_u64())
                            .then(|| type_identity(tcx, def))
                            .and_then(|identity| paths.distinct.get(&identity))
                    })
                    .cloned()
            }),
        )
    });
    if let Some(path) = published {
        note_definition(tcx, &path, def);
        return Some(path);
    }
    let owner = tcx.crate_name(def.krate);
    if def.is_local() || matches!(owner.as_str(), "std" | "core" | "alloc" | "proc_macro" | "test") {
        return None;
    }
    let shown = ty::print::with_no_trimmed_paths!(tcx.def_path_str(def));
    if !publishing && (!indirect_crate(tcx, def.krate) || super::resolve(tcx, &shown, false) == Some(def)) {
        return None;
    }
    let selected = if publishing
        && shown.split("::").next() == Some(owner.as_str())
        && resolve_published_spelling(tcx, &shown) == Some(def)
    {
        Some(shown)
    } else {
        defining_path(tcx, def)
    };
    if !publishing {
        return selected;
    }
    let defining = selected
        .unwrap_or_else(|| ty::print::with_no_visible_paths!(ty::print::with_no_trimmed_paths!(tcx.def_path_str(def))));
    note_definition(tcx, &defining, def);
    Some(defining)
}

/// Reuse public lookup by exact spelling within the active extraction. The scoped bindings include the producer
/// crate, if any, and all selected externs. Remember unknown paths too, while the result still has that authority.
fn resolve_published_spelling(tcx: TyCtxt<'_>, shown: &str) -> Option<DefId> {
    LOCAL_EXPORT_PATHS.with_borrow_mut(|active| {
        let paths = active.as_mut()?;
        if let Some(selected) = paths.resolved.get(shown) {
            paths.repeated_reads += 1;
            return *selected;
        }
        let selected = super::resolve(tcx, shown, false);
        paths.resolved.insert(shown.to_owned(), selected);
        selected
    })
}

/// Preserve exact crate identity for the consumer's path projection without changing a declaration's key.
/// A spelling shared by two compiled crate versions grants no authority to select either definition.
fn note_definition(tcx: TyCtxt<'_>, path: &str, def: DefId) {
    if nominal_kind(tcx.def_kind(def)) {
        LOCAL_EXPORT_PATHS.with_borrow_mut(|active| {
            if let Some(paths) = active {
                let identity = type_identity(tcx, def);
                match paths.definitions.get(path) {
                    Some(prior) if *prior != identity => {
                        if let Some((path, _)) = paths.definitions.remove_entry(path) {
                            paths.ambiguous.insert(path);
                        }
                    }
                    None if !paths.ambiguous.contains(path) => {
                        paths.definitions.insert(path.to_owned(), identity);
                    }
                    _ => {}
                }
            }
        });
    }
}

/// A crate the bounded reader's stub did not import with `extern crate`.
fn indirect_crate(tcx: TyCtxt<'_>, krate: CrateNum) -> bool {
    let direct: UnordSet<CrateNum> = tcx
        .resolutions(())
        .extern_crate_map
        .items()
        .map(|(_, linked)| *linked)
        .collect();
    !direct.contains(&krate)
}

/// Name the standard crates' items in `printed` by their own crates.
///
/// rustc prints an item reached through an authored `extern crate std;` as a member of the importing crate
/// (`producer::std::io::Read`). That item is private to its crate, so a dependent knows the trait only as
/// `std::io::Read`, the name rustc prints when it supplies the import itself.
pub(super) fn standard_names(tcx: TyCtxt<'_>, printed: String) -> String {
    standard_imports(tcx).iter().fold(printed, |printed, import| {
        incan_frontend::rust_type_display::replace_rust_display_parent(&printed, &import.bound, &import.name)
    })
}

/// The standard crates whose items rustc prints below an item of this crate. The bindings are fixed once the crate is
/// expanded, so the active extraction reads them once.
fn standard_imports(tcx: TyCtxt<'_>) -> Rc<[StandardImport]> {
    let known = LOCAL_EXPORT_PATHS.with_borrow(|active| active.as_ref().and_then(|paths| paths.standard.clone()));
    if let Some(known) = known {
        return known;
    }
    let imports = tcx
        .crates(())
        .iter()
        .filter_map(|&krate| {
            let name = tcx.crate_name(krate);
            if !matches!(name.as_str(), "std" | "core" | "alloc" | "proc_macro" | "test") {
                return None;
            }
            let import = tcx.extern_crate(krate)?;
            let ExternCrateSource::Extern(item) = import.src else {
                return None;
            };
            // rustc gives its own injected import no source position and prints that crate by its name.
            if import.dependency_of != LOCAL_CRATE || import.span.is_dummy() {
                return None;
            }
            let bound = ty::print::with_no_visible_paths!(ty::print::with_no_trimmed_paths!(tcx.def_path_str(item)));
            (bound != name.as_str()).then(|| StandardImport {
                bound,
                name: name.to_string(),
            })
        })
        .collect::<Rc<[_]>>();
    LOCAL_EXPORT_PATHS.with_borrow_mut(|active| {
        if let Some(paths) = active {
            paths.standard = Some(Rc::clone(&imports));
        }
    });
    imports
}

/// Show each indirect crate's type or trait in `printed`, rustc's display of `ty`, by its public path.
pub(super) fn public_display<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>, printed: String) -> String {
    let mut display = printed;
    for def in super::definition_paths::ordered_definitions(tcx, nominals(ty)).into_values() {
        if let Some(public) = public_path(tcx, def) {
            let shown = ty::print::with_no_trimmed_paths!(tcx.def_path_str(def));
            display = incan_frontend::rust_type_display::replace_rust_display_path(&display, &shown, &public);
        }
    }
    display
}

/// The types and traits a type names anywhere inside it, ordered by the caller before textual projection.
fn nominals(ty: Ty<'_>) -> HashSet<DefId> {
    let mut found = HashSet::new();
    for argument in ty.walk() {
        let Some(inner) = argument.as_type() else {
            continue;
        };
        match inner.kind() {
            ty::Adt(adt, _) => {
                found.insert(adt.did());
            }
            ty::Foreign(def) => {
                found.insert(*def);
            }
            ty::Dynamic(predicates, _) => {
                found.extend(predicates.principal().map(|principal| principal.skip_binder().def_id));
                found.extend(predicates.auto_traits());
            }
            _ => {}
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::{ObservationPaths, PUBLIC_PATHS};

    /// Leaving observation releases the name table's allocation, rather than clearing entries but retaining pages.
    #[test]
    fn observation_paths_release_their_backing_allocations() {
        PUBLIC_PATHS.with_borrow_mut(|memo| memo.paths.reserve(64));
        let scope = ObservationPaths::enter();
        assert!(PUBLIC_PATHS.with_borrow(|memo| memo.paths.capacity()) >= 64);
        drop(scope);
        assert_eq!(PUBLIC_PATHS.with_borrow(|memo| memo.paths.capacity()), 0);
    }
}

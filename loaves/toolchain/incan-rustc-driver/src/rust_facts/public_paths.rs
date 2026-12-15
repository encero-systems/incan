//! Keep the defining spelling in published signatures and record the public paths a dependent can bind.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use incan_frontend::rust_abi_cache::{RustPublicRoot, RustTypeIdentity, RustTypeNames, select_rust_type};
use rustc_data_structures::unord::UnordSet;
use rustc_hir::def::DefKind;
use rustc_hir::def_id::{CrateNum, DefId, DefPathHash, StableCrateId};
use rustc_hir::definitions::{DefPathData, DefPathDataName};
use rustc_middle::ty::{self, Ty, TyCtxt, TypeFoldable, TypeFolder, TypeSuperFoldable};
use rustc_span::{Symbol, kw};

thread_local! {
    /// Public paths by stable definition identity, filled one crate at a time. Stable identities stay valid across
    /// the facts sessions of one process.
    static PUBLIC_PATHS: RefCell<PublicPaths> = RefCell::new(PublicPaths::default());
    static LOCAL_EXPORT_PATHS: RefCell<Option<LocalPaths>> = const { RefCell::new(None) };
}

#[derive(Default)]
struct LocalPaths {
    local: HashMap<DefId, String>,
    /// Memoize scoped identities and ordinary-name misses within this extraction.
    scoped_nominals: HashMap<DefId, Option<String>>,
    /// Validate each rendered spelling once against this extraction's exact rustc bindings.
    resolved: HashMap<String, Option<DefId>>,
    repeated_reads: usize,
    definitions: BTreeMap<String, RustTypeIdentity>,
    ambiguous: HashSet<String>,
    duplicate_crate_names: HashSet<u64>,
    distinct: BTreeMap<RustTypeIdentity, String>,
}

/// Scope the producer's public re-exports to its extraction. Session-local definition IDs cannot escape this pass.
pub(super) struct LocalExportPaths(Option<LocalPaths>);

impl LocalExportPaths {
    /// Name a published nominal by the shortest public lookup this record set can answer.
    pub(super) fn enter(tcx: TyCtxt<'_>, entries: &[(String, DefId)]) -> Self {
        let mut paths = LocalPaths::default();
        for (path, def) in entries {
            let def = *def;
            if !def.is_local() || !nominal_kind(tcx.def_kind(def)) || super::resolve(tcx, path, false) != Some(def) {
                continue;
            }
            let selected = paths.local.entry(def).or_insert_with(|| path.clone());
            if (path.len(), path.as_str()) < (selected.len(), selected.as_str()) {
                selected.clone_from(path);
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

/// Walk public modules breadth-first through re-exports, visiting each module and type at most once per root.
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
            .collect::<Vec<_>>();
        children.sort_unstable_by_key(|(name, _)| *name);
        for (name, def) in children {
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

/// Address a nominal in a lexical Rust scope using rustc's definition path, including sibling disambiguators.
/// Rustc's diagnostic spelling erases named disambiguators, including the ones distinguishing `const _` bodies.
pub(super) fn scoped_nominal_path(tcx: TyCtxt<'_>, def: DefId) -> Option<String> {
    LOCAL_EXPORT_PATHS.with_borrow_mut(|current| match current.as_mut() {
        Some(paths) => paths
            .scoped_nominals
            .entry(def)
            .or_insert_with(|| disambiguated_nominal_path(tcx, def))
            .clone(),
        None => disambiguated_nominal_path(tcx, def),
    })
}

/// Keep diagnostic paths for ordinary nominals. Use a scope-qualified key where the compiler's spelling can merge
/// distinct definitions, including types that surface indirectly through associated type bindings.
fn disambiguated_nominal_path(tcx: TyCtxt<'_>, def: DefId) -> Option<String> {
    if !nominal_kind(tcx.def_kind(def)) {
        return None;
    }
    let path = tcx.def_path(def);
    if !path.data.iter().any(|part| {
        part.data == DefPathData::ValueNs(kw::Underscore)
            || part.disambiguator != 0 && matches!(part.data.name(), DefPathDataName::Named(_))
    }) {
        return None;
    }
    let mut name = tcx.crate_name(def.krate).to_string();
    for part in path.data {
        name.push_str("::");
        if part.data == DefPathData::ValueNs(kw::Underscore) {
            name.push_str("_#");
            name.push_str(&part.disambiguator.to_string());
        } else {
            name.push_str(part.as_sym(true).as_str());
        }
    }
    Some(name)
}

/// A nominal spelling selected for the ABI. A scoped spelling requires an identity-based substitution in a type.
pub(super) enum NominalPath {
    Ordinary(String),
    Scoped(String),
}

impl NominalPath {
    /// Return the selected path for a declaration whose native identity is already known.
    pub(super) fn into_string(self) -> String {
        match self {
            Self::Ordinary(path) | Self::Scoped(path) => path,
        }
    }

    /// Borrow the selected spelling to record its defining Rust identity.
    fn as_str(&self) -> &str {
        match self {
            Self::Ordinary(path) | Self::Scoped(path) => path,
        }
    }
}

/// Keep publication signatures in their defining namespace. Readers select public names using their own bindings.
pub(super) fn public_path(tcx: TyCtxt<'_>, def: DefId) -> Option<NominalPath> {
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
        return Some(NominalPath::Ordinary(path));
    }
    let owner = tcx.crate_name(def.krate);
    if def.is_local() || matches!(owner.as_str(), "std" | "core" | "alloc" | "proc_macro" | "test") {
        return scoped_nominal_path(tcx, def).map(NominalPath::Scoped);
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
    let selected = selected
        .map(NominalPath::Ordinary)
        .or_else(|| scoped_nominal_path(tcx, def).map(NominalPath::Scoped));
    if !publishing {
        return selected;
    }
    let defining = selected.unwrap_or_else(|| {
        NominalPath::Ordinary(ty::print::with_no_visible_paths!(ty::print::with_no_trimmed_paths!(
            tcx.def_path_str(def)
        )))
    });
    note_definition(tcx, defining.as_str(), def);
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

/// Render the nominal identities in a checker type. Public aliases still use the ordinary Rust display. Scoped
/// types are rendered in place by identity, since two occurrences of the same diagnostic text may name different types.
pub(super) fn public_display<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> String {
    let mut public = BTreeSet::new();
    let mut scoped = HashMap::new();
    for def in nominals(ty) {
        match public_path(tcx, def) {
            Some(NominalPath::Scoped(path)) => {
                scoped.insert(def, path);
            }
            Some(NominalPath::Ordinary(path)) => {
                let shown = ty::print::with_no_trimmed_paths!(tcx.def_path_str(def));
                if shown != path {
                    public.insert((shown, path));
                }
            }
            None => {}
        }
    }
    let value = if scoped.is_empty() {
        ty
    } else {
        ty.fold_with(&mut ScopedDisplay { tcx, scoped })
    };
    let mut display = ty::print::with_no_trimmed_paths!(value.to_string());
    for (shown, path) in public {
        display = incan_frontend::rust_type_display::replace_rust_display_path(&display, &shown, &path);
    }
    display
}

/// Rewrite only the temporary value passed to the diagnostic printer. Rustc never selects or lowers a type with
/// one of these display placeholders.
struct ScopedDisplay<'tcx> {
    tcx: TyCtxt<'tcx>,
    scoped: HashMap<DefId, String>,
}

impl<'tcx> TypeFolder<TyCtxt<'tcx>> for ScopedDisplay<'tcx> {
    /// Intern printer placeholders in the same context as the original type.
    fn cx(&self) -> TyCtxt<'tcx> {
        self.tcx
    }

    /// Keep each scoped ADT's generic arguments, including any independently scoped nominals inside them.
    fn fold_ty(&mut self, ty: Ty<'tcx>) -> Ty<'tcx> {
        let value = ty.super_fold_with(self);
        let ty::Adt(adt, args) = value.kind() else {
            return value;
        };
        let def = adt.did();
        let Some(path) = self.scoped.get(&def) else {
            return value;
        };
        let name = if args.is_empty() {
            Symbol::intern(path)
        } else {
            let arguments = self.tcx.generics_of(def).own_args_no_defaults(self.tcx, args);
            let arguments = ty::print::with_no_trimmed_paths!(
                arguments.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
            );
            if arguments.is_empty() {
                Symbol::intern(path)
            } else {
                Symbol::intern(&format!("{path}<{arguments}>"))
            }
        };
        Ty::new_param(self.tcx, 0, name)
    }
}

/// The types and traits a type names, keeping exact rustc identities until their spellings have been selected.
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

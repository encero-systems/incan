//! Rust path and crate description, primitive types, public items, constructors and path resolution.

use super::definition_paths::{DefinitionPaths, ordered_definitions, private_binding};
use super::item_descriptions::native_size;
use super::{
    BTreeMap, BTreeSet, DefId, DefKind, HashMap, HashSet, MacroKinds, RustItemKind, RustItemMetadata, RustMacroForm,
    RustMacroInfo, RustTypeInfo, RustVisibility, Ty, TyCtxt, describe, inherent_methods, note_named, trait_impls, ty,
};
use incan_frontend::rust_abi_cache::RustForward;
use rustc_hir::{attrs::CrateType, find_attr};
use rustc_middle::metadata::ModChild;
use rustc_span::hygiene::MacroKind;
use std::cell::Cell;

thread_local! {
    static SOURCE_CRATE: Cell<Option<DefId>> = const { Cell::new(None) };
}

/// Expose a source library under its native crate name while its own publication is being extracted.
pub(super) struct SourceCrate(Option<DefId>);

impl SourceCrate {
    /// Activate the source crate only for Rust item extraction. Incan's native callees keep their extern bindings.
    pub(super) fn enter(local: DefId) -> Self {
        Self(SOURCE_CRATE.with(|active| active.replace(Some(local))))
    }
}

impl Drop for SourceCrate {
    /// End the source crate's visibility when the scoped extraction finishes.
    fn drop(&mut self) {
        SOURCE_CRATE.with(|active| active.set(self.0));
    }
}

/// Prefer the scoped source crate for its own published name during extraction, preserving ordinary extern lookup.
pub(super) fn fact_crate_root(tcx: TyCtxt<'_>, name: &str) -> Option<DefId> {
    SOURCE_CRATE
        .get()
        .filter(|root| tcx.crate_name(root.krate).as_str() == name)
        .or_else(|| crate::native_crates::root(tcx, name))
}

/// Read the same resolved child table before or after a Rust crate is emitted as metadata.
pub(crate) fn module_children<'tcx>(tcx: TyCtxt<'tcx>, module: DefId) -> &'tcx [ModChild] {
    match module.as_local() {
        Some(local) => tcx.module_children_local(local),
        None => tcx.module_children(module),
    }
}

/// Match rustc's metadata encoder, which publishes local procedural macro functions as macro definitions.
pub(crate) fn native_item_kind(tcx: TyCtxt<'_>, def: DefId) -> DefKind {
    let kind = tcx.def_kind(def);
    if kind == DefKind::Fn
        && let Some(local) = def.as_local()
        && tcx.crate_types().contains(&CrateType::ProcMacro)
    {
        let attrs = tcx.hir_attrs(tcx.local_def_id_to_hir_id(local));
        if find_attr!(attrs, ProcMacroDerive { .. }) {
            return DefKind::Macro(MacroKind::Derive.into());
        }
        if find_attr!(attrs, ProcMacroAttribute) {
            return DefKind::Macro(MacroKind::Attr.into());
        }
        if find_attr!(attrs, ProcMacro) {
            return DefKind::Macro(MacroKind::Bang.into());
        }
    }
    kind
}

/// Describe named paths and bounded signature dependencies, closing unambiguous selected public field layouts
/// transitively. Field records can be reached through nested Options and collections without a source import of each
/// record. Their types need the same metadata as an imported owner; signature expansion stays bounded independently. A
/// path shared by distinct native crate versions grants no transitive facts without one selected crate binding.
pub(super) fn describe_paths(
    tcx: TyCtxt<'_>,
    paths: &BTreeSet<String>,
    depth: usize,
    definitions: &mut BTreeMap<String, DefId>,
    layouts: &mut HashMap<DefId, Vec<super::thread_safety::StoredField>>,
    name_type: impl Fn(DefId) -> String,
) -> BTreeMap<String, RustItemMetadata> {
    let mut facts = BTreeMap::new();
    let mut pending = Vec::new();
    let mut addressed = DefinitionPaths::default();
    let mut visited = HashSet::new();
    let mut thread_safety_roots = HashSet::new();

    // ---- Requested paths ----
    for path in paths {
        if let Some(owner) = incan_lang::interop::metadata::rust_thread_safety_owner(path) {
            thread_safety_roots.extend(resolve(tcx, owner, false));
        } else if let Some(principal) = path.strip_prefix("dyn ") {
            if let Some(def) = resolve(tcx, principal, false) {
                pending.push((path.clone(), def));
            }
        } else if let Some(def) = resolve(tcx, path, false) {
            pending.push((path.clone(), def));
        } else if let Some(prefix) = restricted_prefix(tcx, path) {
            facts.insert(prefix.clone(), visibility_fence(&prefix));
        }
    }

    // ---- Bounded signatures and layouts ----
    for _ in 0..=depth {
        let mut named = HashSet::new();
        while let Some((path, def)) = pending.pop() {
            if !visited.insert((path.clone(), def))
                || (definitions.get(&path) == Some(&def) && api_item_is_described(&facts, &path))
            {
                continue;
            }
            thread_safety_roots.insert(def);
            if path.starts_with("dyn ") {
                if let Some(kind) = object_methods(tcx, def, &mut named) {
                    facts.insert(path.clone(), object_method_metadata(path, kind));
                }
                continue;
            }
            pending.extend(
                ordered_definitions(tcx, layout_dependencies(tcx, def))
                    .into_values()
                    .filter(|dependency| has_selected_native_crate(tcx, *dependency))
                    .map(|dependency| (name_type(dependency), dependency)),
            );
            pending.extend(public_associated_constants(tcx, def, &path));
            let metadata = describe(tcx, def, &path, &mut named);
            let object = matches!(metadata.kind, RustItemKind::Trait(_))
                .then(|| object_methods(tcx, def, &mut named))
                .flatten();
            for (constructor_path, constructor) in enum_constructors(tcx, def, &path) {
                let metadata = describe(tcx, constructor, &constructor_path, &mut named);
                addressed.record(tcx, &mut facts, definitions, constructor_path, constructor, metadata);
            }
            let binding = addressed.record(tcx, &mut facts, definitions, path, def, metadata);
            if let Some(kind) = object {
                let object = format!("dyn {binding}");
                facts.insert(object.clone(), object_method_metadata(object, kind));
            }
        }
        pending = ordered_definitions(tcx, named)
            .into_values()
            .filter(|def| has_selected_native_crate(tcx, *def))
            .map(|def| (name_type(def), def))
            .filter(|(path, def)| definitions.get(path) != Some(def) || !api_item_is_described(&facts, path))
            .collect();
    }

    // ---- Remaining API and storage dependencies ----
    close_api_dependencies(
        tcx,
        &mut facts,
        pending.into_iter().map(|(_, def)| def).collect(),
        &mut thread_safety_roots,
        definitions,
        &mut addressed,
        false,
    );
    super::thread_safety::retain(tcx, &mut facts, thread_safety_roots, definitions, layouts, false);
    facts
}

/// Retain dependency-only types and traits to a fixed point without making private paths source-visible. Public
/// foreign ADTs remain the responsibility of their own crate cache; only unnameable type dependencies expand here.
/// A crate's own set (`leaves_foreign`) describes no other crate's item: the defining crate's set, or the toolchain's
/// for `core`, `std` and `alloc`, describes it under the same path. The one exception is a foreign trait this crate
/// implements for a type it does not define: that impl is listed only on the trait, so the trait row stays.
pub(super) fn close_api_dependencies(
    tcx: TyCtxt<'_>,
    facts: &mut BTreeMap<String, RustItemMetadata>,
    pending: HashSet<DefId>,
    thread_safety_roots: &mut HashSet<DefId>,
    definitions: &mut BTreeMap<String, DefId>,
    addressed: &mut DefinitionPaths,
    leaves_foreign: bool,
) {
    let mut pending = ordered_definitions(tcx, pending);
    let mut visited = definitions.values().copied().collect::<HashSet<_>>();
    while let Some((_, def)) = pending.pop_first() {
        if !visited.insert(def) || !has_selected_native_crate(tcx, def) {
            continue;
        }
        if leaves_foreign && !def.is_local() && !implements_for_a_foreign_type(tcx, def) {
            continue;
        }
        let path = visible_path(tcx, def);
        let retained = match tcx.def_kind(def) {
            DefKind::Trait => true,
            DefKind::Struct | DefKind::Enum | DefKind::Union | DefKind::TyAlias => {
                resolve(tcx, &path, false) != Some(def)
            }
            _ => false,
        };
        if !retained {
            continue;
        }
        let mut named = HashSet::new();
        let metadata = describe(tcx, def, &path, &mut named);
        thread_safety_roots.insert(def);
        let object = matches!(metadata.kind, RustItemKind::Trait(_))
            .then(|| object_methods(tcx, def, &mut named))
            .flatten();
        let binding = addressed.record(tcx, facts, definitions, path, def, metadata);
        if let Some(kind) = object {
            let object = format!("dyn {binding}");
            facts.insert(object.clone(), object_method_metadata(object, kind));
        }
        pending.extend(named.into_iter().map(|def| (tcx.def_path_hash(def), def)));
    }
}

/// Whether this crate implements the foreign trait `def` for a type it does not define, such as
/// `impl From<Local> for Vec<Local>`. No type of this crate lists such an impl, so the trait row carries it.
fn implements_for_a_foreign_type(tcx: TyCtxt<'_>, def: DefId) -> bool {
    tcx.def_kind(def) == DefKind::Trait
        && tcx
            .trait_impls_of(def)
            .blanket_impls()
            .iter()
            .chain(tcx.trait_impls_of(def).non_blanket_impls().values().flatten())
            .any(|implementation| {
                implementation.is_local()
                    && !tcx
                        .type_of(*implementation)
                        .instantiate_identity()
                        .skip_normalization()
                        .ty_adt_def()
                        .is_some_and(|owner| owner.did().is_local())
            })
}

/// The defining library's path of a public item another crate defines, when that library's own fact set describes it:
/// a declaration with a library key. Modules, macros and constructors stay described where they are reached. A type's
/// associated constant is held under its type's path, so its target is the owner type's path and the member's name.
fn foreign_forward(tcx: TyCtxt<'_>, def: DefId) -> Option<RustForward> {
    if def.is_local() || matches!(native_item_kind(tcx, def), DefKind::Macro(_)) {
        return None;
    }
    let definition = super::declarations::definition_key(tcx, def)?;
    let path = match tcx.def_kind(def) {
        DefKind::AssocConst { .. } => {
            let owner = tcx
                .type_of(tcx.parent(def))
                .instantiate_identity()
                .skip_normalization()
                .ty_adt_def()?
                .did();
            format!("{}::{}", visible_path(tcx, owner), tcx.item_name(def))
        }
        _ => visible_path(tcx, def),
    };
    // A pointer's row is exported by the library its path starts with, so a path names a library.
    if !path.contains("::") {
        return None;
    }
    let crate_id = format!("{:016x}", tcx.stable_crate_id(def.krate).as_u64());
    Some(RustForward {
        path,
        crate_id,
        definition,
    })
}

/// A visibility fence proves source inaccessibility without admitting a module's children or an item's API.
pub(super) fn visibility_fence(path: &str) -> RustItemMetadata {
    RustItemMetadata {
        canonical_path: path.to_owned(),
        definition_path: None,
        visibility: RustVisibility::Restricted,
        kind: RustItemKind::Unsupported {
            description: "restricted Rust namespace".into(),
        },
    }
}

/// Visibility-only facts do not replace a type's full metadata when an admitted API reaches that dependency.
pub(super) fn api_item_is_described(facts: &BTreeMap<String, RustItemMetadata>, path: &str) -> bool {
    facts.get(path).is_some_and(|metadata| {
        metadata.visibility != RustVisibility::Restricted || !matches!(&metadata.kind, RustItemKind::Unsupported { .. })
    })
}

/// Locate the first inaccessible module child in an authored path. Missing paths remain unknown rather than being
/// mislabeled private; lookup uses the exact native crate and rustc visibility, never a spelling convention.
pub(super) fn restricted_prefix(tcx: TyCtxt<'_>, path: &str) -> Option<String> {
    let mut segments = path.split("::").peekable();
    let root = segments.next()?;
    let mut current = fact_crate_root(tcx, root)?;
    let mut prefix = root.to_owned();
    while let Some(segment) = segments.next() {
        if tcx.def_kind(current) != DefKind::Mod {
            return None;
        }
        let child = namespace_child(
            tcx,
            module_children(tcx, current)
                .iter()
                .filter(|child| child.ident.name.as_str() == segment)
                .filter_map(|child| {
                    let def = child.res.opt_def_id()?;
                    let rank = if segments.peek().is_none() {
                        resolution_rank(tcx.def_kind(def))
                    } else {
                        prefix_rank(tcx.def_kind(def))
                    };
                    Some((rank * 2 + u8::from(!child.vis.is_public()), def, (child, def)))
                }),
        )?;
        prefix.push_str("::");
        prefix.push_str(segment);
        if !child.0.vis.is_public() {
            return Some(prefix);
        }
        current = child.1;
    }
    None
}

/// Admit transitive facts only from the native crate selected by an explicit canonical binding or a unique loaded
/// crate name. Distinct versions cannot share a path-indexed entry: choosing the first HashSet member would publish
/// another version's fields or traits. Use the definition's crate identity, preserving standard-library reexports.
pub(super) fn has_selected_native_crate(tcx: TyCtxt<'_>, definition: DefId) -> bool {
    let name = tcx.crate_name(definition.krate);
    fact_crate_root(tcx, name.as_str()).is_some_and(|root| root.krate == definition.krate)
}

/// Collect public field and enum payload owners, including generic arguments, without expanding method signatures.
/// Opaque private fields grant no access. The caller deduplicates item identities so recursive layouts terminate.
pub(super) fn layout_dependencies(tcx: TyCtxt<'_>, def: DefId) -> HashSet<DefId> {
    let mut named = HashSet::new();
    match tcx.def_kind(def) {
        DefKind::Struct | DefKind::Enum | DefKind::Union => {
            let owner = tcx.adt_def(def);
            for field in owner
                .all_fields()
                .filter(|field| owner.is_enum() || field.vis.is_public())
            {
                note_named(
                    tcx.type_of(field.did).instantiate_identity().skip_normalization(),
                    &mut named,
                );
            }
        }
        DefKind::TyAlias => {
            note_named(tcx.type_of(def).instantiate_identity().skip_normalization(), &mut named);
        }
        _ => {}
    }
    named
}

/// Every public item of the named crates, under each public module path that reaches it. Standard roots also retain
/// primitive impl facts, whose scalar carriers have no public item DefId for the module walker.
pub(super) fn describe_crates(
    tcx: TyCtxt<'_>,
    crates: &BTreeSet<String>,
    definitions: &mut BTreeMap<String, DefId>,
    layouts: &mut HashMap<DefId, Vec<super::thread_safety::StoredField>>,
) -> BTreeMap<String, RustItemMetadata> {
    let entries = crates.iter().flat_map(|name| {
        fact_crate_root(tcx, name)
            .into_iter()
            .flat_map(move |root| public_items(tcx, root, name))
    });
    let includes_standard = crates
        .iter()
        .any(|name| matches!(name.as_str(), "std" | "core" | "alloc"));
    describe_crate_items(tcx, entries, includes_standard, None, definitions, layouts)
}

/// Describe each selected path of a crate's public tree and close its native layout inputs.
pub(super) fn describe_crate_items(
    tcx: TyCtxt<'_>,
    entries: impl IntoIterator<Item = PublicItem>,
    includes_standard: bool,
    mut forwards: Option<&mut BTreeMap<String, RustForward>>,
    definitions: &mut BTreeMap<String, DefId>,
    layouts: &mut HashMap<DefId, Vec<super::thread_safety::StoredField>>,
) -> BTreeMap<String, RustItemMetadata> {
    let mut facts = BTreeMap::new();
    let mut named = HashSet::new();
    let mut described = HashMap::new();
    let mut objects = HashMap::new();

    // ---- Public bindings and visibility fences ----
    for PublicItem {
        path,
        definition: def,
        source_visible,
    } in entries
    {
        if !source_visible {
            facts.insert(path.clone(), visibility_fence(&path));
            continue;
        }
        let selected = resolve(tcx, &path, false);
        let lookup = if selected == Some(def) {
            path.clone()
        } else {
            private_binding(tcx, def)
        };
        if let Some(forwards) = forwards.as_deref_mut()
            && let Some(forward) = foreign_forward(tcx, def)
        {
            let lookup = if selected == Some(def) {
                path
            } else {
                let root = path.split("::").next().unwrap_or(&path);
                format!("{root}::{lookup}")
            };
            forwards.insert(lookup, forward);
            continue;
        }
        let template = described
            .entry(def)
            .or_insert_with(|| describe(tcx, def, &path, &mut named));
        let mut metadata = template.clone();
        metadata.canonical_path = lookup.clone();
        let definition = visible_path(tcx, def);
        metadata.definition_path = (definition != lookup).then_some(definition);
        if let RustItemKind::Trait(info) = &mut metadata.kind {
            info.derive_macro =
                resolve(tcx, &path, true).map(|_| RustMacroInfo::with_forms(vec![RustMacroForm::Derive]));
            if let Some(kind) = objects
                .entry(def)
                .or_insert_with(|| object_methods(tcx, def, &mut named))
            {
                let object = format!("dyn {lookup}");
                facts.insert(object.clone(), object_method_metadata(object, kind.clone()));
            }
        }
        definitions.insert(lookup.clone(), def);
        facts.insert(lookup, metadata);
    }

    // ---- Primitive Rust carriers ----
    if includes_standard {
        describe_primitives(tcx, &mut facts, &mut named);
        describe_str(tcx, &mut facts, &mut named);
        let element = Ty::new_param(tcx, 0, rustc_span::Symbol::intern("T"));
        facts.insert(
            "[]".into(),
            RustItemMetadata {
                canonical_path: "[]".into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Type(RustTypeInfo {
                    type_params: vec!["T".into()],
                    type_param_defaults: vec![None],
                    methods: inherent_methods(
                        tcx,
                        tcx.incoherent_impls(ty::fast_reject::SimplifiedType::Slice),
                        &mut named,
                    ),
                    implemented_traits: trait_impls(tcx, Ty::new_slice(tcx, element), &mut named),
                    ..RustTypeInfo::default()
                }),
            },
        );
    }

    // ---- Restricted API and storage dependencies ----
    let mut thread_safety_roots = described.into_keys().collect();
    let leaves_foreign = forwards.is_some();
    let mut addressed = DefinitionPaths::default();
    close_api_dependencies(
        tcx,
        &mut facts,
        named,
        &mut thread_safety_roots,
        definitions,
        &mut addressed,
        leaves_foreign,
    );
    super::thread_safety::retain(
        tcx,
        &mut facts,
        thread_safety_roots,
        definitions,
        layouts,
        leaves_foreign,
    );
    facts
}

/// Inspect inherent object methods separately from the principal trait's associated items.
fn object_methods(tcx: TyCtxt<'_>, principal: DefId, named: &mut HashSet<DefId>) -> Option<RustItemKind> {
    if tcx.def_kind(principal) != DefKind::Trait {
        return None;
    }
    let methods = inherent_methods(tcx, &crate::callees::owner_inherent_impls(tcx, principal), named);
    (!methods.is_empty()).then_some(RustItemKind::Type(RustTypeInfo {
        methods,
        ..RustTypeInfo::default()
    }))
}

/// Package an inspected object's inherent method table using the existing native type fact schema.
fn object_method_metadata(path: String, kind: RustItemKind) -> RustItemMetadata {
    RustItemMetadata {
        canonical_path: path,
        definition_path: None,
        visibility: RustVisibility::Public,
        kind,
    }
}

/// Publish the same unsized text owner under its primitive re-exports. Their methods and trait facts come from
/// rustc's primitive impl bucket, just as the bare `str` path does; the alias never becomes a nominal empty type.
pub(super) fn describe_str(
    tcx: TyCtxt<'_>,
    facts: &mut BTreeMap<String, RustItemMetadata>,
    named: &mut HashSet<DefId>,
) {
    let info = RustTypeInfo {
        methods: inherent_methods(tcx, tcx.incoherent_impls(ty::fast_reject::SimplifiedType::Str), named),
        implemented_traits: trait_impls(tcx, tcx.types.str_, named),
        native_sized: native_size(tcx, tcx.types.str_, ty::SizedTraitKind::Sized, named),
        native_meta_sized: native_size(tcx, tcx.types.str_, ty::SizedTraitKind::MetaSized, named),
        ..RustTypeInfo::default()
    };
    publish_primitive(facts, "str", info);
}

/// Publish primitive inherent methods and trait facts under native and standard public paths. Primitive items have no
/// DefId for the public module walker; their methods, impl templates and associated types come from rustc's exact
/// scalar type. Public primitive re-exports are transparent aliases to that scalar, never new nominal layouts.
pub(super) fn describe_primitives(
    tcx: TyCtxt<'_>,
    facts: &mut BTreeMap<String, RustItemMetadata>,
    named: &mut HashSet<DefId>,
) {
    for (name, native) in primitive_types(tcx) {
        let info = RustTypeInfo {
            methods: inherent_methods(tcx, crate::callees::primitive_inherent_impls(tcx, native), named),
            implemented_traits: trait_impls(tcx, native, named),
            native_sized: native_size(tcx, native, ty::SizedTraitKind::Sized, named),
            native_meta_sized: native_size(tcx, native, ty::SizedTraitKind::MetaSized, named),
            ..RustTypeInfo::default()
        };
        publish_primitive(facts, name, info);
    }
}

/// Publish one primitive's metadata under its native and public reexport identities. Each alias retains the same
/// inherent methods and impl facts; a public primitive path never creates a different nominal carrier.
pub(super) fn publish_primitive(facts: &mut BTreeMap<String, RustItemMetadata>, name: &str, info: RustTypeInfo) {
    for path in [
        name.to_owned(),
        format!("std::primitive::{name}"),
        format!("core::primitive::{name}"),
    ] {
        let definition_path = (path != name).then(|| name.to_owned());
        let mut selected = info.clone();
        selected.alias_target = definition_path.clone();
        facts.insert(
            path.clone(),
            RustItemMetadata {
                canonical_path: path,
                definition_path,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Type(selected),
            },
        );
    }
}

/// Canonical primitive identities shared by metadata extraction and native inherent-method resolution.
pub(crate) fn primitive_types(tcx: TyCtxt<'_>) -> [(&'static str, Ty<'_>); 16] {
    let types = [
        tcx.types.bool,
        tcx.types.char,
        tcx.types.i8,
        tcx.types.i16,
        tcx.types.i32,
        tcx.types.i64,
        tcx.types.i128,
        tcx.types.isize,
        tcx.types.u8,
        tcx.types.u16,
        tcx.types.u32,
        tcx.types.u64,
        tcx.types.u128,
        tcx.types.usize,
        tcx.types.f32,
        tcx.types.f64,
    ];
    std::array::from_fn(|index| (PRIMITIVE_NAMES[index], types[index]))
}

/// Canonical scalar names in the same order as their rustc types above.
pub(super) const PRIMITIVE_NAMES: [&str; 16] = [
    "bool", "char", "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32",
    "f64",
];

/// Whether a bare owner denotes a Rust primitive rather than a crate root.
pub(crate) fn primitive_owner(name: &str) -> bool {
    PRIMITIVE_NAMES.contains(&name) || matches!(name, "str" | "[]")
}

/// One public-tree observation. Visibility belongs to the binding, not to the underlying definition: a private
/// re-export of a public item stays a fence, including when another namespace has an ambiguous spelling.
pub(super) struct PublicItem {
    /// Lookup spelling in the traversed public tree.
    pub(super) path: String,
    /// Exact native definition the child resolves to.
    pub(super) definition: DefId,
    /// Whether this binding exposes an API rather than only proving an inaccessible path.
    pub(super) source_visible: bool,
}

impl PublicItem {
    /// Observe an accessible binding without inferring access from the defining item's visibility.
    fn visible(path: String, definition: DefId) -> Self {
        Self {
            path,
            definition,
            source_visible: true,
        }
    }

    /// Keep a private binding as visibility-only evidence; its definition must not be described here.
    fn fence(path: String, definition: DefId) -> Self {
        Self {
            path,
            definition,
            source_visible: false,
        }
    }
}

/// Public items and visibility-only children of a crate's public module tree. Private modules are never walked;
/// their fences let source admission refuse a private prefix without publishing its contents.
pub(super) fn public_items(tcx: TyCtxt<'_>, root: DefId, name: &str) -> Vec<PublicItem> {
    let mut items = Vec::new();
    let mut walked = HashSet::new();
    let mut pending = vec![(name.to_owned(), root)];
    while let Some((path, module)) = pending.pop() {
        if !walked.insert(module) {
            continue;
        }
        let mut children = module_children(tcx, module)
            .iter()
            .filter_map(|child| Some((child, child.res.opt_def_id()?)))
            .collect::<Vec<_>>();
        children.sort_unstable_by_key(|(child, def)| (child.ident.name.as_str(), tcx.def_path_hash(*def)));
        for (child, def) in children {
            let child_path = format!("{path}::{}", child.ident.name);
            if !child.vis.is_public() {
                if resolve(tcx, &child_path, false).is_none() {
                    items.push(PublicItem::fence(child_path, def));
                }
                continue;
            }
            items.extend(
                enum_constructors(tcx, def, &child_path)
                    .into_iter()
                    .map(|(path, def)| PublicItem::visible(path, def)),
            );
            match native_item_kind(tcx, def) {
                DefKind::Mod => {
                    items.push(PublicItem::visible(child_path.clone(), def));
                    pending.push((child_path, def));
                }
                DefKind::Struct
                | DefKind::Enum
                | DefKind::Union
                | DefKind::TyAlias
                | DefKind::Trait
                | DefKind::Fn
                | DefKind::Const { .. }
                | DefKind::Static { .. } => {
                    items.extend(
                        public_associated_constants(tcx, def, &child_path)
                            .into_iter()
                            .map(|(path, def)| PublicItem::visible(path, def)),
                    );
                    items.push(PublicItem::visible(child_path, def));
                }
                DefKind::Macro(kinds) if !macro_forms(kinds).is_empty() => {
                    items.push(PublicItem::visible(child_path, def))
                }
                _ => {}
            }
        }
    }
    items
}

/// The invocation forms a macro definition supports that source declarations can name: derive and attribute.
/// A definition of only function-like macros has no such form.
pub(super) fn macro_forms(kinds: MacroKinds) -> Vec<RustMacroForm> {
    let mut forms = Vec::new();
    if kinds.contains(MacroKinds::DERIVE) {
        forms.push(RustMacroForm::Derive);
    }
    if kinds.contains(MacroKinds::ATTR) {
        forms.push(RustMacroForm::Attribute);
    }
    forms
}

/// Expose the exact public tuple and unit constructors with an enum in either a full ABI or fallback extraction.
/// Both paths use the same visibility and non-exhaustive-construction boundary as executable callee resolution.
pub(super) fn enum_constructors(tcx: TyCtxt<'_>, owner: DefId, path: &str) -> Vec<(String, DefId)> {
    if tcx.def_kind(owner) != DefKind::Enum {
        return Vec::new();
    }
    tcx.adt_def(owner)
        .variants()
        .iter()
        .filter_map(|variant| {
            crate::callees::enum_constructor(tcx, owner, variant.name.as_str())
                .map(|constructor| (format!("{path}::{}", variant.name), constructor))
        })
        .collect()
}

/// Return public inherent constants under their owner's exported path, preserving the exact associated item.
/// Trait constants and generic instantiations need a selected impl and are not inferred by this lookup.
pub(super) fn public_associated_constants(tcx: TyCtxt<'_>, owner: DefId, path: &str) -> Vec<(String, DefId)> {
    if !matches!(tcx.def_kind(owner), DefKind::Struct | DefKind::Enum | DefKind::Union) {
        return Vec::new();
    }
    tcx.inherent_impls(owner)
        .iter()
        .flat_map(|implementation| tcx.associated_item_def_ids(*implementation).iter().copied())
        .filter(|item| matches!(tcx.def_kind(*item), DefKind::AssocConst { .. }) && tcx.visibility(*item).is_public())
        .map(|item| (format!("{path}::{}", tcx.item_name(item)), item))
        .collect()
}

/// Resolve a path through public module children and inherent constants. Ordinary lookup prefers types over values and
/// macros; derive lookup selects only the macro namespace so a same-named trait and derive retain independent facts. A
/// type may precede a final associated-constant segment; competing impl constants remain unresolved rather than
/// selecting one by iteration order. Distinct definitions tied in the selected namespace remain unresolved.
pub(crate) fn resolve(tcx: TyCtxt<'_>, path: &str, derive_macro: bool) -> Option<DefId> {
    let mut segments = path.split("::").peekable();
    let root = segments.next()?;
    let mut current = fact_crate_root(tcx, root)?;
    while let Some(segment) = segments.next() {
        let last = segments.peek().is_none();
        if tcx.def_kind(current) != DefKind::Mod {
            if !last {
                return None;
            }
            if tcx.def_kind(current) == DefKind::Enum
                && let Some(constructor) = crate::callees::enum_constructor(tcx, current, segment)
            {
                return Some(constructor);
            }
            let mut constants = public_associated_constants(tcx, current, "")
                .into_iter()
                .filter(|(_, item)| tcx.item_name(*item).as_str() == segment);
            let (_, selected) = constants.next()?;
            return constants.next().is_none().then_some(selected);
        }
        current = namespace_child(
            tcx,
            module_children(tcx, current).iter()
                .filter(|child| child.ident.name.as_str() == segment && child.vis.is_public())
                .filter_map(|child| child.res.opt_def_id())
                .filter(|child| !last || !derive_macro
                    || matches!(native_item_kind(tcx, *child), DefKind::Macro(kinds) if kinds.contains(MacroKinds::DERIVE)))
                .map(|child| {
                    let rank = if last { resolution_rank(tcx.def_kind(child)) } else { prefix_rank(tcx.def_kind(child)) };
                    (rank, child, child)
                }),
        )?;
    }
    Some(current)
}

/// Resolve an explicit namespace preference, refusing two distinct definitions tied for its best rank. Stable native
/// keys order the candidates; repeated routes to the same definition do not make a path ambiguous.
fn namespace_child<T: Copy>(tcx: TyCtxt<'_>, candidates: impl Iterator<Item = (u8, DefId, T)>) -> Option<T> {
    let mut candidates = candidates.collect::<Vec<_>>();
    candidates.sort_unstable_by_key(|(rank, def, _)| (*rank, tcx.def_path_hash(*def)));
    let &(rank, def, selected) = candidates.first()?;
    candidates
        .iter()
        .skip(1)
        .take_while(|(candidate_rank, _, _)| *candidate_rank == rank)
        .all(|(_, candidate, _)| *candidate == def)
        .then_some(selected)
}

/// Intermediate path segments prefer modules, then nominal type owners, before other Rust namespaces.
fn prefix_rank(kind: DefKind) -> u8 {
    match kind {
        DefKind::Mod => 0,
        DefKind::Struct | DefKind::Enum | DefKind::Union => 1,
        _ => 2,
    }
}

/// The order a path's last segment prefers its namespaces in: types, then values, then modules.
pub(super) fn resolution_rank(kind: DefKind) -> u8 {
    match kind {
        DefKind::Struct | DefKind::Enum | DefKind::Union | DefKind::TyAlias | DefKind::Trait => 0,
        DefKind::Fn | DefKind::Const { .. } | DefKind::Static { .. } => 1,
        DefKind::Mod => 2,
        _ => 3,
    }
}

/// The path rustc shows a definition under from outside its crate (`std::fs::File`, not its definition path); a
/// type or trait of a crate the stub reaches only indirectly gets its public path too, and a standard item keeps its
/// standard name however the crate imports it.
pub(super) fn visible_path(tcx: TyCtxt<'_>, def: DefId) -> String {
    super::public_paths::public_path(tcx, def)
        .unwrap_or_else(|| printed(tcx, || ty::print::with_no_trimmed_paths!(tcx.def_path_str(def))))
}

/// What rustc prints, with the standard crates' items under the names a dependent knows them by.
pub(super) fn printed(tcx: TyCtxt<'_>, print: impl FnOnce() -> String) -> String {
    super::public_paths::standard_names(tcx, print())
}

/// A type's display as the checker parses it: full visible paths, no trimming, and public paths for the types and
/// traits of indirect crates.
pub(super) fn display<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> String {
    let shown = printed(tcx, || ty::print::with_no_trimmed_paths!(ty.to_string()));
    super::public_paths::public_display(tcx, ty, shown)
}

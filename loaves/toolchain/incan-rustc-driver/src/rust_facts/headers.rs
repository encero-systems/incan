//! Read resolved Rust declarations before the mixed unit has declared its body-local definitions.

use super::{BTreeSet, DefId, DefKind, HashMap, HashSet, NativeFacts, RustItemKind, TyCtxt};
use super::{crate_discovery, declarations, item_descriptions};
use incan_frontend::rust_abi_cache::NativeDeclaration;
use rustc_hir::def_id::LOCAL_CRATE;

/// Read the Rust callable declarations selected by Incan's imports. This phase may lower individual resolved
/// owners, but never walks the HIR item inventory or asks for executable body evidence. Those queries run after
/// all of the mixed unit's definitions have been installed.
pub(crate) fn local_headers(
    tcx: TyCtxt<'_>,
    requested: &BTreeSet<String>,
    injected: &HashSet<DefId>,
) -> Result<NativeFacts, String> {
    let name = tcx.crate_name(LOCAL_CRATE).to_string();
    let _source_crate = crate_discovery::SourceCrate::enter(LOCAL_CRATE.as_def_id());
    let mut facts = NativeFacts::new();
    let mut described = HashMap::new();
    for path in requested
        .iter()
        .filter(|path| path.split("::").next() == Some(name.as_str()))
    {
        let Some(def) = resolve_header_path(tcx, path)? else {
            continue;
        };
        if injected.contains(&def) {
            continue;
        }
        let (item, declaration) = match described.entry(def) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => entry.insert(callable_header(tcx, path, def)?),
        };
        let mut item = item.clone();
        item.canonical_path.clone_from(path);
        let definition = crate_discovery::visible_path(tcx, def);
        item.definition_path = (definition != *path).then_some(definition);
        facts.items.insert(path.clone(), item);
        facts
            .declarations
            .insert(path.clone(), declarations::binding(tcx, path, declaration.clone()));
    }
    Ok(facts)
}

/// Follow resolved module children. Associated items use a different header query from ordinary source module
/// names, so reaching a type in this path must not enter the ordinary inherent-impl inventory.
fn resolve_header_path(tcx: TyCtxt<'_>, path: &str) -> Result<Option<DefId>, String> {
    let mut current = LOCAL_CRATE.as_def_id();
    for segment in path.split("::").skip(1) {
        if tcx.def_kind(current) != DefKind::Mod {
            return Err(format!("Rust header `{path}` requires an associated-item declaration"));
        }
        let Some(child) = crate_discovery::module_children(tcx, current)
            .iter()
            .filter(|child| child.vis.is_public() && child.ident.name.as_str() == segment)
            .filter_map(|child| child.res.opt_def_id())
            .min_by_key(|child| crate_discovery::resolution_rank(tcx.def_kind(*child)))
        else {
            return Ok(None);
        };
        current = child;
    }
    Ok(Some(current))
}

/// Project the same callable signature and defining identity a dependent reads from the emitted crate.
fn callable_header(
    tcx: TyCtxt<'_>,
    path: &str,
    def: DefId,
) -> Result<(incan_lang::interop::RustItemMetadata, NativeDeclaration), String> {
    if tcx.def_kind(def) != DefKind::Fn {
        return Err(format!(
            "Rust header `{path}` requires a {:?} declaration",
            tcx.def_kind(def)
        ));
    }
    let mut named = HashSet::new();
    let item = item_descriptions::describe(tcx, def, path, &mut named);
    if named.iter().any(|definition| definition.is_local()) || !matches!(item.kind, RustItemKind::Function(_)) {
        return Err(format!("Rust header `{path}` requires a named native declaration"));
    }
    let definition = declarations::definition_key(tcx, def)
        .ok_or_else(|| format!("Rust header `{path}` has no stable declaration identity"))?;
    let declaration = NativeDeclaration {
        definition,
        defining_library: tcx.crate_name(def.krate).to_string(),
        alias: None,
        exporting_library: None,
        body_digest: None,
        references: Vec::new(),
        fields: Vec::new(),
    };
    Ok((item, declaration))
}

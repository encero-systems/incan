//! Produce checked Rust declaration records in the mixed crate's resolved header phase.

use super::implementations::Implementations;
use super::{BTreeSet, DefId, DefKind, HashMap, HashSet, NativeFacts, RustItemKind, TyCtxt};
use crate::rust_facts::{crate_discovery, declarations, item_descriptions, public_paths, thread_safety};
use incan_frontend::rust_abi_cache::{NativeDeclaration, NativeStoredField};
use incan_lang::interop::{RustItemMetadata, RustVisibility};
use rustc_hir::def_id::LOCAL_CRATE;
use std::collections::{BTreeMap, VecDeque};

/// Project each imported authored definition once, following its retained native header dependencies.
pub(super) fn project(
    tcx: TyCtxt<'_>,
    requests: &BTreeSet<String>,
    injected: &HashSet<DefId>,
) -> Result<NativeFacts, String> {
    let name = tcx.crate_name(LOCAL_CRATE).to_string();
    let _source_crate = crate_discovery::SourceCrate::enter(LOCAL_CRATE.as_def_id());
    let mut projection = Projection {
        tcx,
        implementations: None,
        described: HashMap::new(),
        facts: NativeFacts::new(),
    };
    let mut direct = Vec::new();
    for path in requests
        .iter()
        .filter(|path| path.split("::").next() == Some(name.as_str()))
    {
        let _scope = super::HeaderQuery::enter(path);
        if let Some(def) = projection.resolve(path)?
            && !injected.contains(&def)
        {
            direct.push((path.clone(), def));
        }
    }
    let names = public_paths::LocalExportPaths::enter(tcx, &direct);
    let mut pending = VecDeque::from(direct);
    let mut selected_paths = HashSet::new();
    while let Some((path, def)) = pending.pop_front() {
        if !selected_paths.insert(path.clone()) {
            continue;
        }
        let _scope = super::HeaderQuery::enter(&path);
        for dependency in projection.select(&path, def)? {
            if dependency.is_local() && !injected.contains(&dependency) {
                pending.push_back((crate_discovery::visible_path(tcx, dependency), dependency));
            }
        }
    }
    if !projection.facts.items.is_empty() {
        projection.facts.type_names = names.type_names(BTreeMap::from([(
            name,
            public_paths::crate_public_root(tcx, LOCAL_CRATE),
        )]));
    }
    Ok(projection.facts)
}

/// One resolved header and its declaration identity, shared across every spelling of that definition.
struct Header {
    item: RustItemMetadata,
    declaration: NativeDeclaration,
    named: Vec<DefId>,
}

/// Header selection is deliberately scoped to one resolved crate and the source imports this request named.
struct Projection<'tcx> {
    tcx: TyCtxt<'tcx>,
    implementations: Option<Implementations<'tcx>>,
    described: HashMap<DefId, Header>,
    facts: NativeFacts,
}

impl<'tcx> Projection<'tcx> {
    /// Resolve a source path from Rust's public module and associated declaration tables.
    fn resolve(&mut self, path: &str) -> Result<Option<DefId>, String> {
        let tcx = self.tcx;
        let mut current = LOCAL_CRATE.as_def_id();
        for segment in path.split("::").skip(1) {
            let child = match tcx.def_kind(current) {
                DefKind::Mod => crate_discovery::module_children(tcx, current)
                    .iter()
                    .filter(|child| child.vis.is_public() && child.ident.name.as_str() == segment)
                    .filter_map(|child| child.res.opt_def_id())
                    .min_by_key(|child| crate_discovery::resolution_rank(tcx.def_kind(*child))),
                DefKind::Struct | DefKind::Enum | DefKind::Union | DefKind::Trait => {
                    self.associated(current, segment)?
                }
                _ => return Err(format!("Rust header `{path}` has no associated declarations")),
            };
            let Some(child) = child else { return Ok(None) };
            current = child;
        }
        Ok(Some(current))
    }

    /// Associated paths name exact header owners. A direct import cannot disambiguate overloaded inherent methods.
    fn associated(&mut self, owner: DefId, name: &str) -> Result<Option<DefId>, String> {
        let tcx = self.tcx;
        let find = |definition: DefId| tcx.associated_item_def_ids(definition).iter().copied();
        let wanted = |&item: &DefId| -> bool {
            tcx.opt_item_name(item).is_some_and(|ident| ident.as_str() == name) && tcx.visibility(item).is_public()
        };
        if tcx.def_kind(owner) == DefKind::Trait {
            return Ok(find(owner).find(wanted));
        }
        let methods = self.implementations().inherent(owner).iter().copied();
        let mut found = methods.flat_map(find).filter(wanted);
        let selected = found.next();
        if found.next().is_some() {
            return Err(format!(
                "Rust header `{}::{name}` has more than one inherent declaration",
                crate_discovery::visible_path(tcx, owner),
            ));
        }
        Ok(selected)
    }

    /// Bind one public spelling while keeping the defining library and declaration identity intact.
    fn select(&mut self, path: &str, def: DefId) -> Result<Vec<DefId>, String> {
        let fresh = !self.described.contains_key(&def);
        if fresh {
            let header = self.describe(path, def)?;
            self.described.insert(def, header);
        }
        let header = &self.described[&def];
        let mut item = header.item.clone();
        item.canonical_path = path.to_owned();
        let definition = crate_discovery::visible_path(self.tcx, def);
        item.definition_path = (definition != path).then_some(definition);
        self.facts.items.insert(path.to_owned(), item);
        self.facts.declarations.insert(
            path.to_owned(),
            declarations::binding(self.tcx, path, header.declaration.clone()),
        );
        Ok(if fresh { header.named.clone() } else { Vec::new() })
    }

    /// Use the ordinary item metadata shape while allowing only queries that inspect resolved headers.
    fn describe(&mut self, path: &str, def: DefId) -> Result<Header, String> {
        let tcx = self.tcx;
        let mut named = HashSet::new();
        let mut item = match tcx.def_kind(def) {
            DefKind::Fn | DefKind::AssocFn => item_descriptions::describe(tcx, def, path, &mut named),
            DefKind::Struct | DefKind::Enum | DefKind::Union => {
                let mut info = item_descriptions::layout_type_info(tcx, def, &mut named);
                let implementations = self.implementations();
                info.methods = item_descriptions::inherent_methods(tcx, implementations.inherent(def), &mut named);
                info.implemented_traits = implementations.for_type(def, &mut named);
                self.nominal_metadata(path, def, RustItemKind::Type(info))
            }
            DefKind::Trait => {
                let implementations = self.implementations().for_trait(def);
                let info = item_descriptions::trait_info_with_implementations(tcx, def, &mut named, implementations);
                self.nominal_metadata(path, def, RustItemKind::Trait(info))
            }
            other => {
                return Err(format!(
                    "Rust header `{path}` requires an unsupported {other:?} declaration"
                ));
            }
        };
        if !tcx.visibility(def).is_public() {
            item.visibility = RustVisibility::Restricted;
        }
        let definition = declarations::definition_key(tcx, def)
            .ok_or_else(|| format!("Rust header `{path}` has no stable declaration identity"))?;
        let fields = self.fields(def, &mut named);
        let mut references = named
            .iter()
            .copied()
            .filter(|&dependency| dependency != def)
            .filter_map(|dependency| declarations::definition_key(tcx, dependency))
            .collect::<Vec<_>>();
        references.sort_unstable();
        references.dedup();
        let declaration = NativeDeclaration {
            definition,
            defining_library: tcx.crate_name(def.krate).to_string(),
            alias: None,
            exporting_library: None,
            signature_digest: None,
            body_digest: None,
            references,
            fields,
        };
        let mut named = named.into_iter().collect::<Vec<_>>();
        named.sort_unstable_by_key(|&dependency| tcx.def_path_hash(dependency));
        Ok(Header {
            item,
            declaration,
            named,
        })
    }

    /// Keep a nominal header's scoped visibility while retaining the resolved declaration as its identity.
    fn nominal_metadata(&self, path: &str, def: DefId, kind: RustItemKind) -> RustItemMetadata {
        let visibility = if self.tcx.visibility(def).is_public() {
            RustVisibility::Public
        } else {
            RustVisibility::Restricted
        };
        RustItemMetadata {
            canonical_path: path.to_owned(),
            definition_path: None,
            visibility,
            kind,
        }
    }

    /// Share checked storage slot and field type records with native library publication.
    fn fields(&self, def: DefId, named: &mut HashSet<DefId>) -> Vec<NativeStoredField> {
        if !matches!(self.tcx.def_kind(def), DefKind::Struct | DefKind::Enum | DefKind::Union) {
            return Vec::new();
        }
        thread_safety::stored_fields(self.tcx, def)
            .into_iter()
            .map(|slot| {
                named.extend(slot.dependencies.iter().copied());
                let mut type_records = slot
                    .dependencies
                    .into_iter()
                    .filter_map(|dependency| declarations::definition_key(self.tcx, dependency))
                    .collect::<Vec<_>>();
                type_records.sort_unstable();
                NativeStoredField {
                    field: slot.field,
                    type_records,
                }
            })
            .collect()
    }

    /// Read Rust impl headers once, only when an imported type or trait needs them.
    fn implementations(&mut self) -> &Implementations<'tcx> {
        self.implementations
            .get_or_insert_with(|| Implementations::collect(self.tcx))
    }
}

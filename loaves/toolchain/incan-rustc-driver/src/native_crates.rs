//! Resolve checked native crate identities to exact unit and selected Loaf artifacts, using rustc's extern
//! declarations.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::plan::{CalleeKind, Constant, Operand, OperandKind, Plan, PlanType, RvalueKind, StatementKind};
use incan_driver::unit::UnitLoaf;
use incan_frontend::loaf_index::{LoafNativeClosure, NativeAnchors};
use incan_loaf_names::native_crate_name;
use rustc_ast::{
    self as ast,
    visit::{self, Visitor},
};
use rustc_data_structures::unord::UnordSet;
use rustc_hir::def_id::{CrateNum, DefId, LocalDefId};
use rustc_middle::ty::TyCtxt;
use rustc_span::Symbol;

/// Load the explicit aliases named directly by a block's retained constants and linked guarded calls.
fn body_crate_roots(plan: &Plan) -> impl Iterator<Item = &str> {
    plan.functions
        .iter()
        .flat_map(|function| &function.blocks)
        .flat_map(|block| {
            let constants = block.statements.iter().filter_map(|statement| {
                let StatementKind::Assign(_, value) = &statement.kind else {
                    return None;
                };
                let RvalueKind::Use(Operand {
                    kind: OperandKind::Literal(Constant::RustItem(path, _)),
                    ..
                }) = &value.kind
                else {
                    return None;
                };
                callee_root(path)
            });
            let guarded = match &block.terminator.kind {
                crate::plan::TerminatorKind::Call(callee, ..) => match &callee.kind {
                    CalleeKind::LinkedStaticMethod(path, _) => callee_root(path),
                    _ => None,
                },
                _ => None,
            };
            constants.chain(guarded)
        })
}

/// The checked native roots shared by AST loading and optional development-library preparation.
pub(crate) fn native_roots(plan: &Plan) -> BTreeSet<&str> {
    let mut roots: BTreeSet<_> = plan
        .externals
        .iter()
        .filter_map(|external| callee_root(&external.path))
        .chain(nominal_paths(plan).filter_map(callee_root))
        .collect();
    roots.extend(body_crate_roots(plan));
    if plan.functions.iter().any(|function| {
        function.locals.iter().any(|local| {
            matches!(
                local.ty,
                PlanType::Generator(..)
                    | PlanType::GeneratorMutRef(..)
                    | PlanType::GeneratorYield(..)
                    | PlanType::GeneratorYieldRef(..)
            )
        })
    }) {
        roots.insert("incan_std_primitives");
    }
    for function in &plan.functions {
        let Some(callee) = &function.future_callee else {
            continue;
        };
        let path = match &callee.kind {
            CalleeKind::External(path) | CalleeKind::Instantiated(path, _) | CalleeKind::FutureMethod(path, _) => path,
            _ => continue,
        };
        if let Some(root) = callee_root(path) {
            roots.insert(root);
        }
    }
    roots
}

/// Native nominal paths retained by lowered class and enum declarations.
fn nominal_paths(plan: &Plan) -> impl Iterator<Item = &str> {
    plan.models
        .iter()
        .map(|model| model.library_item.as_str())
        .chain(plan.enums.iter().map(|value| value.library_item.as_str()))
        .filter(|path| !path.is_empty())
}

/// Native wrapper paths in declarations require explicit aliases even when no executable call names their crate.
pub(crate) fn declaration_roots(krate: &ast::Crate) -> BTreeSet<&'static str> {
    let mut visitor = DeclarationRoots { roots: BTreeSet::new() };
    visitor.visit_crate(krate);
    visitor.roots
}

/// Read the backend's actual wrapper paths, rather than reconstructing carrier usage from incidental calls.
struct DeclarationRoots {
    roots: BTreeSet<&'static str>,
}

impl<'ast> Visitor<'ast> for DeclarationRoots {
    /// Keep wrapper crate bindings independent of call and constant requirements, including nested type arguments.
    fn visit_path(&mut self, path: &'ast ast::Path) {
        if path.segments.len() > 1
            && let Some(segment) = path
                .segments
                .iter()
                .find(|segment| segment.ident.name != rustc_span::kw::PathRoot)
        {
            match segment.ident.name.as_str() {
                "incan_native_runtime" => {
                    self.roots.insert("incan_native_runtime");
                }
                "incan_std_primitives" => {
                    self.roots.insert("incan_std_primitives");
                }
                _ => {}
            }
        }
        visit::walk_path(self, path);
    }
}

/// Select extern prelude roots of the procedural attributes and derives the compiler actually emitted.
pub(crate) fn macro_attribute_roots(krate: &ast::Crate) -> BTreeSet<rustc_span::Symbol> {
    let mut visitor = MacroAttributeRoots::default();
    visitor.visit_crate(krate);
    visitor.roots
}

/// Gather only qualified attribute names and the qualified paths inside a compiler-emitted derive list.
#[derive(Default)]
struct MacroAttributeRoots {
    roots: BTreeSet<rustc_span::Symbol>,
}

impl MacroAttributeRoots {
    /// An absolute path and an extern-prelude path share the first named segment as their artifact binding.
    fn record_path(&mut self, segments: impl IntoIterator<Item = rustc_span::Symbol>) {
        let mut segments = segments.into_iter().filter(|name| *name != rustc_span::kw::PathRoot);
        if let (Some(root), Some(_)) = (segments.next(), segments.next()) {
            self.roots.insert(root);
        }
    }
}

impl<'ast> Visitor<'ast> for MacroAttributeRoots {
    /// Derive paths live in attribute tokens and are not visited as declaration type paths.
    fn visit_attribute(&mut self, attribute: &'ast ast::Attribute) {
        self.record_path(attribute.path());
        if attribute.has_name(rustc_span::sym::derive)
            && let Some(derives) = attribute.meta_item_list()
        {
            for path in derives.iter().filter_map(ast::MetaItemInner::meta_item) {
                self.record_path(path.path.segments.iter().map(|segment| segment.ident.name));
            }
        }
        visit::walk_attribute(self, attribute);
    }
}

/// Select exact artifacts needed by a checked plan, and by the library's root re-exports (`facades`), from direct
/// inputs and its reached Loaves' native closures. A root re-export of a Rust item names that item's crate, which the
/// unit declares as it declares a crate its bodies call, so it is linked the same way.
/// Every offered binding of a required root must name the same complete artifact. Compiled providers and checked
/// source interfaces both contribute their exact native dependencies, including dependencies used by governed source
/// templates. A direct input cannot replace a provider's native type identity: its exported fields and signatures
/// still refer to the selected artifact. Private provider aliases enter only native compilation, after source
/// checking; transitive imports remain private, and conflicting artifacts require rebuilding and publishing a
/// coherent dependency closure.
/// Ambient standard packages contribute bindings only when the checked executable declaration closure reaches
/// them. Explicit non-standard providers retain their existing exact-binding authority.
/// A toolchain-provided facade can supply its own profile archive only when the checked declaration closure
/// reaches it and the plan requires its native root. These ambient archives are omitted from the direct inputs.
/// Each closure's anchored references resolve against the current home's `anchors`.
pub(crate) fn link_externs(
    plan: &crate::plan::Plan,
    facades: &[crate::library_exports::LibraryFacade],
    direct: &[(String, PathBuf)],
    loaves: &[UnitLoaf],
    reached: &BTreeSet<String>,
    anchors: &NativeAnchors,
    local_crate: Option<&str>,
) -> Result<Vec<(String, PathBuf)>, String> {
    let roots = native_roots(plan)
        .into_iter()
        .chain(
            facades
                .iter()
                .filter_map(crate::library_exports::LibraryFacade::native_root),
        )
        .filter(|root| !matches!(*root, "" | "std" | "core" | "alloc" | "crate") && Some(*root) != local_crate)
        .collect::<BTreeSet<_>>();
    let closures = loaves
        .iter()
        .filter(|loaf| !loaf.standard || reached.contains(&loaf.name))
        .map(|loaf| LoafNativeClosure::read(&loaf.dir, &loaf.name, anchors).map_err(|error| error.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    let facade_archives: Vec<_> = loaves
        .iter()
        .filter(|loaf| loaf.toolchain_provided && reached.contains(&loaf.name))
        .filter_map(|loaf| {
            let alias = native_crate_name(&loaf.name);
            roots.contains(alias.as_str()).then(|| {
                let artifact = loaf.dir.join(format!("lib{alias}.rlib"));
                (alias, artifact)
            })
        })
        .collect();
    let mut selected = direct.to_vec();
    for root in roots {
        let mut candidates = direct
            .iter()
            .chain(closures.iter().flat_map(|closure| &closure.externs))
            .chain(&facade_archives)
            .filter(|(name, _)| name == root);
        let Some((_, artifact)) = candidates.next() else {
            if let Some(path) = nominal_paths(plan).find(|path| callee_root(path) == Some(root)) {
                return Err(format!(
                    "Rust type `{path}` has no public path in the selected native closure"
                ));
            }
            return Err(format!(
                "unsupported Body IR native dependency `{root}` in the selected Loaf closure"
            ));
        };
        for (_, other) in candidates {
            if !crate::cross_target::host_and_target_builds(artifact, other) && !same_artifact(artifact, other)? {
                return Err(format!(
                    "native dependency `{root}` names conflicting artifacts in the selected Loaf closure"
                ));
            }
        }
        if !artifact.is_file() {
            return Err(format!(
                "native dependency `{root}` artifact does not exist: {}",
                artifact.display()
            ));
        }
        if !selected.iter().any(|(name, _)| name == root) {
            selected.push((root.to_owned(), artifact.clone()));
        }
    }
    Ok(selected)
}

/// Accept relocated copies only after comparing their complete bytes; filenames and crate hashes are not proof.
fn same_artifact(left: &Path, right: &Path) -> Result<bool, String> {
    if left == right {
        return Ok(true);
    }
    let read = |path: &Path| {
        std::fs::read(path).map_err(|error| format!("cannot read native artifact {}: {error}", path.display()))
    };
    Ok(read(left)? == read(right)?)
}

/// The crate a retained callee needs loaded. A primitive method's internal owner is not a crate; its primitive
/// impl bucket belongs to the always-linked standard closure. Full path and signature validation remain separate.
pub(crate) fn callee_root(path: &str) -> Option<&str> {
    path.split("::").next().map(|root| {
        if crate::rust_facts::primitive_owner(root) {
            "core"
        } else {
            root
        }
    })
}

/// Find an explicitly imported alias, including an anonymous metadata import, before a unique canonical crate name.
/// Renamed dependencies and multiple versions must retain rustc's binding rather than selecting the first crate with a
/// matching package name. A `crate` root names this compilation's injected declarations, rather than an external
/// dependency. Repeated extern declarations must select the same artifact; conflicting bindings grant no root.
///
/// The resolver's map of extern declarations lists exactly the `extern crate` items and the crates they bind, so a
/// lookup reads those few items instead of every item of the crate. During a native compilation it is read once,
/// after expansion and outside any query ([`bind_extern_crates`]): the resolver's outputs are not hashed, so a query
/// that read them would be recomputed in every incremental session, and with it every function whose native body
/// names a crate. The bindings change only with the unit's dependencies, which rustc's incremental state is keyed by.
pub(crate) fn root(tcx: TyCtxt<'_>, name: &str) -> Option<DefId> {
    if name == "crate"
        || (crate::adapter::mixed_active() && tcx.crate_name(rustc_hir::def_id::LOCAL_CRATE).as_str() == name)
    {
        return Some(rustc_hir::def_id::LOCAL_CRATE.as_def_id());
    }
    let imported: UnordSet<CrateNum> = match bound_extern_crates() {
        Some(bound) => named_crates(&bound, name),
        None => named_crates(&extern_crates(tcx), name),
    };
    if !imported.is_empty() {
        return imported.get_only().map(|krate| krate.as_def_id());
    }
    let mut candidates = tcx
        .crates(())
        .iter()
        .filter(|krate| tcx.crate_name(**krate).as_str() == name);
    let found = candidates.next()?.as_def_id();
    if candidates.next().is_some() {
        return None;
    }
    Some(found)
}

/// Each `extern crate` item's binding: the name it binds and the crate it imports.
fn extern_crates(tcx: TyCtxt<'_>) -> UnordSet<(String, CrateNum)> {
    tcx.resolutions(())
        .extern_crate_map
        .items()
        .filter_map(|(item, krate)| Some((extern_crate_alias(tcx, *item)?.as_str().to_owned(), *krate)))
        .collect()
}

/// The crates bound to `name`.
fn named_crates(bound: &UnordSet<(String, CrateNum)>, name: &str) -> UnordSet<CrateNum> {
    bound
        .items()
        .filter(|(alias, _)| alias == name)
        .map(|(_, krate)| *krate)
        .collect()
}

/// The current native compilation's `extern crate` bindings, read once after expansion.
static EXTERN_CRATES: Mutex<Option<Arc<UnordSet<(String, CrateNum)>>>> = Mutex::new(None);

/// Read this compilation's `extern crate` bindings once, outside any query, for the roots its native bodies name.
pub(crate) fn bind_extern_crates(tcx: TyCtxt<'_>) {
    if let Ok(mut slot) = EXTERN_CRATES.lock() {
        *slot = Some(Arc::new(extern_crates(tcx)));
    }
}

/// Forget the bindings when a native compilation ends; their crate numbers belong to its session.
pub(crate) fn release_extern_crates() {
    if let Ok(mut slot) = EXTERN_CRATES.lock() {
        *slot = None;
    }
}

/// The bindings `bind_extern_crates` read for the running native compilation; `None` before it or after release.
fn bound_extern_crates() -> Option<Arc<UnordSet<(String, CrateNum)>>> {
    EXTERN_CRATES.lock().ok()?.clone()
}

/// The name an `extern crate` item binds: its alias, or for `as _` the crate it names.
fn extern_crate_alias(tcx: TyCtxt<'_>, item: LocalDefId) -> Option<Symbol> {
    let rustc_hir::ItemKind::ExternCrate(original, binding) = tcx.hir_expect_item(item).kind else {
        return None;
    };
    if binding.name == rustc_span::kw::Underscore {
        return Some(original.unwrap_or(binding.name));
    }
    Some(binding.name)
}

#[cfg(test)]
mod tests {
    use super::link_externs;
    use crate::library_exports::LibraryFacade;
    use crate::plan::Plan;
    use incan_driver::unit::UnitLoaf;
    use incan_frontend::loaf_index::NativeAnchors;
    use incan_mir_plan_native::types::source_span;
    use std::collections::BTreeSet;

    /// The native link boundary names a signature type that has no path through a bound crate.
    #[test]
    fn rejects_a_native_type_with_no_bound_public_path() -> Result<(), Box<dyn std::error::Error>> {
        let span = source_span("lib.incn", 1, 1);
        let mut model =
            crate::plan::ModelDeclaration::new("Value".into(), false, Vec::new(), Vec::new(), Vec::new(), span.clone());
        model.library_item = "value_owner::Value".into();
        let plan = Plan::new(Vec::new(), vec![model], Vec::new(), Vec::new(), span);
        let linked = link_externs(&plan, &[], &[], &[], &BTreeSet::new(), &NativeAnchors::default(), None);
        let Err(refusal) = linked else {
            return Err("unbound Rust type was accepted".into());
        };
        assert_eq!(
            refusal,
            "Rust type `value_owner::Value` has no public path in the selected native closure",
        );
        Ok(())
    }

    /// A library whose root re-exports a Rust item of a crate it reaches only through another Loaf (`pub from
    /// pub::models.keys import read_key`, where `models` links `native`) and whose bodies call nothing passes rustc
    /// `--extern native=…`, the artifact `models`' native closure names, as a body calling `native` would. Without
    /// the facade the crate is not linked.
    #[test]
    fn a_root_reexport_links_the_crate_it_names() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let native = root.path().join("libnative.rlib");
        std::fs::write(&native, b"native")?;
        let models = root.path().join("models");
        std::fs::create_dir(&models)?;
        let models_rlib = models.join("libmodels.rlib");
        std::fs::write(&models_rlib, b"models")?;
        let closure = serde_json::json!({ "externs": [["native", native]], "search": [] });
        std::fs::write(models.join("models.native.json"), serde_json::to_vec(&closure)?)?;
        let loaves = [UnitLoaf {
            key: "models".into(),
            name: "models".into(),
            dir: models,
            standard: false,
            toolchain_provided: false,
            source_root: None,
        }];
        let direct = [("models".to_owned(), models_rlib)];
        let plan = Plan::new(
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            source_span("lib.incn", 1, 1),
        );
        let link = |facades: &[LibraryFacade]| {
            link_externs(
                &plan,
                facades,
                &direct,
                &loaves,
                &BTreeSet::new(),
                &NativeAnchors::default(),
                None,
            )
        };

        let without = link(&[])?;
        assert!(!without.iter().any(|(name, _)| name == "native"), "{without:?}");
        let with = link(&[LibraryFacade::new("read_key", "::native::read_key")])?;
        assert!(with.contains(&("native".to_owned(), native)), "{with:?}");
        assert!(with.iter().any(|(name, _)| name == "models"), "{with:?}");
        Ok(())
    }
}

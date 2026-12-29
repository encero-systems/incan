//! Project rustc definitions into the shared graph schema. Source coordinates never enter declaration identities.

use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};

use incan_codegraph::{
    CodegraphCanonicalSymbolId, CodegraphDeclarationRecord, CodegraphFileRecord, CodegraphIdentitySpan,
    CodegraphImportBinding, CodegraphImportRecord, CodegraphLanguage, CodegraphModuleRecord, CodegraphProvenance,
    CodegraphRecord, CodegraphSourceSpan, CodegraphStableDeclarationId, CodegraphStableDeclarationLocation,
    CodegraphSymbolOrigin,
};
use incan_driver::inspect::codegraph::codegraph_canonical_identity;
use incan_semantics_core::body_ir::rust_item_identity;
use rustc_hir::{ItemKind, def::DefKind, def_id::DefId};
use rustc_middle::ty::TyCtxt;
use rustc_middle::ty::print::{with_no_trimmed_paths, with_no_visible_paths, with_resolve_crate_name};
use rustc_span::{FileName, Pos, Span};

/// The item record's span-free identity, with the same spelling in local and external rustc sessions.
pub(crate) fn definition_identity(tcx: TyCtxt<'_>, def: DefId) -> String {
    let def = declaration(tcx, def);
    with_resolve_crate_name!(with_no_trimmed_paths!(with_no_visible_paths!({
        let logical = path(tcx, def);
        match crate::rust_facts::native_item_kind(tcx, def) {
            DefKind::Fn | DefKind::AssocFn => {
                let signature = tcx.fn_sig(def).instantiate_identity().skip_normalization();
                format!("{logical}|{signature}")
            }
            _ => logical,
        }
    })))
}

/// A logical definition path, replacing rustc's traversal-numbered impl segments with their semantic owner.
pub fn path(tcx: TyCtxt<'_>, def: DefId) -> String {
    let def = declaration(tcx, def);
    if let DefKind::Impl { of_trait } = tcx.def_kind(def) {
        let self_ty = tcx.type_of(def).instantiate_identity().skip_normalization();
        let trait_name = of_trait.then(|| {
            let reference = tcx.impl_trait_ref(def).instantiate_identity().skip_normalization();
            let arguments = reference
                .args
                .iter()
                .skip(1)
                .map(|argument| argument.to_string())
                .collect::<Vec<_>>();
            let suffix = if arguments.is_empty() {
                String::new()
            } else {
                format!("<{}>", arguments.join(", "))
            };
            format!("{}{suffix}", path(tcx, reference.def_id))
        });
        return format!(
            "{}::<{}{}>",
            path(tcx, tcx.parent(def)),
            self_ty,
            trait_name.map(|name| format!(" as {name}")).unwrap_or_default()
        );
    }
    let Some(parent) = tcx.opt_parent(def) else {
        return tcx.crate_name(def.krate).to_string();
    };
    let name = tcx
        .opt_item_name(def)
        .map(|name| name.to_string())
        .unwrap_or_else(|| tcx.def_path_str(def));
    format!("{}::{name}", path(tcx, parent))
}

/// A span-free key; signatures separate impl blocks while methods retain their semantic self/trait owner.
pub fn identity(tcx: TyCtxt<'_>, def: DefId) -> CodegraphStableDeclarationId {
    let def = declaration(tcx, def);
    let key = definition_identity(tcx, def);
    let (logical, callable_signature) = key
        .split_once('|')
        .map_or((key.as_str(), None), |(logical, signature)| (logical, Some(signature)));
    let signature = match tcx.def_kind(def) {
        DefKind::Fn | DefKind::AssocFn => callable_signature.map(str::to_owned),
        DefKind::Impl { .. } => Some(
            tcx.associated_item_def_ids(def)
                .iter()
                .map(|item| path(tcx, *item))
                .collect::<Vec<_>>()
                .join(","),
        ),
        _ => Some(logical.to_owned()),
    };
    CodegraphStableDeclarationId {
        namespace: "ordinary_lexical".to_owned(),
        origin: CodegraphSymbolOrigin::RustCrate {
            path: logical.split("::").map(str::to_owned).collect(),
        },
        declaration_name: tcx
            .opt_item_name(def)
            .map(|name| name.to_string())
            .unwrap_or_else(|| logical.to_owned()),
        declaration_kind: kind(tcx.def_kind(def)).to_owned(),
        location: CodegraphStableDeclarationLocation::ModuleLevel,
        signature,
    }
}

/// Tuple and unit constructors refer to the declared struct or enum variant rather than an unexported synthetic item.
fn declaration(tcx: TyCtxt<'_>, def: DefId) -> DefId {
    if matches!(tcx.def_kind(def), DefKind::Ctor(..)) {
        tcx.parent(def)
    } else {
        def
    }
}

/// Export-local linkage derived from the durable identity, never from rustc's local definition index.
pub fn id(tcx: TyCtxt<'_>, def: DefId) -> String {
    let stable = identity(tcx, def);
    let text = format!("{:?}", stable);
    format!(
        "rust:{}:{}",
        path(tcx, def),
        hex::encode(Sha256::digest(text.as_bytes()))
    )
}

/// Map rustc categories into language-independent declaration kinds.
pub fn kind(kind: DefKind) -> &'static str {
    match kind {
        DefKind::Fn => "function",
        DefKind::AssocFn => "method",
        DefKind::Struct => "struct",
        DefKind::Enum => "enum",
        DefKind::Trait => "trait",
        DefKind::Impl { .. } => "impl",
        DefKind::Mod => "module",
        DefKind::TyAlias | DefKind::AssocTy => "type_alias",
        DefKind::Const { .. } | DefKind::AssocConst { .. } => "const",
        DefKind::Static { .. } => "static",
        DefKind::Variant => "enum_variant",
        DefKind::Field => "field",
        _ => "declaration",
    }
}

/// Project a real source span, including byte offsets relative to its own source file; expansions use call sites. The
/// file is spelled with `/` on every host: record IDs hold it, and the graph finds the source root in them by that
/// spelling, so that no published ID keeps the producer's own path.
pub fn span(tcx: TyCtxt<'_>, span: Span) -> Option<CodegraphSourceSpan> {
    let map = tcx.sess.source_map();
    let span = span.source_callsite();
    if span.is_dummy() {
        return None;
    }
    let start = map.lookup_char_pos(span.lo());
    let end = map.lookup_char_pos(span.hi());
    let FileName::Real(file) = &start.file.name else {
        return None;
    };
    Some(CodegraphSourceSpan {
        file: incan_loaf_names::portable(file.local_path()?),
        start: (span.lo() - start.file.start_pos).to_usize(),
        end: (span.hi() - start.file.start_pos).to_usize(),
        start_line: start.line,
        start_column: start.col.to_usize() + 1,
        end_line: end.line,
        end_column: end.col.to_usize() + 1,
    })
}

/// The module owning a definition, skipping impl and trait owners while keeping the source declaration identity.
pub fn module(tcx: TyCtxt<'_>, mut def: DefId) -> DefId {
    while tcx.def_kind(def) != DefKind::Mod {
        let Some(parent) = tcx.opt_parent(def) else {
            break;
        };
        def = parent;
    }
    def
}

/// Module nodes and their declaration nodes have distinct linkage ids, as they do in the Incan exporter.
pub fn module_id(tcx: TyCtxt<'_>, def: DefId) -> String {
    format!("module:{}", id(tcx, module(tcx, def)))
}

/// Return whether this rustc definition has a declaration record in the source graph.
pub(crate) fn represented_declaration(kind: DefKind) -> bool {
    matches!(
        kind,
        DefKind::Fn
            | DefKind::AssocFn
            | DefKind::Struct
            | DefKind::Enum
            | DefKind::Trait
            | DefKind::Impl { .. }
            | DefKind::Mod
            | DefKind::TyAlias
            | DefKind::AssocTy
            | DefKind::Const { .. }
            | DefKind::AssocConst { .. }
            | DefKind::Static { .. }
            | DefKind::Variant
            | DefKind::Field
    )
}

/// Link a body to its nearest represented declaration through rustc's parent relation. A closure expression keeps
/// its own type tables and fact IDs, but navigation follows the enclosing declaration rather than a missing node.
pub fn owner_id(tcx: TyCtxt<'_>, mut def: DefId) -> String {
    while !represented_declaration(tcx.def_kind(def)) {
        let Some(parent) = tcx.opt_parent(def) else {
            break;
        };
        def = parent;
    }
    id(tcx, def)
}

/// A checked declaration's native signature and, when selectable by Incan, its defining path.
pub(crate) struct GraphSignature {
    /// Semantic digest of the producer's checked declaration row.
    pub(crate) digest: String,
    /// The defining path selected by native lookup, when the item has an Incan binding.
    pub(crate) interop_path: Option<String>,
}

/// Project the extracted item records with source anchors from the same checked session.
/// Module and member anchors outside the library declaration vocabulary retain their graph locations.
pub(crate) fn declarations(
    tcx: TyCtxt<'_>,
    mut items: HashMap<DefId, GraphSignature>,
    records: &mut Vec<CodegraphRecord>,
) {
    let mut files = BTreeSet::new();
    for local in tcx.iter_local_def_id() {
        if crate::adapter::mixed_incan_definition(tcx, local) {
            continue;
        }
        let def = local.to_def_id();
        if !represented_declaration(tcx.def_kind(def)) {
            continue;
        }
        let source = span(tcx, tcx.def_span(def));
        if let Some(source) = &source {
            if files.insert(source.file.clone()) {
                records.push(CodegraphRecord::File(CodegraphFileRecord {
                    id: format!("file:{}", source.file),
                    language: CodegraphLanguage::Rust,
                    path: source.file.clone(),
                    size_bytes: std::fs::metadata(&source.file)
                        .map(|file| usize::try_from(file.len()).unwrap_or(0))
                        .unwrap_or(0),
                    provenance: CodegraphProvenance::Source,
                    degraded: false,
                }));
            }
        }
        if tcx.def_kind(def) == DefKind::Mod {
            let module_path: Vec<_> = path(tcx, def).split("::").map(str::to_owned).collect();
            records.push(CodegraphRecord::Module(CodegraphModuleRecord {
                id: module_id(tcx, def),
                language: CodegraphLanguage::Rust,
                file_id: source
                    .as_ref()
                    .map(|span| format!("file:{}", span.file))
                    .unwrap_or_default(),
                module_path: module_path.clone(),
                namespace_path: module_path,
                internal: false,
                name: path(tcx, def),
                span: source.clone(),
                provenance: CodegraphProvenance::RustInspection,
                degraded: false,
            }));
        }
        let stable = identity(tcx, def);
        let signature = items.remove(&def);
        let canonical = canonical_identity(tcx, def, &stable, signature.as_ref());
        records.push(CodegraphRecord::Declaration(CodegraphDeclarationRecord {
            id: id(tcx, def),
            language: CodegraphLanguage::Rust,
            module_id: module_id(tcx, def),
            kind: kind(tcx.def_kind(def)).to_owned(),
            name: stable.declaration_name.clone(),
            visibility: if tcx.visibility(def).is_public() {
                "public"
            } else {
                "private"
            }
            .to_owned(),
            type_params: Vec::new(),
            signature: stable.signature.clone(),
            canonical_identity: Some(canonical),
            stable_identity: Some(stable),
            semantic_digest: signature.map(|signature| signature.digest),
            doc_digest: None,
            span: source,
            provenance: CodegraphProvenance::RustInspection,
            degraded: false,
        }));
    }
    imports(tcx, records);
}

/// Use the checker's identity for an admitted native definition. Rust-only definitions carry their own checked span.
fn canonical_identity(
    tcx: TyCtxt<'_>,
    def: DefId,
    stable: &CodegraphStableDeclarationId,
    signature: Option<&GraphSignature>,
) -> CodegraphCanonicalSymbolId {
    if let Some(identity) = signature
        .and_then(|signature| signature.interop_path.as_deref())
        .and_then(rust_item_identity)
    {
        return codegraph_canonical_identity(&identity);
    }
    let span = tcx.def_span(def);
    CodegraphCanonicalSymbolId {
        namespace: stable.namespace.clone(),
        origin: stable.origin.clone(),
        declaration_name: stable.declaration_name.clone(),
        declaration_kind: stable.declaration_kind.clone(),
        scope_discriminant: None,
        declaration_span: CodegraphIdentitySpan {
            start: span.lo().to_usize(),
            end: span.hi().to_usize(),
        },
    }
}

/// Retain resolved source imports and their aliases, excluding rustc's synthetic prelude import.
fn imports(tcx: TyCtxt<'_>, records: &mut Vec<CodegraphRecord>) {
    for item in tcx.hir_crate_items(()).free_items() {
        let item = tcx.hir_item(item);
        if let ItemKind::Use(path, _) = &item.kind {
            let Some(source) = span(tcx, item.span) else {
                continue;
            };
            let mut targets: Vec<_> = path.res.iter().flatten().filter_map(|res| res.opt_def_id()).collect();
            targets.sort_by_cached_key(|def| crate::rust_graph_records::path(tcx, *def));
            targets.dedup();
            let alias = item
                .kind
                .ident()
                .map(|ident| ident.name.to_string())
                .unwrap_or_default();
            let owner = module(tcx, tcx.parent(item.owner_id.to_def_id()));
            records.push(CodegraphRecord::Import(CodegraphImportRecord {
                id: format!("import:{}", tcx.def_path_str(item.owner_id)),
                language: CodegraphLanguage::Rust,
                module_id: module_id(tcx, owner),
                kind: "use".to_owned(),
                path: path
                    .segments
                    .iter()
                    .map(|segment| segment.ident.name.to_string())
                    .collect::<Vec<_>>()
                    .join("::"),
                items: targets
                    .iter()
                    .map(|def| crate::rust_graph_records::path(tcx, *def))
                    .collect(),
                bindings: targets
                    .iter()
                    .map(|def| CodegraphImportBinding {
                        local_name: alias.clone(),
                        canonical_identity: None,
                        stable_identity: Some(identity(tcx, *def)),
                    })
                    .collect(),
                alias: Some(alias),
                visibility: if tcx.visibility(item.owner_id).is_public() {
                    "public"
                } else {
                    "private"
                }
                .to_owned(),
                span: Some(source),
                provenance: CodegraphProvenance::RustInspection,
                degraded: false,
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CodegraphFileRecord, CodegraphLanguage, CodegraphProvenance, CodegraphRecord, TyCtxt, span};
    use std::collections::BTreeSet;

    /// The crate's source files and the result of comparing its two graph-writing lifetimes.
    #[derive(Default)]
    struct Files {
        files: BTreeSet<String>,
        comparison: Option<Result<(), String>>,
        root: std::path::PathBuf,
    }

    impl rustc_driver::Callbacks for Files {
        /// Read source anchors, compare streamed and collected graphs, then stop before code generation.
        fn after_analysis(
            &mut self,
            _compiler: &rustc_interface::interface::Compiler,
            tcx: TyCtxt<'_>,
        ) -> rustc_driver::Compilation {
            for id in tcx.hir_crate_items(()).free_items() {
                self.files
                    .extend(span(tcx, tcx.def_span(id.owner_id.to_def_id())).map(|span| span.file));
            }
            self.comparison = Some(compare_streamed_graph(tcx, &self.root).map_err(|error| error.to_string()));
            rustc_driver::Compilation::Stop
        }
    }

    /// rustc joins a module's file to its crate's folder with the host's separator. The graph's file is spelled with
    /// `/` all the same, still names the file, and its published ID does not keep the folder it was built in.
    #[test]
    fn a_rust_file_is_published_without_the_folder_it_was_built_in() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let root = incan_loaf_names::physical(directory.path())?;
        std::fs::create_dir(root.join("inner"))?;
        std::fs::write(
            root.join("lib.rs"),
            "pub mod inner;\npub use inner::deep::Deep;\npub struct Outer;\n\
             pub fn make() -> Deep { helper(); helper(); Deep }\nfn helper() {}\n",
        )?;
        std::fs::write(root.join("inner/mod.rs"), "pub mod deep;\n")?;
        std::fs::write(root.join("inner/deep.rs"), "pub struct Deep;\n")?;
        let arguments = [
            "incan-rustc-driver".to_owned(),
            "--sysroot".to_owned(),
            crate::identity::loaded_test_sysroot()?.display().to_string(),
            "--edition=2024".to_owned(),
            "--crate-type=rlib".to_owned(),
            "--crate-name=files".to_owned(),
            root.join("lib.rs").display().to_string(),
        ];
        let mut files = Files {
            root: root.clone(),
            ..Files::default()
        };
        rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(&arguments, &mut files))
            .map_err(|_| "rustc refused the crate")?;
        files.comparison.take().ok_or("the graph comparison did not run")??;
        let expected = ["inner/deep.rs", "inner/mod.rs", "lib.rs"]
            .map(|name| format!("{}/{name}", incan_loaf_names::portable(&root)));
        assert_eq!(files.files, BTreeSet::from(expected));
        for file in files.files {
            assert!(std::path::Path::new(&file).is_file(), "{file}");
            let id = format!("file:{file}");
            let record = CodegraphRecord::File(CodegraphFileRecord {
                id: id.clone(),
                language: CodegraphLanguage::Rust,
                path: file,
                size_bytes: 0,
                provenance: CodegraphProvenance::Source,
                degraded: false,
            });
            let ids = incan_codegraph::artifact::graph_identities(&[record], &root)?;
            assert!(ids[&id].starts_with("graph:"), "{ids:?}");
        }
        Ok(())
    }

    /// Body records are absent from the batch given to the streaming writer; it produces them during the visit and
    /// preserves the collected writer's bytes, including forward links, repeated calls and portable file identities.
    fn compare_streamed_graph(tcx: TyCtxt<'_>, root: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
        use incan_codegraph::{CODEGRAPH_SCHEMA_VERSION, CodegraphHeaderRecord, CodegraphMode};
        use rustc_middle::ty::print::{with_no_trimmed_paths, with_no_visible_paths, with_resolve_crate_name};
        let mut records = vec![CodegraphRecord::Header(CodegraphHeaderRecord {
            schema_version: CODEGRAPH_SCHEMA_VERSION,
            compiler_version: incan_lang::version::INCAN_VERSION.to_owned(),
            mode: CodegraphMode::Strict,
            root_path: root.display().to_string(),
            languages: vec![CodegraphLanguage::Rust],
            package: None,
            semantic_contexts: Vec::new(),
            degraded: false,
        })];
        with_resolve_crate_name!(with_no_trimmed_paths!(with_no_visible_paths!({
            super::declarations(tcx, std::collections::HashMap::new(), &mut records);
        })));
        let declarations = records.len();
        with_resolve_crate_name!(with_no_trimmed_paths!(with_no_visible_paths!({
            crate::rust_graph_bodies::references(tcx, &mut |record| records.push(record));
        })));
        assert!(
            records[declarations..]
                .iter()
                .any(|record| matches!(record, CodegraphRecord::Reference(_)))
        );
        assert!(
            records[declarations..]
                .iter()
                .filter(|record| matches!(record, CodegraphRecord::Call(_)))
                .count()
                >= 2
        );
        let expected = incan_codegraph::artifact::encode_graph(&records, root)?;
        records.truncate(declarations);
        assert!(
            records
                .iter()
                .all(|record| !matches!(record, CodegraphRecord::Reference(_) | CodegraphRecord::Call(_)))
        );
        let mut streamed = Vec::new();
        crate::rust_codegraph::write_observed_graph(tcx, records, root, &mut streamed)?;
        assert_eq!(streamed, expected);
        Ok(())
    }
}

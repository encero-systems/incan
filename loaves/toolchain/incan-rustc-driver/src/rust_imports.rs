//! Export Rust import syntax from the compiler's ordinary source graph for Oven dependency preparation, and, with
//! `--source-graph`, what that graph's collection read and probed, which Oven keys a program or test unit by.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use internal_models::{
    RustImportRequest, RustImportRequests, SourceCollection, SourceGraphReply, SourceSurface, SourceSurfaces,
};

use incan_driver::modules::{
    SourceFileSurface, collect_library_source_graph, collect_modules_detailed_with_session, collect_source_graph_reads,
    source_file_surface,
};
use incan_driver::session::{CompilationSession, imported_rust_paths};
use incan_driver::sources::{captured_source_options, retain_import_capture};
use incan_driver::unit::{UnitDescription, UnitKind};
use incan_frontend::ast::{Declaration, ImportKind};
use incan_frontend::parsed_module::ParsedModule;
use rustc_hir::def::DefKind;
use rustc_hir::def_id::{CRATE_DEF_ID, DefId, LocalDefId};
use rustc_hir::intravisit::{self, Visitor};
use rustc_middle::ty::TyCtxt;

mod mixed_models;
pub(crate) use mixed_models::require_layout as require_mixed_model_layout;

/// Written declarations available during expansion, and callable results that must be refused after resolution.
pub(crate) struct MixedWrittenDeclarations {
    pub(crate) plan: crate::plan::Plan,
    /// The source name by which Rust calls a function of another module than the entry, beside its native name.
    pub(crate) source_names: Vec<(String, String)>,
    unsettled: Vec<(String, String)>,
}

impl MixedWrittenDeclarations {
    /// Identify a resolved Rust back-reference before diagnosing a cycle. The placeholder result of an unsettled
    /// declaration can reach name resolution, but never checking or code generation.
    pub(crate) fn require_settled(&self, tcx: TyCtxt<'_>) -> Result<(), String> {
        let Some((name, dependency)) = self.unsettled.first() else {
            return Ok(());
        };
        // A function of another module than the entry is resolved through its source-name import.
        let target = resolved_local_function(tcx, std::iter::once(name.as_str()));
        let caller = resolved_local_function(tcx, dependency.split("::").skip(1));
        if let (Some(target), Some(caller)) = (target, caller) {
            let mut reference = BackReference {
                target: target.to_def_id(),
                found: false,
            };
            reference.visit_body(tcx.hir_body_owned_by(caller));
            if reference.found {
                return Err(format!(
                    "Incan declaration `{name}`: cyclic signature inference through Rust item `{dependency}`; declare an explicit native result instead of returning an inferred capturing callable"
                ));
            }
        }
        Err(format!(
            "Incan declaration `{name}` needs an explicit native result for its callable before checking Rust item `{dependency}`"
        ))
    }
}

/// Resolve one admitted Rust module path to a local function without querying the crate-wide HIR inventory.
fn resolved_local_function<'a>(tcx: TyCtxt<'_>, segments: impl Iterator<Item = &'a str>) -> Option<LocalDefId> {
    let mut definition = CRATE_DEF_ID;
    for segment in segments {
        if tcx.def_kind(definition) != DefKind::Mod {
            return None;
        }
        definition = tcx
            .module_children_local(definition)
            .iter()
            .find(|child| child.ident.name.as_str() == segment)?
            .res
            .opt_def_id()?
            .as_local()?;
    }
    (tcx.def_kind(definition) == DefKind::Fn).then_some(definition)
}

struct BackReference {
    target: DefId,
    found: bool,
}

impl<'tcx> Visitor<'tcx> for BackReference {
    /// Check the resolved call path in the named Rust declaration, independent of Rust's body type tables.
    fn visit_expr(&mut self, expr: &'tcx rustc_hir::Expr<'tcx>) {
        use rustc_hir::{ExprKind, QPath};

        if let ExprKind::Call(callee, _) = expr.kind
            && let ExprKind::Path(QPath::Resolved(_, path)) = callee.kind
            && path.res.opt_def_id() == Some(self.target)
        {
            self.found = true;
        }
        if !self.found {
            intravisit::walk_expr(self, expr);
        }
    }
}

/// The declaration and dependency search inputs of the mixed unit's dependency-only Rust invocation.
pub(crate) struct MixedDependencyDeclarations {
    pub(crate) written: MixedWrittenDeclarations,
    pub(crate) search: Vec<rustc_session::search_paths::SearchPath>,
}

/// Dep-info discovery resolves the same Incan declarations and native dependency directories as the mixed
/// build. Derive expansion can load installed crates whose directories are retained in the unit's search index.
pub(crate) fn mixed_dependency_declarations(
    description: &str,
    arguments: &[String],
) -> Result<MixedDependencyDeclarations, Box<dyn std::error::Error>> {
    let (capture, arguments) = captured_source_options(arguments)?;
    let mut unit = UnitDescription::read(Path::new(description)).map_err(|error| error.message)?;
    let _linked_crates = unit.enter_linked_crates();
    unit.captured_sources = capture.map(Path::to_path_buf);
    let name = arguments
        .windows(2)
        .find(|options| options[0] == "--crate-name")
        .and_then(|options| options.get(1))
        .ok_or("mixed Rust dependency discovery needs a crate name")?;
    let session = CompilationSession::for_formatting(&unit).map_err(|error| error.message)?;
    let modules = if unit.kind == incan_driver::unit::UnitKind::Library {
        incan_driver::modules::collect_library_modules_detailed_with_vocabulary_source(
            unit.source.clone(),
            &session,
            None,
        )
    } else {
        collect_modules_detailed_with_session(unit.source.clone(), &session)
    }
    .map_err(|error| error.render_human())?;
    let written = mixed_declarations(
        &modules,
        &unit.source,
        session.loaves(),
        name,
        unit.source_package(),
        unit.kind == incan_driver::unit::UnitKind::Library,
    )?;
    let search = crate::native_search::dependency_directories(
        unit.externs.iter().map(|native| native.path.as_path()),
        &unit.search,
    );
    Ok(MixedDependencyDeclarations { written, search })
}

/// Project the written Incan declarations from the shared source collection. The normal native declaration
/// emitter consumes this plan header before Rust expansion, and native compilation binds the full plan to it.
/// `package` is the owner the unit's checking gives its source declarations, a program's included, so a written
/// model carries the name its checked declaration has. Only a unit that `publishes` exports its declarations.
///
/// A function of the `entry` source keeps its source name in the plan; one of another module has the native name its
/// module gives it, and its source name stays the name Rust calls it by at the crate root.
pub(crate) fn mixed_declarations(
    modules: &[ParsedModule],
    entry: &Path,
    loaves: &std::sync::Arc<incan_frontend::loaf_index::LoafIndex>,
    rust_crate: &str,
    package: Option<&str>,
    publishes: bool,
) -> Result<MixedWrittenDeclarations, String> {
    use crate::plan::{Function, Plan};
    use incan_frontend::typechecker::TypeChecker;
    use incan_mir_plan_native::PlanExport;
    use incan_semantics_core::stable_identity::StableDeclarationId;
    use std::collections::BTreeSet;

    let mut names = BTreeSet::new();
    let mut functions = Vec::new();
    let mut models = Vec::new();
    let mut exports = Vec::new();
    let mut unsettled = Vec::new();
    let mut source_names = Vec::new();
    for module in modules {
        let in_entry = module.file_path == entry;
        let mut checker = TypeChecker::new();
        checker.set_loaves(std::sync::Arc::clone(loaves));
        checker.set_current_module_path(Some(module.path_segments.clone()));
        checker.set_current_package_identity(package.map(str::to_owned));
        checker.collect_written_declarations(&module.ast);
        for declaration in &module.ast.declarations {
            if let Declaration::Model(model) = &declaration.node
                && let Some(mut model) =
                    mixed_models::project(&mut checker, model, mixed_source_span(module, declaration.span)?)
            {
                if publishes
                    && model.public
                    && let Some(binding) = checker.check_environment().lookup(&model.source_name)
                    && let Some(identity) = binding.canonical
                {
                    if let Some(stable) = StableDeclarationId::from_canonical(identity, None, None) {
                        exports.push(PlanExport {
                            name: incan_semantics_core::encode_emitted_symbol(&stable),
                            path: format!("crate::{}", model.name),
                            declaration: Some(identity.clone()),
                        });
                    }
                }
                // Published Loaves expose the native layout while the manifest keeps source visibility.
                model.public |= publishes;
                models.push(model);
                continue;
            }
            let Declaration::Function(function) = &declaration.node else {
                continue;
            };
            let failure = |reason: &str| {
                format!(
                    "{}: Incan declaration `{}`: {reason}",
                    module.file_path.display(),
                    function.name
                )
            };
            let header = checker
                .declaration_view()
                .function(declaration.span)
                .ok_or_else(|| failure("written signature is unavailable"))?;
            if !names.insert(function.name.as_str()) {
                return Err(failure("the shared Rust crate needs a unique Incan declaration name"));
            }
            let native = if in_entry {
                function.name.clone()
            } else {
                native_function_name(function, header).ok_or_else(|| failure("its module gives it no native name"))?
            };
            if publishes && let Some(identity) = &header.identity {
                let stable = checker
                    .declaration_view()
                    .source_identity(identity)
                    .ok_or_else(|| failure("checked source signature is unavailable"))?;
                exports.push(PlanExport {
                    name: incan_semantics_core::encode_emitted_symbol(stable),
                    path: format!("crate::{native}"),
                    declaration: Some(identity.clone()),
                });
            }
            let dependency = inferred_callback_dependency(module, function, &header.return_type, rust_crate);
            functions.push(mixed_function(
                module,
                (function, &native),
                declaration.span,
                header,
                rust_crate,
                dependency.is_some(),
            )?);
            if let Some(dependency) = dependency {
                unsettled.push((function.name.clone(), dependency));
            }
            if native != function.name {
                source_names.push((function.name.clone(), native));
            }
        }
    }
    let span = functions
        .first()
        .map(|function: &Function| function.span.clone())
        .ok_or("the mixed unit has no Incan function declarations")?;
    let mut plan = Plan::new(Vec::new(), models, functions, Vec::new(), span);
    plan.exports = exports;
    Ok(MixedWrittenDeclarations {
        plan,
        source_names,
        unsettled,
    })
}

/// The native name lowering gives the written function of another module than the entry.
fn native_function_name(
    function: &incan_frontend::ast::FunctionDecl,
    header: &incan_frontend::typechecker::FunctionBindingInfo,
) -> Option<String> {
    use incan_frontend::typechecker::semantic_type_from_resolved;

    let Some(identity) = &header.identity else {
        return Some(function.name.clone());
    };
    let parameters: Vec<_> = header
        .params
        .iter()
        .map(|parameter| semantic_type_from_resolved(&parameter.ty))
        .collect();
    incan_lowering::written_function_name(identity, &parameters, &semantic_type_from_resolved(&header.return_type))
}

/// Use the same context-free carrier projection as ordinary lowering, and leave body-dependent parameters to
/// the checked native signature comparison. An unresolved annotation never enters Rust name resolution.
fn mixed_function(
    module: &ParsedModule,
    (function, native): (&incan_frontend::ast::FunctionDecl, &str),
    span: incan_frontend::ast::Span,
    header: &incan_frontend::typechecker::FunctionBindingInfo,
    rust_crate: &str,
    unresolved_result: bool,
) -> Result<crate::plan::Function, String> {
    use crate::plan::{Function, Parameter, PlanType};
    use incan_frontend::typechecker::semantic_type_from_resolved;

    let location = mixed_source_span(module, span)?;
    let project = |ty: &incan_frontend::symbols::ResolvedType| {
        let projected = incan_lowering::context_free_type(&semantic_type_from_resolved(ty))?;
        if matches!(
            projected,
            PlanType::Unit | PlanType::Int | PlanType::Float | PlanType::Bool | PlanType::String
        ) {
            Ok(projected)
        } else {
            Err("the written type needs additional native declaration evidence".to_owned())
        }
    };
    let error = |reason: String| {
        format!(
            "{}:{}:{}: Incan declaration `{}` cannot settle its signature before Rust crate `{rust_crate}`: {reason}",
            location.file.as_str(),
            location.line,
            location.column,
            function.name
        )
    };
    if header.is_async || !function.type_params.is_empty() || !function.decorators.is_empty() {
        return Err(error(
            "the declaration needs an async, generic, or decorated carrier".into(),
        ));
    }
    let parameters = header
        .params
        .iter()
        .map(|parameter| {
            let ty = project(&parameter.ty).map_err(&error)?;
            if parameter.is_mut || parameter.has_default {
                return Err(error(
                    "the parameter needs a mutable or default argument carrier".into(),
                ));
            }
            Ok(Parameter {
                name: parameter
                    .name
                    .clone()
                    .ok_or_else(|| error("the parameter has no binding".into()))?,
                ty,
                span: location.clone(),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let result = if unresolved_result {
        PlanType::Unit
    } else {
        project(&header.return_type).map_err(&error)?
    };
    Ok(Function::new(
        native.to_owned(),
        parameters,
        result,
        Vec::new(),
        Vec::new(),
        location,
    ))
}

/// Keep the authoring location on a projected declaration's native diagnostics.
fn mixed_source_span(
    module: &ParsedModule,
    span: incan_frontend::ast::Span,
) -> Result<crate::plan::SourceSpan, String> {
    // A plan's column counts bytes, as every other plan position does.
    let position = module
        .source_positions
        .byte_coordinate_for_offset(&module.source, span.start);
    Ok(crate::plan::SourceSpan {
        file: incan_mir_plan_native::SpanFile::new(module.file_path.to_string_lossy().into_owned()),
        line: position.line,
        column: position.column,
    })
}

/// Find the named same-Loaf Rust input of a capturing callable result. Its environment type is determined by
/// checking the function body, so the written callable shape alone cannot supply Rust's early declaration.
fn inferred_callback_dependency(
    module: &ParsedModule,
    function: &incan_frontend::ast::FunctionDecl,
    result: &incan_frontend::symbols::ResolvedType,
    rust_crate: &str,
) -> Option<String> {
    use incan_frontend::ast::Expr;
    use incan_frontend::ast_walk::any_expr_in_body;
    use incan_frontend::symbols::ResolvedType;

    if !(matches!(result, ResolvedType::Function(..)) || result.stored_callable_signature().is_some())
        || !any_expr_in_body(&function.body, |expression| matches!(expression, Expr::Closure(..)))
    {
        return None;
    }
    for declaration in &module.ast.declarations {
        let Declaration::Import(import) = &declaration.node else {
            continue;
        };
        let ImportKind::RustFrom {
            crate_name,
            path,
            items,
            ..
        } = &import.kind
        else {
            continue;
        };
        if crate_name != rust_crate {
            continue;
        }
        for item in items {
            let binding = item.alias.as_ref().unwrap_or(&item.name);
            if any_expr_in_body(&function.body, |expression| {
                matches!(expression, Expr::Call(callee, ..)
                    if matches!(&callee.node, Expr::Ident(name) if name == binding))
            }) {
                return Some(
                    std::iter::once(crate_name.as_str())
                        .chain(path.iter().map(String::as_str))
                        .chain([item.name.as_str()])
                        .collect::<Vec<_>>()
                        .join("::"),
                );
            }
        }
    }
    None
}

/// Write typed source discovery facts without checking Rust items or selecting artifacts. Oven resolves
/// these requests before checking; parsing uses the same module collection and dependency vocabulary as compilation.
///
/// `--source-graph` writes a typed reply with read/probed paths and optional completed collection facts. A
/// refused collection retains its read/probed paths without imports or surfaces. A library also names its root
/// census. `--source-surfaces FILE...` writes only the requested files' collection digests, so equal-surface
/// edits keep the recorded graph. Resident and short-lived requests share these codecs and capture retention.
pub fn export(arguments: &[String], resident: bool) -> Result<(), Box<dyn std::error::Error>> {
    let failure = || "usage: incan-rustc-driver --rust-imports UNIT [--captured-sources DIRECTORY] [--source-graph | --source-surfaces FILE...]";
    let (path, args) = arguments.split_first().ok_or_else(failure)?;
    let (captured_sources, args) = captured_source_options(args)?;
    let (mode, files) = match args {
        [] => (None, &[][..]),
        [flag] if flag == "--source-graph" => (Some(flag), &[][..]),
        [flag, files @ ..] if flag == "--source-surfaces" && !files.is_empty() => (Some(flag), files),
        _ => {
            return Err(failure().into());
        }
    };
    let mut unit = UnitDescription::read(Path::new(path)).map_err(|error| error.message)?;
    let _linked_crates = unit.enter_linked_crates();
    unit.captured_sources = captured_sources.map(Path::to_path_buf);
    let session = CompilationSession::for_formatting(&unit).map_err(|error| error.message)?;
    match mode.map(String::as_str) {
        Some("--source-graph") => {
            let (roots, reads, collected) = if unit.kind == UnitKind::Library {
                let (roots, reads, collected) = collect_library_source_graph(unit.source.clone(), &session, None);
                (Some(roots), reads, collected)
            } else {
                let (reads, collected) = collect_source_graph_reads(unit.source.clone(), &session);
                (None, reads, collected)
            };
            let mut report = SourceGraphReply {
                read: reads
                    .read
                    .into_iter()
                    .map(|path| source_path(&path))
                    .collect::<Result<_, _>>()?,
                absent: reads
                    .absent
                    .into_iter()
                    .map(|path| source_path(&path))
                    .collect::<Result<_, _>>()?,
                roots: roots
                    .map(|paths| paths.iter().map(|path| source_path(path)).collect::<Result<_, _>>())
                    .transpose()?,
                collection: None,
            };
            if let Ok(modules) = collected {
                report.collection = Some(SourceCollection {
                    surfaces: collected_surfaces(&reads.surfaces, &modules, &unit.project_root)?,
                    imports: rust_crate_requests(&modules),
                });
                retain_import_texts(&session, import_texts(modules), resident)?;
            }
            std::io::stdout().write_all(&internal_models::encode_source_graph_reply(&report)?)?;
        }
        Some(_) => {
            let mut surfaces = Vec::with_capacity(files.len());
            let mut modules = Vec::new();
            for file in files {
                let (surface, module) =
                    source_file_surface(PathBuf::from(file), &session).map_err(|failure| failure.render_human())?;
                surfaces.push(surface_entry(&surface, &module, &unit.project_root)?);
                if resident && captured_sources.is_some() {
                    modules.push((module.file_path, module.source));
                }
            }
            retain_import_texts(&session, modules, resident)?;
            std::io::stdout().write_all(&internal_models::encode_source_surfaces(&SourceSurfaces { surfaces })?)?;
        }
        None => {
            let modules = collect_modules_detailed_with_session(unit.source.clone(), &session)
                .map_err(|failure| failure.render_human())?;
            std::io::stdout().write_all(&internal_models::encode_rust_import_requests(&RustImportRequests {
                requests: rust_crate_requests(&modules),
            })?)?;
            retain_import_texts(&session, import_texts(modules), resident)?;
        }
    }
    Ok(())
}

/// Move source text out of the parsed modules after the import report uses their syntax.
fn import_texts(modules: Vec<ParsedModule>) -> impl Iterator<Item = (PathBuf, String)> {
    modules.into_iter().map(|module| (module.file_path, module.source))
}

/// Pass only texts read from the unit's private staged capture to its next resident checker activation.
fn retain_import_texts(
    session: &CompilationSession,
    texts: impl IntoIterator<Item = (PathBuf, String)>,
    resident: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    if resident && let Some(directory) = session.unit().captured_sources.as_deref() {
        let captured = session.take_captured_source_paths().map_err(|error| error.message)?;
        retain_import_capture(
            directory,
            texts.into_iter().filter_map(|(path, source)| {
                let path = path.into_os_string().into_string().ok()?;
                captured.contains(&path).then_some((path, source))
            }),
        )
        .map_err(|error| error.message)?;
    }
    Ok(())
}

/// Each collected file's surface entry, in reading order.
fn collected_surfaces(
    surfaces: &[SourceFileSurface],
    modules: &[ParsedModule],
    project: &Path,
) -> Result<Vec<SourceSurface>, String> {
    let by_path: HashMap<&PathBuf, &ParsedModule> = modules.iter().map(|module| (&module.file_path, module)).collect();
    surfaces
        .iter()
        .filter_map(|surface| {
            by_path
                .get(&surface.path)
                .map(|module| surface_entry(surface, module, project))
        })
        .collect()
}

/// One file's surface entry: its path and [`surface_digest`].
fn surface_entry(surface: &SourceFileSurface, module: &ParsedModule, project: &Path) -> Result<SourceSurface, String> {
    Ok(SourceSurface {
        path: source_path(&surface.path)?,
        surface: surface_digest(surface, module, project)?,
    })
}

/// The digest of what one file contributes to its graph's collection: the module files its imports resolve to, the
/// absent paths their lookups probed, its Rust crate requests and Rust item paths. A graph whose edited files keep
/// their digests is collected the same. Project-local coordinates are stable in an editor mirror. Paths outside the
/// project still identify their original files.
fn surface_digest(surface: &SourceFileSurface, module: &ParsedModule, project: &Path) -> Result<String, String> {
    let modules = surface
        .modules
        .iter()
        .map(|path| surface_coordinate(project, path))
        .collect::<Vec<_>>();
    let absent = surface
        .absent
        .iter()
        .map(|path| surface_coordinate(project, path))
        .collect::<Vec<_>>();
    internal_models::source_surface_digest(
        &modules,
        &absent,
        &module_crate_requests(module, &surface_coordinate(project, &module.file_path)),
        &imported_rust_paths(std::slice::from_ref(module))
            .into_iter()
            .collect::<Vec<_>>(),
    )
}

/// Preserve each path's project-relative coordinate or its external identity, spelled with `/` on every host, so the
/// digest is the same for either Windows spelling of the project and on every host.
fn surface_coordinate(project: &Path, path: &Path) -> String {
    crate::frontend::source_keys::source_key(project, path).unwrap_or_else(|| incan_loaf_names::portable(path))
}

/// Each Rust crate request the collected modules import, with its version, features and the module it came from.
fn rust_crate_requests(modules: &[ParsedModule]) -> Vec<RustImportRequest> {
    modules
        .iter()
        .flat_map(|module| module_crate_requests(module, &incan_loaf_names::portable(&module.file_path)))
        .collect()
}

/// Each Rust crate request one module imports, in declaration order.
fn module_crate_requests(module: &ParsedModule, source: &str) -> Vec<RustImportRequest> {
    let mut imports = Vec::new();
    for declaration in &module.ast.declarations {
        let Declaration::Import(import) = &declaration.node else {
            continue;
        };
        let (ImportKind::RustCrate {
            crate_name,
            version,
            features,
            ..
        }
        | ImportKind::RustFrom {
            crate_name,
            version,
            features,
            ..
        }) = &import.kind
        else {
            continue;
        };
        imports.push(RustImportRequest {
            crate_name: crate_name.clone(),
            version: version.clone(),
            features: features.clone(),
            source: source.to_owned(),
        });
    }
    imports
}

/// Require a UTF-8 path and preserve its exact native spelling at the typed source boundary.
pub(crate) fn source_path(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| "source discovery path is not UTF-8".to_owned())
}

#[cfg(test)]
mod tests;

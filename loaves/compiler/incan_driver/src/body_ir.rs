//! Shared checked source-to-Body-IR construction for compilation, inspection and editor analysis.

use crate::session::{CompilationAnalysis, CompilationSession, DeferredNamespace, RetainedNamespace};
use crate::unit::UnitKind;
use crate::{diagnostics::CliDiagnosticFailure, error::CliError};
use incan_frontend::body_ir::{
    CallRebindings, ProviderCatalogError, ProviderOperationCatalog, SourceContext, SourceModules, UnitDeclarations,
    apply_body_call_rebindings,
};
use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::parsed_module::ParsedModule;
use incan_frontend::typechecker::TypeCheckInfo;
use incan_semantics_core::body_ir::{BodyIrModule, callable_slot_owner};
use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::thread;

mod callable_inputs;
pub(crate) use callable_inputs::CallableInputChecks;

/// Invocation-local call locator changes by the source file whose retained namespace consumed the locators.
pub type NamespaceRebindings = BTreeMap<PathBuf, CallRebindings>;

/// Native preparation's selected executable handles and locator updates, separate from its declaration tables.
#[derive(Default)]
pub struct CompilationNamespacePlan {
    /// Invocation-local imported call displacements by source file.
    pub rebindings: NamespaceRebindings,
    /// Independently authenticated executable handles by authored module identity.
    pub executables: BTreeMap<String, DeferredNamespace>,
}

/// Maximum source components lowered at once inside one compiler invocation.
///
/// Each worker reads the dependency context in place and owns its component's modules and a compiler-sized stack. Four
/// workers bound those temporary graphs and stacks conservatively inside the 6 GiB lowering reservation while still
/// using independent cores.
const MAX_BODY_IR_WORKERS: usize = 4;

/// Why authored modules cannot be lowered to Body IR, or the dependency declarations they reach cannot be selected or
/// loaded.
#[derive(Debug, thiserror::Error)]
pub enum BodyIrError {
    /// The compilation's Loaves do not publish a consistent provider operation catalog.
    #[error(transparent)]
    ProviderCatalog(#[from] ProviderCatalogError),
    /// The compilation analysis holds no checked type information for a collected module.
    #[error("module analysis is missing")]
    MissingAnalysis,
    /// The source components still form a cycle after import cycles were grouped.
    #[error("Body IR source component graph remains cyclic after import-cycle grouping")]
    CyclicComponents,
    /// A component reads a source module it imports before that module was lowered.
    #[error("Body IR source dependency is incomplete")]
    IncompleteDependency,
    /// Lowering the components produced one module twice.
    #[error("Body IR source component produced a module twice")]
    DuplicateModule,
    /// Lowering the components left a module out.
    #[error("Body IR source component omitted a module")]
    OmittedModule,
    /// A Body IR worker thread cannot be started.
    #[error("cannot start Body IR worker: {0}")]
    Worker(std::io::Error),
    /// The free-function input baseline that `INCAN_BODY_IR_FREE_BASELINE` selects refused a module's inputs.
    #[error("Body IR free-function input baseline: {0}")]
    FreeFunctionBaseline(String),
    /// A restored namespace supplied a package root that is not a dependency of the unit.
    #[error("restored namespace supplied a non-dependency package root")]
    NonDependencyRoot,
    /// The dependency Loaves cannot supply a requested declaration's executable module.
    #[error("{0}")]
    LoafDeclaration(#[source] incan_frontend::executable_resolution::ExecutableResolutionError),
    /// A source use requires a callable's input to lend a value that the selected frame cannot lend.
    #[error("source callable input check refused")]
    CallableInputs(Box<crate::diagnostics::CliDiagnosticFailure>),
    /// Settlement was given restored-namespace flags that do not match its modules.
    #[error(transparent)]
    RestoredFlags(#[from] incan_frontend::body_ir::RestoredFlagsMismatch),
    /// The selected graph could not supply a namespace's authenticated executable frame.
    #[error("retained namespace Body IR refused")]
    NamespaceBody(Box<crate::diagnostics::CliDiagnosticFailure>),
}

impl From<BodyIrError> for String {
    /// Render a Body IR failure as the message a String-reporting driver stage carries.
    fn from(error: BodyIrError) -> Self {
        match error {
            BodyIrError::NamespaceBody(failure) => failure.render_human(),
            error => error.to_string(),
        }
    }
}

/// One strongly connected source component and the completed source modules it imports.
struct AuthoredComponent<'graph> {
    members: Vec<usize>,
    dependencies: Cow<'graph, [usize]>,
}

/// Checked module facts for the same lowering path. Compilation can release facts as their last readers finish.
enum BodyIrAnalysis<'a> {
    Borrowed(&'a CompilationAnalysis),
    Retiring(&'a mut CompilationAnalysis),
}

impl BodyIrAnalysis<'_> {
    /// Borrow the current checked facts through either ownership boundary.
    fn get(&self) -> &CompilationAnalysis {
        match self {
            Self::Borrowed(analysis) => analysis,
            Self::Retiring(analysis) => analysis,
        }
    }
}

/// Build authored modules in collection order against one provider catalog and the preceding dependency context.
/// The unit kind supplies publication identity; no caller may rebuild a module with a different library contract.
///
/// A member of an import cycle is also lowered against the declarations and checked constant values of the cycle's
/// members that follow it. Each member's complete module supersedes its declaration projection in turn.
pub fn lower_authored_modules(
    modules: &[ParsedModule],
    analysis: &CompilationAnalysis,
    session: &CompilationSession,
    bodies: &mut Vec<BodyIrModule>,
) -> Result<(), BodyIrError> {
    let namespaces = analysis
        .read_admitted_namespace_bodies(modules)
        .map_err(|failure| BodyIrError::NamespaceBody(Box::new(failure)))?;
    lower_with_namespaces(modules, BodyIrAnalysis::Borrowed(analysis), session, bodies, namespaces).map(|_| ())
}

/// Assemble the active compilation. The native plan route can defer admitted executable addresses and can retire
/// checked facts after their final Body IR reader. A caller that will publish a codegraph keeps its source facts.
pub fn lower_compilation_modules(
    modules: &[ParsedModule],
    analysis: &mut CompilationAnalysis,
    session: &CompilationSession,
    bodies: &mut Vec<BodyIrModule>,
    defer_executables: bool,
    keep_source_facts: bool,
) -> Result<CompilationNamespacePlan, BodyIrError> {
    let namespaces = if defer_executables {
        analysis.take_namespace_planning_modules(modules)
    } else {
        let namespaces = analysis.read_admitted_namespace_bodies(modules);
        analysis.release_namespace_bodies();
        namespaces
    }
    .map_err(|failure| BodyIrError::NamespaceBody(Box::new(failure)))?;
    let analysis = if keep_source_facts {
        BodyIrAnalysis::Borrowed(analysis)
    } else {
        BodyIrAnalysis::Retiring(analysis)
    };
    lower_with_namespaces(modules, analysis, session, bodies, namespaces)
}

/// Lower dependency-ready modules against one shared Loaf context. Place admitted and newly built bodies
/// in collected-module order for the downstream planner.
fn lower_with_namespaces(
    modules: &[ParsedModule],
    mut analysis: BodyIrAnalysis<'_>,
    session: &CompilationSession,
    bodies: &mut Vec<BodyIrModule>,
    mut namespace_bodies: Vec<Option<RetainedNamespace>>,
) -> Result<CompilationNamespacePlan, BodyIrError> {
    let authored_start = bodies.len();
    let restored = namespace_bodies.iter().map(Option::is_some).collect::<Vec<_>>();
    let mut provider_operations = ProviderOperationCatalog::from_loaves(session.loaves())?;
    let unit = session.unit();
    let library_package = unit.source_package();
    let imports = Arc::clone(&analysis.get().imports);
    let cycle_peers = imports.cycle_peers();
    let components = authored_components(&imports, cycle_peers);
    let waves = component_waves(&components, modules.len())?;
    let mut selected = HashSet::new();
    for checked in checked_facts(modules, analysis.get())? {
        provider_operations.add_source_operations(checked, session.loaves())?;
        selected.extend(incan_frontend::body_ir::selected_body_identities(checked));
    }
    let mut remaining_readers = HashMap::new();
    if matches!(analysis, BodyIrAnalysis::Retiring(_)) {
        for module in modules {
            *remaining_readers.entry(module.file_path.as_path()).or_insert(0usize) += 1;
        }
    }
    // Completed modules stay in place, so the unit's index of them grows with each wave.
    let authored = (0..modules.len())
        .map(|_| OnceLock::new())
        .collect::<Vec<OnceLock<BodyIrModule>>>();
    let mut declarations = UnitDeclarations::new(bodies);
    let mut plan = CompilationNamespacePlan::default();
    for wave in waves {
        for &component in &wave {
            require_completed_imports(&components[component], &authored)?;
        }
        let mut members = wave.iter().flat_map(|&component| &components[component].members);
        if members.any(|&member| namespace_bodies[member].is_none()) {
            declarations.sources_mut().index_declarations();
        }
        let lowered = lower_component_wave(
            &wave,
            &components,
            modules,
            analysis.get(),
            &mut namespace_bodies,
            &declarations,
            &provider_operations,
            &unit.package,
            library_package,
            unit.kind == UnitKind::Test,
            analysis.get().stored_callable_contracts(),
        )?;
        for LoweredSource {
            index,
            mut module,
            rebound_calls,
            executable,
        } in lowered
        {
            if !rebound_calls.is_empty() {
                plan.rebindings.insert(modules[index].file_path.clone(), rebound_calls);
            }
            if let Some(executable) = executable
                && plan
                    .executables
                    .insert(module.module_id.path().to_owned(), executable)
                    .is_some()
            {
                return Err(BodyIrError::DuplicateModule);
            }
            // The namespace codec has already restored shared nominal scopes. Only newly built bodies require
            // interning.
            if !restored[index] {
                incan_semantics_core::body_ir::share_equal_identity_maps(&mut module.bodies);
            }
            if authored[index].set(module).is_err() {
                return Err(BodyIrError::DuplicateModule);
            }
            let completed = authored[index].get().ok_or(BodyIrError::OmittedModule)?;
            declarations.sources_mut().add(index, completed);
            if let BodyIrAnalysis::Retiring(analysis) = &mut analysis {
                let path = modules[index].file_path.as_path();
                if let Some(remaining) = remaining_readers.get_mut(path) {
                    *remaining -= 1;
                    if *remaining == 0 {
                        analysis.release_module_body_facts(path);
                    }
                }
            }
        }
    }
    drop(declarations);
    let lowered = authored
        .into_iter()
        .map(|module| module.into_inner().ok_or(BodyIrError::OmittedModule))
        .collect::<Result<Vec<_>, _>>()?;
    bodies.extend(lowered);
    let analysis = analysis.get();
    let type_infos = checked_facts(modules, analysis)?;
    let (context, authored_bodies) = bodies.split_at_mut(authored_start);
    incan_frontend::body_ir::settle_shared_reads_with_namespaces(
        authored_bodies,
        context,
        &selected,
        &restored,
        &type_infos,
    )?;
    analysis
        .callable_inputs
        .validate(modules, bodies)
        .map_err(|failure| BodyIrError::CallableInputs(Box::new(failure)))?;
    Ok(plan)
}

/// Borrow one selected set of checked facts in collected source order.
fn checked_facts<'a>(
    modules: &[ParsedModule],
    analysis: &'a CompilationAnalysis,
) -> Result<Vec<&'a TypeCheckInfo>, BodyIrError> {
    modules
        .iter()
        .map(|module| {
            analysis
                .type_info_for_path(&module.file_path)
                .ok_or(BodyIrError::MissingAnalysis)
        })
        .collect()
}

/// Group source modules into import-cycle components and retain their external dependency closures.
fn authored_components<'graph>(
    imports: &'graph crate::modules::SourceModuleImports,
    cycle_peers: &[Vec<usize>],
) -> Vec<AuthoredComponent<'graph>> {
    let mut claimed = vec![false; cycle_peers.len()];
    let mut components = Vec::new();
    for index in 0..cycle_peers.len() {
        if claimed[index] {
            continue;
        }
        let mut members = Vec::with_capacity(cycle_peers[index].len() + 1);
        members.push(index);
        members.extend(cycle_peers[index].iter().copied());
        members.sort_unstable();
        members.dedup();
        for &member in &members {
            claimed[member] = true;
        }
        let dependencies = if members.len() == 1 {
            Cow::Borrowed(imports.dependencies(index))
        } else {
            let member_set = members.iter().copied().collect::<BTreeSet<_>>();
            Cow::Owned(
                members
                    .iter()
                    .flat_map(|&member| imports.dependencies(member).iter().copied())
                    .filter(|dependency| !member_set.contains(dependency))
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect(),
            )
        };
        components.push(AuthoredComponent { members, dependencies });
    }
    components
}

/// Place source components in dependency-ready waves while retaining their stable collected order within each wave.
///
/// Parsed module order is an output-order contract, not a topological-order contract. Standard packages can collect a
/// consumer before its imported provider, so readiness is derived from the component graph itself.
fn component_waves(components: &[AuthoredComponent<'_>], module_count: usize) -> Result<Vec<Vec<usize>>, BodyIrError> {
    let mut component_by_module = vec![usize::MAX; module_count];
    for (component_index, component) in components.iter().enumerate() {
        for &member in &component.members {
            component_by_module[member] = component_index;
        }
    }
    let dependencies = components
        .iter()
        .map(|component| {
            component
                .dependencies
                .iter()
                .map(|dependency| component_by_module[*dependency])
                .collect::<BTreeSet<_>>()
        })
        .collect::<Vec<_>>();
    let mut complete = vec![false; components.len()];
    let mut waves = Vec::new();
    while complete.iter().any(|done| !done) {
        let ready = dependencies
            .iter()
            .enumerate()
            .filter(|(index, required)| !complete[*index] && required.iter().all(|dependency| complete[*dependency]))
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        if ready.is_empty() {
            return Err(BodyIrError::CyclicComponents);
        }
        for &index in &ready {
            complete[index] = true;
        }
        waves.push(ready);
    }
    Ok(waves)
}

#[cfg(test)]
mod tests {
    use super::{
        AuthoredComponent, BodyIrError, BodyIrModule, Cow, OnceLock, SourceContext, UnitDeclarations, component_waves,
        require_completed_imports,
    };

    #[test]
    fn component_waves_do_not_require_dependencies_to_precede_consumers() -> Result<(), String> {
        let components = vec![
            AuthoredComponent {
                members: vec![0],
                dependencies: Cow::Borrowed(&[1]),
            },
            AuthoredComponent {
                members: vec![1],
                dependencies: Cow::Borrowed(&[]),
            },
        ];
        assert_eq!(component_waves(&components, 2)?, vec![vec![1], vec![0]]);
        Ok(())
    }

    #[test]
    fn a_component_reads_the_modules_it_imports_where_they_are_kept() -> Result<(), String> {
        let authored = [
            OnceLock::from(BodyIrModule::declarations_only("pub::app::models".to_string())),
            OnceLock::new(),
        ];
        let component = AuthoredComponent {
            members: vec![1],
            dependencies: Cow::Borrowed(&[0]),
        };
        require_completed_imports(&component, &authored)?;
        let kept = authored[0].get().ok_or("the imported module is missing")?;
        let mut declarations = UnitDeclarations::new(&[]);
        declarations.sources_mut().add(0, kept);
        declarations.sources_mut().index_declarations();
        let context = declarations.context(SourceContext {
            imports: &component.dependencies,
            ..SourceContext::default()
        });
        let read = context.iter().next().ok_or("the component read no module")?;
        assert!(
            std::ptr::eq(read, kept),
            "a component must read an imported module in place, not a copy of it"
        );
        Ok(())
    }

    /// Components that still depend on each other, and a component whose import was not lowered, are refused by kind
    /// with the text the driver reports.
    #[test]
    fn unready_components_are_refused_by_kind() {
        let cyclic = vec![
            AuthoredComponent {
                members: vec![0],
                dependencies: Cow::Borrowed(&[1]),
            },
            AuthoredComponent {
                members: vec![1],
                dependencies: Cow::Borrowed(&[0]),
            },
        ];
        let waves = component_waves(&cyclic, 2);
        assert!(waves.is_err_and(|error| {
            matches!(error, BodyIrError::CyclicComponents)
                && error.to_string() == "Body IR source component graph remains cyclic after import-cycle grouping"
        }));
        let imported = require_completed_imports(&cyclic[0], &[OnceLock::new(), OnceLock::new()]);
        assert!(imported.is_err_and(|error| matches!(error, BodyIrError::IncompleteDependency)));
    }
}

/// Refuse a component whose imports are not all lowered: their declarations would be missing without a trace.
fn require_completed_imports(
    component: &AuthoredComponent<'_>,
    authored: &[OnceLock<BodyIrModule>],
) -> Result<(), BodyIrError> {
    let mut imports = component.dependencies.iter();
    if imports.any(|&import| authored[import].get().is_none()) {
        return Err(BodyIrError::IncompleteDependency);
    }
    Ok(())
}

/// An authored module and whether a retained body's imported call locations changed for this activation.
struct LoweredSource {
    index: usize,
    module: BodyIrModule,
    rebound_calls: CallRebindings,
    executable: Option<DeferredNamespace>,
}

/// Lower one dependency-ready wave with bounded scoped threads and return results in component order.
#[allow(
    clippy::too_many_arguments,
    reason = "the worker boundary carries one immutable compilation context"
)]
fn lower_component_wave(
    wave: &[usize],
    components: &[AuthoredComponent<'_>],
    modules: &[ParsedModule],
    analysis: &CompilationAnalysis,
    namespace_bodies: &mut [Option<RetainedNamespace>],
    declarations: &UnitDeclarations<'_>,
    provider_operations: &ProviderOperationCatalog,
    registry_package: &str,
    library_package: Option<&str>,
    include_inline_tests: bool,
    stored_callable_contracts: &incan_frontend::typechecker::StoredCallableContracts,
) -> Result<Vec<LoweredSource>, BodyIrError> {
    let available = thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1);
    let workers = available.clamp(1, MAX_BODY_IR_WORKERS);
    let batch_size = wave.len().div_ceil(workers).max(1);
    thread::scope(|scope| {
        let mut handles = Vec::new();
        for batch in wave.chunks(batch_size) {
            let jobs = batch
                .iter()
                .map(|&index| {
                    let component = &components[index];
                    let retained = component
                        .members
                        .iter()
                        .map(|&member| namespace_bodies[member].take())
                        .collect();
                    (component, retained)
                })
                .collect::<Vec<_>>();
            let handle = thread::Builder::new()
                .name(format!("incan-body-ir-{}", batch[0]))
                .stack_size(incan_frontend::compiler_stack::compiler_stack_bytes())
                .spawn_scoped(scope, move || -> Result<Vec<LoweredSource>, BodyIrError> {
                    let mut result = Vec::new();
                    for (component, retained) in jobs {
                        result.extend(lower_component(
                            component,
                            modules,
                            analysis,
                            retained,
                            declarations,
                            provider_operations,
                            registry_package,
                            library_package,
                            include_inline_tests,
                            stored_callable_contracts,
                        )?);
                    }
                    Ok(result)
                })
                .map_err(BodyIrError::Worker)?;
            handles.push(handle);
        }
        let mut lowered = Vec::new();
        for handle in handles {
            match handle.join() {
                Ok(result) => lowered.extend(result?),
                Err(payload) => std::panic::resume_unwind(payload),
            }
        }
        Ok(lowered)
    })
}

/// Index the cycle members from `start` on for the members that are lowered before them: a retained member's body, or
/// the declarations of one that this pass has yet to lower.
fn index_following_members<'a>(
    members: &[usize],
    start: usize,
    retained: &'a [Option<RetainedNamespace>],
    pending: &'a [OnceLock<BodyIrModule>],
    modules: &[ParsedModule],
    analysis: &CompilationAnalysis,
    library_package: Option<&str>,
) -> Result<SourceModules<'a>, BodyIrError> {
    let mut following = SourceModules::default();
    for position in start..members.len() {
        if let Some(retained) = &retained[position] {
            following.add(position, &retained.body);
            continue;
        }
        let module = &modules[members[position]];
        let checked = analysis
            .type_info_for_path(&module.file_path)
            .ok_or(BodyIrError::MissingAnalysis)?;
        let declarations = pending[position].get_or_init(|| {
            incan_frontend::body_ir::build_cycle_declarations(
                &module.ast,
                &module.path_segments,
                checked,
                library_package,
            )
        });
        following.add(position, declarations);
    }
    following.index_declarations();
    Ok(following)
}

/// Lower one source component serially against immutable external dependencies, preserving cycle peer declarations.
#[allow(
    clippy::too_many_arguments,
    reason = "the worker boundary carries one immutable compilation context"
)]
fn lower_component(
    component: &AuthoredComponent<'_>,
    modules: &[ParsedModule],
    analysis: &CompilationAnalysis,
    mut retained: Vec<Option<RetainedNamespace>>,
    declarations: &UnitDeclarations<'_>,
    provider_operations: &ProviderOperationCatalog,
    registry_package: &str,
    library_package: Option<&str>,
    include_inline_tests: bool,
    stored_callable_contracts: &incan_frontend::typechecker::StoredCallableContracts,
) -> Result<Vec<LoweredSource>, BodyIrError> {
    // The context is read in place: the dependency Loaves' modules, the imported source modules, this component's
    // completed members and, while a cycle member is lowered, the declarations of the members that follow it.
    let count = component.members.len();
    let empty_slots = || {
        (0..count)
            .map(|_| OnceLock::new())
            .collect::<Vec<OnceLock<BodyIrModule>>>()
    };
    let completed = empty_slots();
    let mut completed_index = SourceModules::default();
    let pending = empty_slots();
    let mut changed_calls = Vec::with_capacity(count);
    let mut executables = Vec::with_capacity(count);
    let imports = SourceContext {
        imports: &component.dependencies,
        ..SourceContext::default()
    };
    while changed_calls.len() < count {
        let start = changed_calls.len();
        if let Some(restored) = retained[start].take() {
            let sources = SourceContext {
                completed: Some(&completed_index),
                ..imports
            };
            let (restored, changed, executable) =
                prepare_retained_source(&modules[component.members[start]], restored, declarations, sources);
            changed_calls.push(changed);
            executables.push(executable);
            keep_completed(&completed, start, restored, &mut completed_index)?;
            continue;
        }
        // Consecutive members without a retained body share one index of the members that follow them.
        let end = (start..count)
            .find(|&member| retained[member].is_some())
            .unwrap_or(count);
        let following = index_following_members(
            &component.members,
            start + 1,
            &retained,
            &pending,
            modules,
            analysis,
            library_package,
        )?;
        for position in start..end {
            completed_index.index_declarations();
            let sources = SourceContext {
                completed: Some(&completed_index),
                following: Some((&following, position)),
                ..imports
            };
            let context = incan_frontend::body_ir::BodyIrContext {
                modules: declarations.context(sources),
                provider_operations,
                registry_package: Some(registry_package),
                library_package,
                include_inline_tests,
                stored_callable_contracts: Some(stored_callable_contracts),
            };
            let index = component.members[position];
            let lowered = lower_source_module(index, &modules[index], analysis, &context, |module| {
                declarations.refresh(module, sources, None);
            })?;
            changed_calls.push(CallRebindings::new());
            executables.push(None);
            keep_completed(&completed, position, lowered, &mut completed_index)?;
        }
    }
    drop(completed_index);
    component
        .members
        .iter()
        .copied()
        .zip(completed)
        .zip(changed_calls)
        .zip(executables)
        .map(|(((index, module), rebound_calls), executable)| {
            Ok(LoweredSource {
                index,
                module: module.into_inner().ok_or(BodyIrError::OmittedModule)?,
                rebound_calls,
                executable,
            })
        })
        .collect()
}

/// Keep a completed member in its place, where the members after it read it.
fn keep_completed<'a>(
    completed: &'a [OnceLock<BodyIrModule>],
    position: usize,
    module: BodyIrModule,
    index: &mut SourceModules<'a>,
) -> Result<(), BodyIrError> {
    completed[position]
        .set(module)
        .map_err(|_| BodyIrError::DuplicateModule)?;
    let module = completed[position].get().ok_or(BodyIrError::OmittedModule)?;
    // A component of one member has no reader after it.
    if completed.len() > 1 {
        index.add(position, module);
    }
    Ok(())
}

/// Lower one source module, then point its imported calls at their current locations with `refresh`.
fn lower_source_module(
    index: usize,
    module: &ParsedModule,
    analysis: &CompilationAnalysis,
    context: &incan_frontend::body_ir::BodyIrContext<'_>,
    refresh: impl FnOnce(&mut BodyIrModule),
) -> Result<BodyIrModule, BodyIrError> {
    let facts = analysis
        .type_info_for_path(&module.file_path)
        .ok_or(BodyIrError::MissingAnalysis)?;
    if let Some(directory) = std::env::var_os("INCAN_BODY_IR_FREE_BASELINE") {
        incan_frontend::body_ir::verify_free_function_inputs(
            &module.ast,
            &module.path_segments,
            facts,
            context,
            std::path::Path::new(&directory),
        )
        .map_err(|error| BodyIrError::FreeFunctionBaseline(error.to_string()))?;
    }
    let _invocation = tracing::trace_span!(
        target: "incan::invocation",
        "incan_driver::build_body_ir_module",
        module = index,
        file = %module.file_path.display(),
    )
    .entered();
    let mut lowered =
        incan_frontend::body_ir::build_body_ir_module_unsettled(&module.ast, &module.path_segments, facts, context);
    // A changed dependency declaration span can invalidate this namespace while leaving an exact scalar body
    // reusable. That retained body still carries the dependency's previous edit-local canonical locator, so a
    // newly assembled module needs the same rebinding as a whole-module restore before native planning.
    tracing::trace_span!(
        target: "incan::invocation",
        "incan_driver::refresh_body_ir_dependency_calls",
        file = %module.file_path.display(),
        restored = false,
    )
    .in_scope(|| refresh(&mut lowered));
    Ok(lowered)
}

/// Resolve the imported declarations before applying locator changes to available code and declaration defaults.
fn prepare_retained_source(
    source: &ParsedModule,
    retained: RetainedNamespace,
    declarations: &UnitDeclarations<'_>,
    sources: SourceContext<'_>,
) -> (BodyIrModule, CallRebindings, Option<DeferredNamespace>) {
    let mut module = Arc::unwrap_or_clone(retained.body);
    let _trace = tracing::trace_span!(
        target: "incan::invocation", "incan_driver::refresh_body_ir_dependency_calls",
        file = %source.file_path.display(), restored = true,
    )
    .entered();
    let changes = if retained.executable.is_some() {
        let changes = declarations.select(sources, retained.call_targets.as_deref().unwrap_or_default());
        if !changes.is_empty() {
            for body in &mut module.bodies {
                apply_body_call_rebindings(body, &changes, false);
            }
        }
        changes
    } else {
        declarations.refresh(&mut module, sources, retained.call_targets.as_deref())
    };
    (module, changes, retained.executable)
}

/// Construct authored source bodies through compilation's sequential module boundary.
/// Checking-only dependency interfaces have no executable publication to load; their checked identities remain
/// available through the analysis and provider catalog rather than requiring a native build for inspection.
pub fn checked_modules(
    modules: &[ParsedModule],
    analysis: &CompilationAnalysis,
    session: &CompilationSession,
) -> Result<Vec<BodyIrModule>, BodyIrError> {
    let mut bodies = Vec::new();
    lower_authored_modules(modules, analysis, session, &mut bodies)?;
    Ok(bodies)
}

/// A diagnostic-only request with unsettled input checks goes through the same source settlement as compilation.
/// The request ends at this boundary, where the source checks read the settled frames.
pub(crate) fn check_callable_inputs(
    modules: &[ParsedModule],
    analysis: &CompilationAnalysis,
    session: &CompilationSession,
) -> Result<(), CliDiagnosticFailure> {
    let namespaces = analysis.read_admitted_namespace_bodies(modules)?;
    let result = check_selected_frames(modules, analysis, session, namespaces);
    let refusal = |error: BodyIrError| match error {
        BodyIrError::CallableInputs(failure) => *failure,
        error => CliError::failure(error.to_string()).into(),
    };
    result.map_err(refusal)
}

/// Use the same selected source and published declarations as native compilation.
fn check_selected_frames(
    modules: &[ParsedModule],
    analysis: &CompilationAnalysis,
    session: &CompilationSession,
    namespaces: Vec<Option<RetainedNamespace>>,
) -> Result<(), BodyIrError> {
    let requested = required_loaf_identities(modules, analysis, session.unit().source_package())?;
    let mut dependencies = incan_frontend::executable_resolution::resolve_loaf_declarations(
        session.loaves(),
        &requested,
        &BTreeSet::new(),
    )
    .map_err(BodyIrError::LoafDeclaration)?;
    lower_with_namespaces(
        modules,
        BodyIrAnalysis::Borrowed(analysis),
        session,
        &mut dependencies.modules,
        namespaces,
    )
    .map(|_| ())
}

/// Whether a declaration needs an artifact instead of this unit's authored source. `source_package` is the declared
/// owner of source being compiled by a program or library; a unit linking its project library still requires that
/// library's artifact.
pub fn requires_package_artifact(identity: &CanonicalSymbolId, source_package: Option<&str>) -> bool {
    matches!(&identity.origin, SymbolOrigin::Package { library, .. } if Some(library.as_str()) != source_package)
}

/// Project exact package requirements reachable from accepted module facts, including private re-export calls.
/// `source_package` excludes only the declared owner of this unit's authored source. A linked project library remains a
/// dependency even when its declared package matches this unit's manifest. Trait-wide default inventories are not
/// execution roots: unused adaptor bodies must not instantiate for every adopter. Native comparison bridges add their
/// selected slots from checked Body IR in `complete_dependency_context`.
pub fn required_loaf_identities(
    modules: &[ParsedModule],
    analysis: &CompilationAnalysis,
    source_package: Option<&str>,
) -> Result<BTreeSet<CanonicalSymbolId>, BodyIrError> {
    let checked = modules
        .iter()
        .filter(|module| !analysis.namespace_admitted(&module.file_path))
        .map(|module| {
            let info = analysis
                .type_info_for_path(&module.file_path)
                .ok_or(BodyIrError::MissingAnalysis)?;
            Ok::<_, BodyIrError>((module.path_segments.as_slice(), info))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut requested = checked_package_roots(&checked, source_package);
    requested.extend(
        analysis
            .callable_inputs
            .targets()
            .filter(|identity| requires_package_artifact(identity, source_package))
            .cloned(),
    );
    for identity in &analysis.namespace_package_roots {
        if !requires_package_artifact(identity, source_package) {
            return Err(BodyIrError::NonDependencyRoot);
        }
        requested.insert(identity.clone());
    }
    Ok(requested)
}

/// Project the checked roots before a namespace discards its transient type information. Publication
/// and ordinary dependency resolution use the same semantic facts and compiler-specific requirements.
/// Every checked declaration is a root here, so all owning edges are already in the selected closure.
/// Read each module's requirements once, excluding the exact owner of its authored source.
pub fn checked_package_roots(
    checked: &[(&[String], &TypeCheckInfo)],
    source_package: Option<&str>,
) -> BTreeSet<CanonicalSymbolId> {
    let is_dependency = |identity: &CanonicalSymbolId| requires_package_artifact(identity, source_package);
    let mut requested = BTreeSet::new();
    for (path, info) in checked {
        let declarations = info
            .declarations
            .declaration_identities
            .values()
            .chain(info.declarations.member_declaration_identities.values());
        let facts = info.semantic_dependency_fact_store(path);
        let references = facts
            .facts_by_kind(incan_semantics_core::SemanticFactKind::SymbolIdentity)
            .filter_map(|fact| facts.checked_reference(&fact.subject))
            .filter(|reference| reference.owner.is_some())
            .map(|reference| reference.requirement);
        let calls = info
            .calls
            .body_ir_reexport_calls
            .values()
            .map(|call| &call.canonical)
            .chain(info.calls.body_ir_async_call_targets.values())
            .chain(info.calls.source_display_methods.values());
        let adoptions = info
            .declarations
            .body_ir_trait_adoptions
            .values()
            .flatten()
            .flat_map(|adoption| adoption.methods.iter().flatten());
        let coercions = info
            .expressions
            .validated_newtype_coercions
            .values()
            .flat_map(|coercion| &coercion.steps)
            .flat_map(|step| step.owner_identity.iter().chain(step.ctor_identity.iter()));
        requested.extend(
            declarations
                .chain(references)
                .chain(calls)
                .chain(coercions)
                .chain(info.declarations.body_ir_native_type_identities.values())
                .filter(|identity| is_dependency(identity))
                .cloned(),
        );
        requested.extend(adoptions.filter_map(|method| match callable_slot_owner(method) {
            Some(owner) => is_dependency(&owner).then_some(owner),
            None => is_dependency(method).then(|| method.clone()),
        }));
        requested.extend(
            incan_frontend::body_ir::registry_helper_identities(info)
                .into_iter()
                .filter(is_dependency),
        );
    }
    requested
}

/// Read the authenticated dependency closure and its reached package identities, allowing only exact checked
/// source identities to satisfy local edges. Native linking consumes the same package set rather than treating
/// every available ambient standard package as reached. Layout ranges may borrow earlier admissions from this request.
pub fn load_loaf_modules(
    loaves: &LoafIndex,
    requested: &BTreeSet<CanonicalSymbolId>,
    checked_local: &BTreeSet<CanonicalSymbolId>,
    layout_admissions: &incan_frontend::executable_resolution::LinkedLayoutAdmissions,
) -> Result<incan_frontend::executable_resolution::ResolvedExecutableModules, BodyIrError> {
    incan_frontend::executable_resolution::resolve_loaf_declarations_with_layouts(
        loaves,
        requested,
        checked_local,
        layout_admissions,
    )
    .map_err(BodyIrError::LoafDeclaration)
}

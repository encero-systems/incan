//! Run native compilation once its declaration and body readers have been selected.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use incan_driver::unit::{ToolchainAccess, UnitKind};

use super::active_plan::NativeBodySource;
use super::active_plan::checked_frames::CheckedNativeRoster;
use super::{
    COMPILATION, Callbacks, DriverError, FAILURE, MacroSelection, NATIVE_INCREMENTAL_QUALIFIED, PlanReader,
    SYNTHETIC_SOURCE_NAME, append_native_linkage, compilation_arguments, declared_features, ensure_no_active_plan,
    force_plan_failure_once, native_incremental, native_object_products, publish_loader_witness, run_plan_compiler,
    validate_crate_name,
};
use crate::identity::DriverIdentity;
use crate::library_exports::LibraryFacade;
use crate::native_macro_reach::NativeMacroReach;
use crate::native_requirements::{InjectedBody, NativeRequirements};
use crate::native_shared::InstalledNative;
use crate::native_timing::Timing;

/// Immutable unit and link inputs for the one native rustc session.
pub(crate) struct CompilationSession<'a> {
    pub(crate) crate_name: &'a str,
    pub(crate) output: &'a Path,
    pub(crate) identity: &'a DriverIdentity,
    pub(crate) externs: &'a [(String, PathBuf)],
    pub(crate) dependency_search_paths: &'a [PathBuf],
    pub(crate) rustc_args: &'a [String],
    pub(crate) access: &'a ToolchainAccess,
    pub(crate) shared_store: Option<&'a Path>,
    pub(crate) installed: &'a InstalledNative,
    pub(crate) kind: UnitKind,
    /// The authenticated archive choice, transferred with its native publication when it defers.
    pub(crate) archive_reuse: Option<NativeArchiveReuse<'a>>,
    pub(crate) overflow_checks: bool,
    pub(crate) library_facades: Arc<Vec<LibraryFacade>>,
    pub(crate) plan_record_report: Option<&'a Path>,
    pub(crate) previous_link_locator: Option<&'a Path>,
    pub(crate) captured: crate::spans::CapturedSourceInput,
    pub(crate) project_root: &'a Path,
}

/// Connect the incoming archive choice to the caller's publication lease.
pub(crate) struct NativeArchiveReuse<'a> {
    pub(crate) request: crate::library_native_reuse::Request,
    pub(crate) prepared: &'a mut Option<crate::library_native_reuse::Prepared>,
}

/// Placement of a checked native session and the carriers admitted by its process owner.
#[derive(Default)]
pub(crate) enum NativePlacement<'a> {
    /// Select macros before expansion and let the caller transfer the checked receipt if needed.
    #[default]
    Local,
    /// Settle the native reach before the checking process retires under its memory budget.
    Retiring,
    /// A fresh process consumes the roster which already settled to ordinary native execution.
    Detached,
    /// Use the exact processed carrier products of a governed worker.
    Governed {
        carriers: Option<Vec<(String, PathBuf)>>,
        objects: Option<&'a Path>,
        issued_output: Option<&'a Path>,
    },
}

impl CompilationSession<'_> {
    /// Run rustc with checked declarations and a role-aware body source that claims only the requested owner.
    pub(super) fn compile_checked(
        self,
        roster: CheckedNativeRoster,
        bodies: Arc<dyn NativeBodySource>,
    ) -> Result<(), DriverError> {
        self.compile_checked_products(roster, bodies, None)
    }

    /// Run the checked session and commit the explicitly selected keyed products in declaration order.
    pub(super) fn compile_checked_products(
        self,
        roster: CheckedNativeRoster,
        bodies: Arc<dyn NativeBodySource>,
        products: Option<&Path>,
    ) -> Result<(), DriverError> {
        let deferred = self.compile_at(&roster, bodies, products, NativePlacement::Local)?;
        if deferred.is_some() {
            return Err(DriverError::Invocation(
                "native compilation requires a governed checked handoff".into(),
            ));
        }
        Ok(())
    }

    /// Run both process placements through one checked declaration and executable provider.
    pub(super) fn compile_at(
        self,
        roster: &CheckedNativeRoster,
        bodies: Arc<dyn NativeBodySource>,
        products: Option<&Path>,
        placement: NativePlacement<'_>,
    ) -> Result<Option<NativeMacroReach>, DriverError> {
        ensure_no_active_plan()?;
        force_plan_failure_once()?;
        let features = declared_features(self.access)?;
        validate_crate_name(self.crate_name)?;
        let kind = self.kind;
        let interface_report = self.plan_record_report;
        self.compile_shared(
            Arc::clone(&roster.requirements),
            features,
            Timing::requested(),
            placement,
            || {
                PlanReader::for_checked_unit(
                    Arc::clone(&roster.declarations),
                    Arc::clone(&roster.callables),
                    Arc::clone(&roster.indexes),
                    bodies,
                    Arc::clone(&roster.injected),
                    kind,
                    interface_report,
                    products,
                    kind == UnitKind::Program,
                )
            },
        )
    }

    /// Start rustc from the same declaration reader and preserve native publication order after code generation.
    pub(super) fn compile(
        self,
        mut requirements: NativeRequirements,
        features: Vec<String>,
        timing: Timing,
        placement: NativePlacement<'_>,
        prepare_reader: impl FnOnce(BTreeMap<String, InjectedBody>) -> Result<PlanReader, DriverError>,
    ) -> Result<Option<NativeMacroReach>, DriverError> {
        let injected = std::mem::take(&mut requirements.injected_bodies);
        self.compile_shared(Arc::new(requirements), features, timing, placement, || {
            prepare_reader(injected)
        })
    }

    /// Keep the selected requirements shareable if rustc defers before executing a governed macro.
    fn compile_shared(
        self,
        requirements: Arc<NativeRequirements>,
        features: Vec<String>,
        mut timing: Timing,
        placement: NativePlacement<'_>,
        prepare_reader: impl FnOnce() -> Result<PlanReader, DriverError>,
    ) -> Result<Option<NativeMacroReach>, DriverError> {
        let Self {
            crate_name,
            output,
            identity,
            externs,
            dependency_search_paths,
            rustc_args,
            access,
            shared_store,
            installed,
            kind,
            archive_reuse,
            overflow_checks,
            library_facades,
            plan_record_report,
            previous_link_locator,
            captured,
            project_root,
        } = self;

        // ---- Optional shared native dependencies ----
        let mut compilation = COMPILATION.lock().map_err(|_| DriverError::State)?;
        if shared_store.is_some() && kind == UnitKind::Library {
            return Err(DriverError::Invocation(
                "shared native linking requires a development executable".into(),
            ));
        }
        let (contained, select_macros, retire, admitted_carriers, admitted_objects, issued_output) = match placement {
            NativePlacement::Local => (false, true, false, None, None, output),
            NativePlacement::Retiring => (false, true, true, None, None, output),
            NativePlacement::Detached => (false, false, false, None, None, output),
            NativePlacement::Governed {
                carriers,
                objects,
                issued_output,
            } => (true, false, false, carriers, objects, issued_output.unwrap_or(output)),
        };
        let shared = match shared_store {
            // The retiring process stops before expansion. The session that runs codegen owns the carrier products.
            Some(_) if retire => Vec::new(),
            Some(_) if contained => admitted_carriers.ok_or_else(|| {
                DriverError::Invocation("governed development compile has no selected carriers".into())
            })?,
            Some(store) => {
                let mut roots: BTreeSet<_> = requirements.roots().collect();
                if kind == UnitKind::Test {
                    roots.insert("test");
                }
                let governed = select_macros
                    && !NativeMacroReach::select(
                        externs
                            .iter()
                            .filter(|(name, _)| roots.contains(name.as_str()))
                            .map(|(_, path)| path.clone()),
                        externs,
                        dependency_search_paths,
                        &identity.sysroot,
                        &identity.target,
                    )
                    .map_err(DriverError::Invocation)?
                    .macros
                    .is_empty();
                if !governed {
                    crate::native_shared::libraries(
                        roots,
                        externs,
                        dependency_search_paths,
                        identity,
                        store,
                        installed,
                    )?
                } else {
                    Vec::new()
                }
            }
            None => Vec::new(),
        };
        timing.mark("shared_dependencies");

        // ---- Fresh rustc session and planned MIR ----
        let reader = prepare_reader()?;
        reader.write_fingerprint_report()?;
        *FAILURE.lock().map_err(|_| DriverError::State)? = None;
        let all = externs.iter().chain(&shared).cloned().collect::<Vec<_>>();
        let mut args = compilation_arguments(
            crate_name,
            output,
            identity,
            kind,
            archive_reuse,
            overflow_checks,
            &all,
            "2024",
            SYNTHETIC_SOURCE_NAME,
        );
        let search = crate::native_search::dependencies(&all, dependency_search_paths);
        let links_sysroot = access.links_sysroot() && kind != UnitKind::Library;
        append_native_linkage(&mut args, &shared, identity, shared_store, links_sysroot)?;
        let additional_options = args.len();
        args.extend_from_slice(rustc_args);
        if kind == UnitKind::Library {
            let metadata =
                crate::native_plan_report::library_metadata(&identity.target, &mut args[additional_options..], || {
                    incan_mir_plan_native::with_native_positions(&captured.documentation, || {
                        reader.library_digest(project_root)
                    })
                })
                .map_err(DriverError::Invocation)?;
            if let Some(reuse) = archive_reuse
                && let Some(metadata) = metadata
            {
                let prepared = reuse
                    .request
                    .prepare(
                        output,
                        project_root,
                        &args[additional_options + metadata],
                        &library_facades,
                        &captured.texts,
                        &captured.documentation,
                    )
                    .map_err(DriverError::Invocation)?;
                let reused = prepared.reused;
                *reuse.prepared = Some(prepared);
                if reused {
                    return Ok(None);
                }
            }
        }
        let _capture = crate::spans::captured_source_scope(captured, crate::spans::CapturedSourceNames::Files)
            .map_err(DriverError::Invocation)?;
        let private = match plan_record_report {
            Some(report)
                if NATIVE_INCREMENTAL_QUALIFIED
                    && kind == UnitKind::Program
                    && overflow_checks
                    && reader.has_record_inputs() =>
            {
                native_incremental(
                    &mut args,
                    crate_name,
                    &identity.toolchain,
                    &identity.target,
                    report,
                    &all,
                )?
            }
            _ => None,
        };
        let stores_objects =
            shared_store.is_some() && (identity.target.ends_with("-apple-darwin") || admitted_objects.is_some());
        let mut completed = native_object_products::LinkCapture::issue(
            private.as_ref().zip(shared_store).filter(|_| stores_objects),
            &mut args,
            previous_link_locator,
            admitted_objects,
        );
        timing.mark("native_arguments");
        let mut callbacks = Callbacks {
            features,
            library_facades,
            search,
            shared: shared.iter().map(|(name, _)| name.clone()).collect(),
            development: shared_store.is_some(),
            loaded: Vec::new(),
            timing,
            rustc_started: std::time::Instant::now(),
            codegen_started: None,
            completed_objects: completed.as_mut().and_then(|capture| capture.backend_input()),
            partition: kind == UnitKind::Program,
            reader: Some(Arc::new(reader)),
            requirements,
            plan_report: None,
            external_verification: std::mem::take(&mut *compilation),
            macro_selection: select_macros.then(|| MacroSelection {
                retire,
                externs: all,
                search: dependency_search_paths.to_vec(),
                sysroot: identity.sysroot.clone(),
                host: identity.target.clone(),
            }),
            deferred: None,
            native_trace: tracing::enabled!(target: "incan::invocation", tracing::Level::TRACE).then(|| {
                super::NativeTrace {
                    output: issued_output.to_path_buf(),
                    span: tracing::Span::current(),
                }
            }),
        };
        let compiled = run_plan_compiler(&args, &mut callbacks);
        *compilation = std::mem::take(&mut callbacks.external_verification);
        compiled?;
        if let Some(reach) = callbacks.deferred {
            return Ok(Some(reach));
        }

        super::record_native_codegen(crate_name, kind);

        // ---- Completed loader witnesses ----
        if let Some(held) = &private {
            // A development link on Darwin has already stored every unit object by its content.
            held.publish(output, stores_objects)?;
        }
        if let Some(store) = shared_store {
            publish_loader_witness(output, &callbacks, &shared, store, installed, identity)?;
        }
        if let Some(capture) = completed {
            capture.store_result(output);
        }
        callbacks.timing.mark("loader_witness");
        Ok(None)
    }
}

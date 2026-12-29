//! Run native compilation once its declaration and body readers have been selected.

#[cfg(test)]
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use incan_driver::unit::{ToolchainAccess, UnitKind};

use super::active_plan::NativeBodySource;
use super::active_plan::checked_frames::CheckedNativeRoster;
use super::{
    COMPILATION, Callbacks, DriverError, FAILURE, MacroSelection, NATIVE_INCREMENTAL_QUALIFIED, OutputScope,
    PlanReader, SYNTHETIC_SOURCE_NAME, append_native_linkage, compilation_arguments, declared_features,
    ensure_no_active_plan, force_plan_failure_once, native_incremental, native_object_products, publish_loader_witness,
    run_plan_compiler, validate_crate_name,
};
use crate::identity::DriverIdentity;
use crate::library_exports::LibraryFacade;
use crate::native_macro_reach::NativeMacroReach;
#[cfg(test)]
use crate::native_requirements::InjectedBody;
use crate::native_requirements::NativeRequirements;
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
    /// The installed toolchain generation Oven names with `--toolchain-root`, when it names one.
    pub(crate) toolchain_root: Option<&'a Path>,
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
        /// The unit's scratch that stays between compiles: only a compile with the same macros and compiler is granted
        /// it, and it is never an output. Without one, the compile keeps no native state.
        session: Option<&'a Path>,
    },
}

/// What a placement decides for one compile.
struct Placed<'a> {
    contained: bool,
    select_macros: bool,
    retire: bool,
    carriers: Option<Vec<(String, PathBuf)>>,
    objects: Option<&'a Path>,
    issued_output: &'a Path,
    /// The directory that keeps the unit's native state between builds.
    state: Option<&'a Path>,
}

impl<'a> NativePlacement<'a> {
    /// Settle the placement of a unit that writes `output`. The native state of a compile outside containment stays
    /// beside the unit's plan record `report`. A contained one keeps it only in the session it was granted.
    fn settle(self, output: &'a Path, report: Option<&'a Path>) -> Placed<'a> {
        let uncontained = |select_macros, retire| Placed {
            contained: false,
            select_macros,
            retire,
            carriers: None,
            objects: None,
            issued_output: output,
            state: report.and_then(Path::parent),
        };
        match self {
            Self::Local => uncontained(true, false),
            Self::Retiring => uncontained(true, true),
            Self::Detached => uncontained(false, false),
            Self::Governed {
                carriers,
                objects,
                issued_output,
                session,
            } => Placed {
                contained: true,
                select_macros: false,
                retire: false,
                carriers,
                objects,
                issued_output: issued_output.unwrap_or(output),
                state: session,
            },
        }
    }
}

impl CompilationSession<'_> {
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
        // A report may only observe the compile; the products say that the unit is compiled with records, and only
        // such a compile keeps native state, under the compiler generation that lowered them. Whether a report was
        // asked for never changes how a unit is compiled.
        let producer = products.filter(|_| kind != UnitKind::Test).and_then(producer_profile);
        self.compile_shared(
            Arc::clone(&roster.requirements),
            features,
            Timing::requested(),
            placement,
            producer.as_deref(),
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
                    super::groups_callables(kind),
                )
            },
        )
    }

    /// Start rustc from the same declaration reader and preserve native publication order after code generation.
    #[cfg(test)]
    pub(super) fn compile(
        self,
        mut requirements: NativeRequirements,
        features: Vec<String>,
        timing: Timing,
        placement: NativePlacement<'_>,
        prepare_reader: impl FnOnce(BTreeMap<String, InjectedBody>) -> Result<PlanReader, DriverError>,
    ) -> Result<Option<NativeMacroReach>, DriverError> {
        let injected = std::mem::take(&mut requirements.injected_bodies);
        let producer = (self.kind == UnitKind::Program).then_some("fixture-producer");
        self.compile_shared(Arc::new(requirements), features, timing, placement, producer, || {
            prepare_reader(injected)
        })
    }

    /// Keep the selected requirements shareable if rustc defers before executing a governed macro. A `producer`, the
    /// compiler generation that lowered the unit's records, admits the unit to an incremental session of that
    /// generation only: a published library compiled without records keeps its content identity.
    fn compile_shared(
        mut self,
        requirements: Arc<NativeRequirements>,
        features: Vec<String>,
        mut timing: Timing,
        placement: NativePlacement<'_>,
        producer: Option<&str>,
        prepare_reader: impl FnOnce() -> Result<PlanReader, DriverError>,
    ) -> Result<Option<NativeMacroReach>, DriverError> {
        // ---- Optional shared native dependencies ----
        super::output_file_name(self.output)?;
        let mut compilation = COMPILATION.lock().map_err(|_| DriverError::State)?;
        if self.shared_store.is_some() && self.kind == UnitKind::Library {
            return Err(DriverError::Invocation(
                "shared native linking requires a development executable".into(),
            ));
        }
        let mut placed = placement.settle(self.output, self.plan_record_report);
        let shared = self.shared_carriers(&requirements, &mut placed)?;
        timing.mark("shared_dependencies");

        // ---- Fresh rustc session and planned MIR ----
        let reader = prepare_reader()?;
        reader.write_fingerprint_report()?;
        *FAILURE.lock().map_err(|_| DriverError::State)? = None;
        let all = self.externs.iter().chain(&shared).cloned().collect::<Vec<_>>();
        let search = crate::native_search::dependencies(&all, self.dependency_search_paths);
        let (mut args, additional_options) = self.native_arguments(&all, &shared)?;
        if self.kind == UnitKind::Library && self.reuse_library(&reader, &mut args[additional_options..])? {
            return Ok(None);
        }
        // The compiles this one shares its private native output with.
        let scope = OutputScope {
            crate_name: self.crate_name,
            kind: self.kind,
            output: self.output,
            toolchain: &self.identity.toolchain,
        };
        let _capture = crate::spans::captured_source_scope(self.captured, crate::spans::CapturedSourceNames::Files)
            .map_err(DriverError::Invocation)?;
        // A program or a library compiled with records, a library only when its whole archive could not be reused,
        // keeps one incremental session. A test unit never does. A unit compiled with records whose record inputs do
        // not cover every function is refused: compiling it without its session would give it other bytes.
        let keeps_session = NATIVE_INCREMENTAL_QUALIFIED && producer.is_some() && self.overflow_checks;
        if keeps_session && self.plan_record_report.is_some() && !reader.has_record_inputs() {
            return Err(DriverError::Invocation(format!(
                "{} is compiled with records, but its record inputs do not name every function",
                self.crate_name
            )));
        }
        let private = match self.plan_record_report {
            Some(_) if keeps_session => native_incremental(
                &mut args,
                &scope,
                &self.identity.target,
                placed.state,
                producer.unwrap_or_default(),
                &all,
                &mut timing,
            )?,
            _ => None,
        };
        let stores_objects = self.shared_store.is_some()
            && (self.identity.target.ends_with("-apple-darwin") || placed.objects.is_some());
        let mut completed = native_object_products::LinkCapture::issue(
            private.as_ref().zip(self.shared_store).filter(|_| stores_objects),
            &mut args,
            self.previous_link_locator,
            placed.objects,
        );
        timing.mark("native_arguments");
        let mut callbacks = Callbacks {
            features,
            library_facades: self.library_facades,
            search,
            shared: shared.iter().map(|(name, _)| name.clone()).collect(),
            development: self.shared_store.is_some(),
            loaded: Vec::new(),
            timing,
            rustc_started: std::time::Instant::now(),
            codegen_started: None,
            completed_objects: completed.as_mut().and_then(|capture| capture.backend_input()),
            partition: super::groups_callables(self.kind),
            reader: Some(Arc::new(reader)),
            requirements,
            plan_report: None,
            external_verification: std::mem::take(&mut *compilation),
            macro_selection: placed.select_macros.then(|| MacroSelection {
                retire: placed.retire,
                toolchain: self.toolchain_root.map(Path::to_path_buf),
                externs: all,
                search: self.dependency_search_paths.to_vec(),
                sysroot: self.identity.sysroot.clone(),
                host: self.identity.target.clone(),
            }),
            deferred: None,
            native_trace: tracing::enabled!(target: "incan::invocation", tracing::Level::TRACE).then(|| {
                super::NativeTrace {
                    output: placed.issued_output.to_path_buf(),
                    span: tracing::Span::current(),
                }
            }),
        };
        let compiled = run_plan_compiler(&args, &mut callbacks);
        *compilation = std::mem::take(&mut callbacks.external_verification);
        if let Some(held) = &private {
            held.record_session();
        }
        compiled?;
        if let Some(reach) = callbacks.deferred {
            return Ok(Some(reach));
        }

        super::record_native_codegen(self.crate_name, self.kind);

        // ---- Completed loader witnesses ----
        if let Some(held) = &private {
            // A development link on Darwin has already stored every unit object by its content.
            held.publish(self.output, stores_objects)?;
        }
        if let Some(store) = self.shared_store {
            publish_loader_witness(self.output, &callbacks, &shared, store, self.installed, self.identity)?;
        }
        if let Some(capture) = completed {
            capture.store_result(self.output);
        }
        callbacks.timing.mark("loader_witness");
        Ok(None)
    }

    /// Select only the shared carriers this placement can use before or after governed macro admission.
    fn shared_carriers(
        &self,
        requirements: &NativeRequirements,
        placed: &mut Placed<'_>,
    ) -> Result<Vec<(String, PathBuf)>, DriverError> {
        let shared = match self.shared_store {
            // The retiring process stops before expansion. The session that runs codegen owns the carrier products.
            Some(_) if placed.retire => Vec::new(),
            Some(_) if placed.contained => placed.carriers.take().ok_or_else(|| {
                DriverError::Invocation("governed development compile has no selected carriers".into())
            })?,
            Some(store) => {
                let mut roots: BTreeSet<_> = requirements.roots().collect();
                if self.kind == UnitKind::Test {
                    roots.insert("test");
                }
                let governed = placed.select_macros
                    && !NativeMacroReach::select(
                        self.externs
                            .iter()
                            .filter(|(name, _)| roots.contains(name.as_str()))
                            .map(|(_, path)| path.clone()),
                        self.externs,
                        self.dependency_search_paths,
                        &self.identity.sysroot,
                        &self.identity.target,
                    )
                    .map_err(DriverError::Invocation)?
                    .for_registration(self.toolchain_root)
                    .macros
                    .is_empty();
                if !governed {
                    crate::native_shared::libraries(
                        roots,
                        self.externs,
                        self.dependency_search_paths,
                        self.identity,
                        store,
                        self.installed,
                    )?
                } else {
                    Vec::new()
                }
            }
            None => Vec::new(),
        };
        Ok(shared)
    }

    /// Build rustc's arguments and retain the beginning of the caller's options for library metadata.
    fn native_arguments(
        &self,
        all: &[(String, PathBuf)],
        shared: &[(String, PathBuf)],
    ) -> Result<(Vec<String>, usize), DriverError> {
        let mut args = compilation_arguments(
            self.crate_name,
            self.output,
            self.identity,
            self.kind,
            self.overflow_checks,
            all,
            "2024",
            SYNTHETIC_SOURCE_NAME,
        );
        let links_sysroot = self.access.links_sysroot() && self.kind != UnitKind::Library;
        append_native_linkage(&mut args, shared, self.identity, self.shared_store, links_sysroot)?;
        let additional_options = args.len();
        args.extend_from_slice(self.rustc_args);
        Ok((args, additional_options))
    }

    /// Admit or prepare a library archive using the metadata bound to this reader's authored projection.
    fn reuse_library(&mut self, reader: &PlanReader, options: &mut [String]) -> Result<bool, DriverError> {
        let metadata = crate::native_plan_report::library_metadata(&self.identity.target, options, || {
            incan_mir_plan_native::with_native_positions(self.captured.positions(), || {
                reader.library_digest(self.project_root)
            })
        })
        .map_err(DriverError::Invocation)?;
        if let Some(reuse) = self.archive_reuse.take()
            && let Some(metadata) = metadata
        {
            let prepared = reuse
                .request
                .prepare(
                    self.output,
                    self.project_root,
                    &options[metadata],
                    &self.library_facades,
                    &self.captured.texts,
                    &self.captured.documentation,
                )
                .map_err(DriverError::Invocation)?;
            let reused = prepared.reused;
            *reuse.prepared = Some(prepared);
            if reused {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Read the compiler generation Oven staged a unit's record products under (`producer-profile` in the products
/// directory). It names the unit's incremental session, so a compiler never opens the session another one left.
/// Returns `None` when the profile is absent, unreadable or empty: such a unit keeps no session, since nothing would
/// tell two compilers' sessions apart.
fn producer_profile(products: &Path) -> Option<String> {
    std::fs::read_to_string(products.join("producer-profile"))
        .ok()
        .filter(|profile| !profile.is_empty())
}

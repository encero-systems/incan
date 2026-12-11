//! Run native compilation once its declaration and body readers have been selected.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use incan_driver::unit::{ToolchainAccess, UnitKind};

use super::active_plan::NativeBodySource;
use super::active_plan::checked_frames::CheckedNativeRoster;
use super::{
    COMPILATION, Callbacks, DriverError, FAILURE, NATIVE_INCREMENTAL_QUALIFIED, PlanReader, append_native_linkage,
    compilation_arguments, declared_features, ensure_no_active_plan, force_plan_failure_once, native_incremental,
    native_object_products, publish_loader_witness, run_plan_compiler, validate_crate_name,
};
use crate::identity::DriverIdentity;
use crate::library_exports::LibraryFacade;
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
    pub(crate) overflow_checks: bool,
    pub(crate) library_facades: Vec<LibraryFacade>,
    pub(crate) plan_record_report: Option<&'a Path>,
    pub(crate) previous_link_locator: Option<&'a Path>,
    pub(crate) captured_sources: Option<PathBuf>,
    pub(crate) captured_texts: BTreeMap<String, String>,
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
        ensure_no_active_plan()?;
        force_plan_failure_once()?;
        let features = declared_features(self.access)?;
        validate_crate_name(self.crate_name)?;
        let kind = self.kind;
        let interface_report = self.plan_record_report;
        let (declarations, callables, requirements) = roster.into_declarations();
        self.compile(requirements, features, Timing::requested(), |injected| {
            PlanReader::for_checked_unit(
                declarations,
                callables,
                bodies,
                injected,
                kind,
                interface_report,
                products,
            )
        })
    }

    /// Start rustc from the same declaration reader and preserve native publication order after code generation.
    pub(super) fn compile(
        self,
        mut requirements: NativeRequirements,
        features: Vec<String>,
        mut timing: Timing,
        prepare_reader: impl FnOnce(BTreeMap<String, InjectedBody>) -> Result<PlanReader, DriverError>,
    ) -> Result<(), DriverError> {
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
            overflow_checks,
            library_facades,
            plan_record_report,
            previous_link_locator,
            captured_sources,
            captured_texts,
        } = self;

        // ---- Optional shared native dependencies ----
        let mut compilation = COMPILATION.lock().map_err(|_| DriverError::State)?;
        if shared_store.is_some() && kind == UnitKind::Library {
            return Err(DriverError::Invocation(
                "shared native linking requires a development executable".into(),
            ));
        }
        let shared = match shared_store {
            Some(store) => {
                let mut roots: BTreeSet<_> = requirements.roots().collect();
                if kind == UnitKind::Test {
                    roots.insert("test");
                }
                crate::native_shared::libraries(roots, externs, dependency_search_paths, identity, store, installed)?
            }
            None => Vec::new(),
        };
        timing.mark("shared_dependencies");

        // ---- Fresh rustc session and planned MIR ----
        let _capture =
            crate::spans::captured_source_scope(captured_sources, captured_texts).map_err(DriverError::Invocation)?;
        let reader = prepare_reader(std::mem::take(&mut requirements.injected_bodies))?;
        reader.write_fingerprint_report()?;
        *FAILURE.lock().map_err(|_| DriverError::State)? = None;
        let all = externs.iter().chain(&shared).cloned().collect::<Vec<_>>();
        let mut args = compilation_arguments(crate_name, output, identity, kind, overflow_checks, &all);
        let search = crate::native_search::dependencies(&all, dependency_search_paths);
        let links_sysroot = access.links_sysroot() && kind != UnitKind::Library;
        append_native_linkage(&mut args, &shared, identity, shared_store, links_sysroot)?;
        args.extend_from_slice(rustc_args);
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
        let stores_objects = shared_store.is_some() && identity.target.ends_with("-apple-darwin");
        let mut completed = native_object_products::LinkCapture::issue(
            private.as_ref().zip(shared_store).filter(|_| stores_objects),
            &mut args,
            previous_link_locator,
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
        };
        let compiled = run_plan_compiler(&args, &mut callbacks);
        *compilation = std::mem::take(&mut callbacks.external_verification);
        compiled?;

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
        Ok(())
    }
}

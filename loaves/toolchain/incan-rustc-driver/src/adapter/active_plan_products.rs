//! Read the settled native bodies: each once for MIR, and in order for an explicit report.

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use rustc_middle::ty::TyCtxt;

use super::{DriverError, NativeQueryOwner, PlanReader, ReaderDeclarations};
use crate::error::PlanError;
use crate::native_declarations::{CallableHeader, DeclarationInputs};
use crate::native_plan_report::PlanReport;
use incan_lowering::{PlanAdmissions, PublicationBodies};
use incan_mir_plan_native::{Function, PlanType, PositionedFunction};

impl PlanReader {
    /// Give one selected executable to rustc's provider, which takes each body once.
    pub(in crate::adapter) fn take_body(
        &self,
        position: usize,
        owner: &NativeQueryOwner,
    ) -> Result<Arc<PositionedFunction>, PlanError> {
        if let ReaderDeclarations::Checked { uses, .. } = &self.declarations
            && uses[position].placed.swap(true, Ordering::Relaxed)
        {
            return Err(Self::invalid_body(owner, "native body was already placed".into()));
        }
        let declarations = self.declarations_for(self);
        let body = self
            .executable
            .claim(position, &declarations)
            .map_err(|why| Self::invalid_body(owner, why))?;
        self.validate_body(position, owner, body, &declarations)
    }

    /// Name the native definition that refused placement.
    fn invalid_body(owner: &NativeQueryOwner, reason: String) -> PlanError {
        PlanError::Invalid {
            function: owner.name.clone(),
            reason,
        }
    }

    /// Replay an optional publication/report executable independently of the rustc take lifecycle.
    fn read_body(&self, position: usize, owner: &NativeQueryOwner) -> Result<Arc<PositionedFunction>, PlanError> {
        let declarations = self.declarations_for(self);
        let body = self
            .executable
            .read(position, &declarations)
            .map_err(|why| Self::invalid_body(owner, why))?;
        self.validate_body(position, owner, body, &declarations)
    }

    /// Check either access route against its exact selected name and the request's declaration/effect inventory.
    fn validate_body(
        &self,
        position: usize,
        owner: &NativeQueryOwner,
        body: Arc<PositionedFunction>,
        declarations: &DeclarationInputs<'_>,
    ) -> Result<Arc<PositionedFunction>, PlanError> {
        let invalid = |reason| Self::invalid_body(owner, reason);
        if body.name != owner.name {
            return Err(invalid(
                "native executable disagrees with its selected declaration".into(),
            ));
        }
        if let ReaderDeclarations::Checked {
            headers,
            validation,
            uses,
            ..
        } = &self.declarations
            && !uses[position].verified.load(Ordering::Relaxed)
        {
            let Some(header) = headers.get(position).filter(|header| header.matches(&body)) else {
                return Err(invalid(
                    "native executable disagrees with its selected declaration".into(),
                ));
            };
            header.verify_effects(&body).map_err(invalid)?;
            validation.verify(declarations, &body)?;
            uses[position].verified.store(true, Ordering::Relaxed);
        }
        Ok(body)
    }

    /// Stage the native report's analysis rows while the rustc context still owns them.
    pub(in crate::adapter) fn observe_checked_report(&self, tcx: TyCtxt<'_>) -> Result<(), String> {
        if let ReaderDeclarations::Checked {
            report: Some(report), ..
        } = &self.declarations
        {
            let diagnostic = report
                .lock()
                .map_err(|why| why.to_string())?
                .as_ref()
                .is_some_and(|report| report.diagnostic.is_some());
            if !diagnostic {
                return Ok(());
            }
            let mut rows = String::new();
            crate::native_plan_report::write_monomorphization(tcx, &mut rows)?;
            let mut active = report.lock().map_err(|why| why.to_string())?;
            active
                .as_mut()
                .ok_or("native report was already published")?
                .observe(rows);
        }
        Ok(())
    }

    /// Publish the ordered checked report before releasing the driver's declarations and unread checked owners.
    pub(in crate::adapter) fn finish_checked_report(&self) -> Result<(), DriverError> {
        if let ReaderDeclarations::Checked {
            report: Some(report), ..
        } = &self.declarations
        {
            let active = report
                .lock()
                .map_err(|_| DriverError::State)?
                .take()
                .ok_or(DriverError::State)?;
            active.publish(self).map_err(DriverError::Invocation)?;
        }
        Ok(())
    }

    /// Whether this invocation's native declarations arrived separately from its executable.
    pub(in crate::adapter) fn has_checked_bodies(&self) -> bool {
        matches!(self.declarations, ReaderDeclarations::Checked { .. })
    }
}

/// The report files that a session writes from its settled bodies once rustc has succeeded.
pub(super) struct CheckedPlanReport {
    diagnostic: Option<PathBuf>,
    interface: Option<PathBuf>,
    products: Option<PathBuf>,
    analysis: String,
}

impl CheckedPlanReport {
    /// Name the report's files, when a report or the native interface is wanted.
    pub(super) fn requested(interface: Option<&Path>, products: Option<&Path>) -> Option<Self> {
        let diagnostic = incan_driver::invocation_inputs::setting("INCAN_NATIVE_PLAN_REPORT").map(PathBuf::from);
        (diagnostic.is_some() || interface.is_some()).then(|| Self {
            diagnostic,
            interface: interface.map(Path::to_path_buf),
            products: products.map(Path::to_path_buf),
            analysis: String::new(),
        })
    }

    /// Keep the analysis rows without holding a report lock across rustc's query calls.
    pub(super) fn observe(&mut self, analysis: String) {
        self.analysis = analysis;
    }

    /// Publish one body at a time, each read again from its settled product.
    pub(super) fn publish(self, plan: &PlanReader) -> Result<(), String> {
        let Some(headers) = plan.checked_headers() else {
            return Err("checked native report has no declaration roster".into());
        };
        let products = NativePublicationBodies { plan, headers };
        if let Some(path) = self.interface {
            if let Some(directory) = self.products {
                let unselected = PlanAdmissions::default();
                incan_lowering::publish_plan_records_from(
                    &plan.plan,
                    &products,
                    &directory.to_string_lossy(),
                    &path.to_string_lossy(),
                    plan.executable.plan_admissions().unwrap_or(&unselected),
                )
                .map_err(String::from)?;
            } else {
                incan_lowering::publish_whole_plan_record_from(plan, &products, &path)?;
            }
        }
        if let Some(path) = self.diagnostic {
            let report = PlanReport::capture_from(
                path,
                plan,
                products.len(),
                |position| (products.file_at(position), products.name_at(position)),
                |position| products.open(position),
            )?;
            report.finish(&self.analysis)?;
        }
        Ok(())
    }
}

/// Native publication reads the unit's settled bodies in the order of its declarations.
struct NativePublicationBodies<'a> {
    plan: &'a PlanReader,
    headers: &'a [CallableHeader],
}

impl PublicationBodies for NativePublicationBodies<'_> {
    type Lease<'a>
        = SettledBody
    where
        Self: 'a;

    /// Use the same positions as the declaration and native request rosters.
    fn len(&self) -> usize {
        self.headers.len()
    }

    /// Name the native definition chosen by checked declaration preparation.
    fn name_at(&self, position: usize) -> &str {
        &self.headers[position].name
    }

    /// Lend the source file that fixes the native interface's module part.
    fn file_at(&self, position: usize) -> &str {
        &self.headers[position].span.file
    }

    /// Select only the standalone synchronous unit entry from its checked ABI.
    fn is_unit_entry(&self, position: usize) -> bool {
        let frame = &self.headers[position];
        frame.parameters.is_empty() && frame.return_type == PlanType::Unit && !frame.is_async
    }

    /// Open a single body, whether or not rustc asked for it.
    fn open(&self, position: usize) -> Result<Self::Lease<'_>, String> {
        self.plan
            .read_body(position, &self.plan.query_owners[position])
            .map(SettledBody)
            .map_err(|error| error.to_string())
    }
}

/// One body for exactly one publication reader.
struct SettledBody(Arc<PositionedFunction>);

impl Deref for SettledBody {
    type Target = Function;

    /// Lend the function under the unit's native positions.
    fn deref(&self) -> &Function {
        &self.0
    }
}

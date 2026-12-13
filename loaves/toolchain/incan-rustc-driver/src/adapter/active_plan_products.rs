//! Lease the selected native body to MIR and retain ordered products for an explicit report.

use std::cell::RefCell;
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustc_middle::ty::TyCtxt;

use super::{DriverError, NativeBodyError, NativeQueryOwner, PlanReader, ReaderDeclarations};
use crate::error::PlanError;
use crate::native_declarations::CallableHeader;
use crate::native_plan_report::PlanReport;
use incan_lowering::PublicationBodies;
use incan_mir_plan_native::{Function, PlanType, PositionedFunction};

impl PlanReader {
    /// Move one selected executable into rustc's provider, ending the lock before MIR can request other owners.
    pub(in crate::adapter) fn take_body(
        &self,
        position: usize,
        owner: &NativeQueryOwner,
    ) -> Result<Arc<PositionedFunction>, PlanError> {
        let body = self
            .claim_body(position, owner)
            .map_err(|refusal| self.first_body_refusal(position, refusal))?
            .ok_or_else(|| Self::invalid_body(owner, "native body was already placed".into()))?;
        if let ReaderDeclarations::Checked {
            report: Some(report), ..
        } = &self.declarations
        {
            let invalid = |reason| PlanError::Invalid {
                function: owner.name.clone(),
                reason,
            };
            let mut active = report.lock().map_err(|why| invalid(why.to_string()))?;
            let report = active
                .as_mut()
                .ok_or_else(|| invalid("native report was already published".into()))?;
            report.retain(position, &body).map_err(invalid)?;
        }
        Ok(body)
    }

    /// Name the native definition that refused placement.
    fn invalid_body(owner: &NativeQueryOwner, reason: String) -> PlanError {
        PlanError::Invalid {
            function: owner.name.clone(),
            reason,
        }
    }

    /// Place a checked owner once. A failed owner keeps its typed refusal for the ordered error scan.
    fn claim_body(
        &self,
        position: usize,
        owner: &NativeQueryOwner,
    ) -> Result<Option<Arc<PositionedFunction>>, PlanError> {
        let ReaderDeclarations::Checked { placements, .. } = &self.declarations else {
            return self.place_body(position, owner).map(Some);
        };
        let mut placement = placements[position]
            .lock()
            .map_err(|why| Self::invalid_body(owner, why.to_string()))?;
        if let Some(result) = &*placement {
            return result.clone().map(|()| None);
        }
        let result = self.place_body(position, owner);
        *placement = Some(result.as_ref().map(|_| ()).map_err(Clone::clone));
        result.map(Some)
    }

    /// Validate one executable against its exact declaration before making it available to MIR or publication.
    fn place_body(&self, position: usize, owner: &NativeQueryOwner) -> Result<Arc<PositionedFunction>, PlanError> {
        let invalid = |reason| Self::invalid_body(owner, reason);
        let declarations = self.declarations_for(self);
        let body = self
            .executable
            .claim(position, &declarations)
            .map_err(|error| match error {
                NativeBodyError::Lowering { owner, reason } => PlanError::CheckedLowering { owner, reason },
                NativeBodyError::Admission(reason) => invalid(reason),
            })?;
        if body.name != owner.name {
            return Err(invalid(
                "native executable disagrees with its selected declaration".into(),
            ));
        }
        if let ReaderDeclarations::Checked {
            headers, validation, ..
        } = &self.declarations
        {
            let Some(header) = headers.get(position).filter(|header| header.matches(&body)) else {
                return Err(invalid(
                    "native executable disagrees with its selected declaration".into(),
                ));
            };
            header.verify_effects(&body).map_err(invalid)?;
            validation.verify(&declarations, &body)?;
        }
        Ok(body)
    }

    /// Once the invocation has failed, check still-pending predecessors in declaration order. Already verified
    /// owners stay released, and no product of the failed invocation reaches a report or the linker.
    fn first_body_refusal(&self, failed: usize, refusal: PlanError) -> PlanError {
        let ReaderDeclarations::Checked { .. } = &self.declarations else {
            return refusal;
        };
        let end = match &refusal {
            PlanError::CheckedLowering { owner, .. } => *owner,
            _ => failed,
        };
        for (position, owner) in self.query_owners.iter().take(end).enumerate() {
            if let Err(earlier) = self.claim_body(position, owner) {
                return earlier;
            }
        }
        refusal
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

/// A report privately keeps the serialized bytes of each MIR input until canonical publication reads it.
pub(super) struct CheckedPlanReport {
    diagnostic: Option<PathBuf>,
    interface: Option<PathBuf>,
    products: Option<PathBuf>,
    spool: File,
    positions: Vec<Option<(u64, u64)>>,
    analysis: String,
}

impl CheckedPlanReport {
    /// Keep a private extent store only when a report or the native interface needs its products.
    pub(super) fn requested(
        count: usize,
        interface: Option<&Path>,
        products: Option<&Path>,
    ) -> Result<Option<Self>, String> {
        let diagnostic = incan_driver::invocation_inputs::setting("INCAN_NATIVE_PLAN_REPORT").map(PathBuf::from);
        if diagnostic.is_none() && interface.is_none() {
            return Ok(None);
        }
        let spool = tempfile::tempfile_in(incan_driver::invocation_inputs::temporary_root())
            .map_err(|error| format!("cannot open native report spool: {error}"))?;
        Ok(Some(Self {
            diagnostic,
            interface: interface.map(Path::to_path_buf),
            products: products.map(Path::to_path_buf),
            spool,
            positions: vec![None; count],
            analysis: String::new(),
        }))
    }

    /// Copy the native wire representation into the report's stream while the selected MIR owner still lends it.
    pub(super) fn retain(&mut self, position: usize, body: &Function) -> Result<(), String> {
        let slot = self
            .positions
            .get_mut(position)
            .ok_or("native report has no declared body slot")?;
        if slot.is_some() {
            return Err("native report body was already retained".into());
        }
        let start = self.spool.seek(SeekFrom::End(0)).map_err(|error| error.to_string())?;
        let mut writer = postcard::to_io(body, BufWriter::new(&mut self.spool)).map_err(|error| error.to_string())?;
        writer.flush().map_err(|error| error.to_string())?;
        drop(writer);
        let end = self.spool.stream_position().map_err(|error| error.to_string())?;
        *slot = Some((start, end - start));
        Ok(())
    }

    /// Keep the analysis rows without holding a report lock across rustc's query calls.
    pub(super) fn observe(&mut self, analysis: String) {
        self.analysis = analysis;
    }

    /// Publish one validated body at a time. An owner left pending after codegen is demanded by the explicit report.
    pub(super) fn publish(mut self, plan: &PlanReader) -> Result<(), String> {
        let ReaderDeclarations::Checked { headers, .. } = &plan.declarations else {
            return Err("checked native report has no declaration roster".into());
        };
        let diagnostic = self.diagnostic.take();
        let interface = self.interface.take();
        let directory = self.products.take();
        let analysis = std::mem::take(&mut self.analysis);
        let products = NativePublicationBodies {
            plan,
            headers,
            archive: RefCell::new(self),
            retain_unread: interface.is_some(),
        };
        if let Some(path) = interface {
            if let Some(directory) = directory {
                // Native publication already needs these definitions. Open them before reading the Plan events they
                // emit, so a native reuse can still carry its authenticated Plan product and entry dependency.
                for position in plan.executable.pending_ordinary_products()? {
                    products.open(position)?;
                }
                let admissions = plan.executable.take_plan_admissions()?;
                incan_lowering::publish_plan_records_from(
                    &plan.plan,
                    &products,
                    &directory.to_string_lossy(),
                    &path.to_string_lossy(),
                    &admissions,
                )
                .map_err(String::from)?;
            } else {
                incan_lowering::publish_whole_plan_record_from(plan, &products, &path)?;
            }
        }
        if let Some(path) = diagnostic {
            let report = PlanReport::capture_from(
                path,
                plan,
                products.len(),
                |position| (products.file_at(position), products.name_at(position)),
                |position| products.open(position),
            )?;
            report.finish(&analysis)?;
        }
        Ok(())
    }
}

/// Native publication borrows its ordered declarations and uses its one extent store across readers.
struct NativePublicationBodies<'a> {
    plan: &'a PlanReader,
    headers: &'a [CallableHeader],
    archive: RefCell<CheckedPlanReport>,
    retain_unread: bool,
}

impl PublicationBodies for NativePublicationBodies<'_> {
    type Lease<'a>
        = ReportBody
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

    /// Open a single positioned body, retaining a pending body once if later publication readers still need it.
    fn open(&self, position: usize) -> Result<Self::Lease<'_>, String> {
        let selected = self.archive.borrow().positions[position];
        if let Some((start, length)) = selected {
            return read_body(&mut self.archive.borrow_mut().spool, start, length).map(ReportBody::Stored);
        }
        let product = self
            .plan
            .claim_body(position, &self.plan.query_owners[position])
            .map_err(|error| error.to_string())?
            .ok_or("native report has no extent for an already placed executable")?;
        if self.retain_unread {
            self.archive.borrow_mut().retain(position, &product)?;
        }
        Ok(ReportBody::Pending(product))
    }
}

/// Lend a restored or still pending body for exactly one report row.
enum ReportBody {
    Stored(Function),
    Pending(Arc<PositionedFunction>),
}

impl Deref for ReportBody {
    type Target = Function;

    /// Give the report encoder the current body regardless of where its lease was held.
    fn deref(&self) -> &Function {
        match self {
            Self::Stored(body) => body,
            Self::Pending(body) => body,
        }
    }
}

/// Read only the bounded extent of this owner from the private report stream.
fn read_body(spool: &mut File, start: u64, length: u64) -> Result<Function, String> {
    spool.seek(SeekFrom::Start(start)).map_err(|error| error.to_string())?;
    let length = usize::try_from(length).map_err(|_| "native report body exceeds address space")?;
    let mut encoded = vec![0; length];
    spool.read_exact(&mut encoded).map_err(|error| error.to_string())?;
    postcard::from_bytes(&encoded).map_err(|error| error.to_string())
}

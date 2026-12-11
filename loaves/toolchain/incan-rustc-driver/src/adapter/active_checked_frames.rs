//! Materialize one admitted checked owner when rustc requests its executable.

use std::sync::{Arc, Mutex};

use incan_lowering::{NamespaceBodyDemand, OrdinaryDeclarationTables, PreparedOrdinaryFrames};
use incan_mir_plan_native::{Plan, PlanType, PositionedFunction, SourceSpan, fold_native_product, fold_native_type};

use super::super::{CompilationSession, DriverError};
use super::{NativeBodyError, NativeBodySource};
use crate::native_declarations::{CallableHeader, DeclarationInputs, NativeBodyDeclarations, NativeUnitDeclarations};
use crate::native_requirements::NativeRequirements;

/// Native declaration tables and the separately owned checked executable provider of one unit.
pub(crate) struct CheckedNativeInputs {
    /// Placed layout and linkage tables, with no executable products.
    pub(super) declarations: Plan,
    /// Placed callable ABI in the same order as the provider's executable addresses.
    pub(super) callables: Vec<CallableHeader>,
    /// Checked storage needed for declaration preflight, before executable lowering creates any temporaries.
    pub(super) locals: Vec<Option<Vec<PlanType>>>,
    /// The single source of all checked executable demands.
    pub(super) bodies: CheckedBodyProvider,
}

/// Native layouts, callables and storage prepared before rustc opens a checked executable.
pub(in crate::adapter) struct CheckedNativeRoster {
    declarations: Plan,
    callables: Vec<CallableHeader>,
    requirements: NativeRequirements,
}

impl CheckedNativeRoster {
    /// Associate every callable with the checked storage for the same owner.
    pub(in crate::adapter) fn new(
        declarations: Plan,
        callables: Vec<CallableHeader>,
        locals: &[Option<Vec<PlanType>>],
    ) -> Result<Self, String> {
        if !declarations.functions.is_empty() || callables.len() != locals.len() {
            return Err("native declaration roster does not cover its exact checked owners".into());
        }
        let bodies = callables
            .iter()
            .zip(locals)
            .map(|(callable, locals)| NativeBodyDeclarations::from_header(callable, locals.as_deref()));
        let requirements = NativeRequirements::from_declarations(NativeUnitDeclarations::from(&declarations), bodies);
        Ok(Self {
            declarations,
            callables,
            requirements,
        })
    }

    /// Move the declaration tables and their preflight together into one native session.
    pub(in crate::adapter) fn into_declarations(self) -> (Plan, Vec<CallableHeader>, NativeRequirements) {
        (self.declarations, self.callables, self.requirements)
    }
}

impl CheckedNativeInputs {
    /// Place the checked headers and tables once. A program without a selected entry needs no native session.
    pub(crate) fn prepare(
        frames: PreparedOrdinaryFrames,
        tables: OrdinaryDeclarationTables,
        span: SourceSpan,
    ) -> Result<Option<Self>, String> {
        let Some(programs) = tables.programs else {
            return Ok(None);
        };
        let source_enums = tables.source_enums;
        let count = frames.owners().len();
        let mut callables = Vec::with_capacity(count);
        let mut locals = Vec::with_capacity(count);
        for position in 0..count {
            callables.push(CallableHeader::try_from((
                frames.signature(position).map_err(String::from)?,
                source_enums,
            ))?);
            locals.push(
                frames
                    .local_types(position)?
                    .map(|types| {
                        types
                            .map(|ty| fold_native_type(ty, source_enums))
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .transpose()?,
            );
        }
        let declarations = Plan {
            enums: tables.enums,
            models: tables.models,
            functions: Vec::new(),
            externals: tables.externals,
            span,
            statics: tables.statics,
            zip_carriers: tables.zip_carriers,
            exports: tables.exports,
            generic_models: tables.generic_models,
            generic_enums: tables.generic_enums,
            tests: tables.tests,
            programs,
        };
        Ok(Some(Self {
            declarations,
            callables,
            locals,
            bodies: CheckedBodyProvider::new(frames, source_enums),
        }))
    }

    /// Retire the borrowed storage facts after computing the one native linkage roster.
    pub(crate) fn into_compilation(self) -> Result<CheckedNativeCompilation, String> {
        Ok(CheckedNativeCompilation {
            roster: CheckedNativeRoster::new(self.declarations, self.callables, &self.locals)?,
            bodies: Arc::new(self.bodies),
        })
    }
}

/// A checked declaration roster together with the provider that lends its executable owners to rustc.
pub(crate) struct CheckedNativeCompilation {
    roster: CheckedNativeRoster,
    bodies: Arc<CheckedBodyProvider>,
}

impl CheckedNativeCompilation {
    /// Lend the linkage and publication inputs without opening any checked owner.
    pub(crate) fn declarations(&self) -> (&Plan, &[CallableHeader], &NativeRequirements) {
        (
            &self.roster.declarations,
            &self.roster.callables,
            &self.roster.requirements,
        )
    }

    /// Run the native session using the same body provider for each checked role.
    pub(crate) fn compile(self, session: CompilationSession<'_>) -> Result<(), DriverError> {
        session.compile_checked(self.roster, self.bodies)
    }

    /// Run either placement with the same exact consumer of ordered native product rows.
    pub(crate) fn compile_products(
        self,
        session: CompilationSession<'_>,
        products: Option<&std::path::Path>,
    ) -> Result<(), DriverError> {
        session.compile_checked_products(self.roster, self.bodies, products)
    }
}

/// Each checked frame keeps its executable unopened until its native definition claims it.
pub(super) struct CheckedBodyProvider {
    pub(super) pending: Mutex<PreparedOrdinaryFrames>,
    pub(super) source_enums: i64,
}

impl CheckedBodyProvider {
    /// Bind the checked frame roster to the enum positions admitted by native declaration preparation.
    pub(super) fn new(pending: PreparedOrdinaryFrames, source_enums: i64) -> Self {
        Self {
            pending: Mutex::new(pending),
            source_enums,
        }
    }
}

impl NativeBodySource for CheckedBodyProvider {
    /// Fingerprint the selected checked authority without opening its executable.
    fn checked_input(&self, position: usize) -> Result<Option<String>, String> {
        self.pending.lock().map_err(|why| why.to_string())?.body_input(position)
    }

    /// Preserve the same already settled module notes after either native driver placement.
    fn take_plan_admissions(&self) -> Result<incan_lowering::PlanAdmissions, String> {
        Ok(self
            .pending
            .lock()
            .map_err(|why| why.to_string())?
            .take_plan_admissions())
    }

    /// Consume the selected owner, release checked storage, and verify its native declaration requirements.
    fn claim(
        &self,
        position: usize,
        declarations: &DeclarationInputs<'_>,
    ) -> Result<Arc<PositionedFunction>, NativeBodyError> {
        let mut frames = self.pending.lock().map_err(|why| why.to_string())?;
        if let Some(positioned) = frames.claim_positioned(position)? {
            return Ok(positioned.share_body());
        }
        let owner = frames.executable_owner(position);
        let (function, mut externals, instances, helpers) = frames
            .lower(
                position,
                NamespaceBodyDemand::OrdinaryFrame {
                    page_miss: "native MIR demand",
                },
            )
            .map_err(|reason| NativeBodyError::Lowering { owner, reason })?;
        if !frames.admits_instances(&instances) {
            return Err("checked body selected a native instance outside its declared roster"
                .to_owned()
                .into());
        }
        drop(frames);
        if let Some(helper) = helpers.first() {
            return Err(format!(
                "checked body produced a helper outside its declared roster: `{}`",
                helper.name
            )
            .into());
        }
        let placed = fold_native_product(function, &mut externals, self.source_enums)?;
        for used in &externals {
            if !declarations.externals_for(&used.path).any(|declared| {
                declared.parameters == used.parameters
                    && declared.return_type == used.return_type
                    && declared.type_arguments == used.type_arguments
            }) {
                return Err(format!(
                    "checked body selected an undeclared native dependency `{}` at {}:{}:{}",
                    used.path, used.span.file, used.span.line, used.span.column
                )
                .into());
            }
        }
        Ok(placed.share_body())
    }
}

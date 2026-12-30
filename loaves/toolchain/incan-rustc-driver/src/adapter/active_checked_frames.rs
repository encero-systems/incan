//! Declare a unit's settled frames to rustc, and read each one's product when rustc or the unit's publication asks.

use std::sync::Arc;

use incan_lowering::{
    LibraryProjection, LoweringError, NativeBodies, OrdinaryDeclarationTables, PreparedOrdinaryFrames,
};
use incan_mir_plan_native::{ExternalFunction, Plan, PlanType, PositionedFunction, SourceSpan, fold_native_type};

use super::super::{CompilationSession, DriverError};
use super::NativeBodySource;
use crate::native_declarations::{CallableHeader, DeclarationInputs, NativeBodyDeclarations, NativeUnitDeclarations};
use crate::native_requirements::{InjectedBody, NativeRequirements};
use std::collections::BTreeMap;

#[path = "active_checked_receipt.rs"]
mod receipt;
pub(crate) use receipt::CheckedNativeReceipt;

/// Native declaration tables and the separately owned settled bodies of one unit.
pub(crate) struct CheckedNativeInputs {
    /// Placed layout and linkage tables, with no executable products.
    pub(super) declarations: Plan,
    /// Placed callable ABI in the same order as the unit's bodies.
    pub(super) callables: Vec<CallableHeader>,
    /// Checked storage needed for declaration preflight, before executable lowering creates any temporaries.
    pub(super) locals: Vec<Option<Vec<PlanType>>>,
    /// The single source of every native body.
    pub(super) bodies: NativeBodies,
}

/// Native layouts, callables and storage prepared before rustc opens a checked executable.
pub(in crate::adapter) struct CheckedNativeRoster {
    pub(in crate::adapter) declarations: Arc<Plan>,
    pub(in crate::adapter) callables: Arc<[CallableHeader]>,
    pub(in crate::adapter) requirements: Arc<NativeRequirements>,
    pub(in crate::adapter) indexes: Arc<crate::native_declarations::DeclarationIndexes>,
    pub(in crate::adapter) injected: Arc<BTreeMap<String, InjectedBody>>,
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
        let indexes = crate::native_declarations::DeclarationIndexes::for_names(
            callables.iter().map(|header| header.name.as_str()),
            &declarations.externals,
        );
        let inputs = DeclarationInputs::from_parts(
            &declarations,
            crate::native_declarations::CallableDeclarations::Headers(&callables),
            &indexes,
        );
        let mut requirements = NativeRequirements::from_declarations(
            NativeUnitDeclarations::from(&declarations),
            |name| inputs.function(name),
            bodies,
        );
        let injected = std::mem::take(&mut requirements.injected_bodies);
        Ok(Self {
            declarations: Arc::new(declarations),
            callables: callables.into(),
            requirements: Arc::new(requirements),
            indexes: Arc::new(indexes),
            injected: Arc::new(injected),
        })
    }
}

impl CheckedNativeInputs {
    /// Place the checked headers and tables once, then settle every body and give up the checked declarations. A
    /// program without a selected entry needs no native session.
    pub(crate) fn prepare(
        frames: PreparedOrdinaryFrames,
        tables: OrdinaryDeclarationTables,
        library: Option<&LibraryProjection<'_>>,
        span: SourceSpan,
    ) -> Result<Option<Self>, LoweringError> {
        let Some(programs) = tables.programs else {
            return Ok(None);
        };
        let source_enums = tables.source_enums;
        let count = frames.owners().len();
        let mut callables = Vec::with_capacity(count);
        let mut locals = Vec::with_capacity(count);
        for position in 0..count {
            if let Some(product) = frames.open_product(position) {
                callables.push(CallableHeader::from_open(product));
                locals.push(Some(product.locals.iter().map(|local| local.ty.clone()).collect()));
                continue;
            }
            callables.push(CallableHeader::try_from((frames.signature(position)?, source_enums))?);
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
            open_traits: tables.open_traits,
            tests: tables.tests,
            programs,
        };
        Ok(Some(Self {
            declarations,
            callables,
            locals,
            bodies: frames.into_native_bodies(source_enums, library)?,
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

/// A checked declaration roster together with the settled bodies it declares.
pub(crate) struct CheckedNativeCompilation {
    roster: CheckedNativeRoster,
    bodies: Arc<NativeBodies>,
}

impl CheckedNativeCompilation {
    /// Rejoin independently verified native declarations and settled bodies.
    fn from_receipt(roster: CheckedNativeRoster, bodies: NativeBodies) -> Self {
        Self {
            roster,
            bodies: Arc::new(bodies),
        }
    }

    /// Lend the already admitted declaration owner to the handoff writer.
    fn roster(&self) -> &CheckedNativeRoster {
        &self.roster
    }

    /// Lend the unit's settled bodies.
    pub(super) fn body_provider(&self) -> &NativeBodies {
        &self.bodies
    }

    /// Lend the linkage and publication inputs without opening any checked owner.
    pub(crate) fn declarations(&self) -> (&Plan, &[CallableHeader], &NativeRequirements) {
        (
            &self.roster.declarations,
            &self.roster.callables,
            &self.roster.requirements,
        )
    }

    /// Bind the checked tables and settled bodies to a live mixed rustc session.
    pub(in crate::adapter) fn into_mixed_reader(
        self,
        kind: incan_driver::unit::UnitKind,
        report: Option<&std::path::Path>,
        products: Option<&std::path::Path>,
    ) -> Result<(super::PlanReader, Arc<NativeRequirements>), String> {
        let reader = super::PlanReader::for_checked_unit(
            self.roster.declarations,
            self.roster.callables,
            self.roster.indexes,
            self.bodies,
            self.roster.injected,
            kind,
            report,
            products,
            false,
        )
        .map_err(|error| error.to_string())?;
        Ok((reader, self.roster.requirements))
    }

    /// Return a requested governed transfer before rustc reads any body.
    pub(crate) fn compile_at(
        &self,
        session: CompilationSession<'_>,
        products: Option<&std::path::Path>,
        placement: crate::adapter::NativePlacement<'_>,
    ) -> Result<Option<crate::native_macro_reach::NativeMacroReach>, DriverError> {
        session.compile_at(
            &self.roster,
            Arc::clone(&self.bodies) as Arc<dyn NativeBodySource>,
            products,
            placement,
        )
    }
}

impl NativeBodySource for NativeBodies {
    /// Lend the identity that rustc reuses a frame's MIR under.
    fn checked_input(&self, position: usize) -> Result<Option<&str>, String> {
        self.input(position)
    }

    /// Lend the identity of a library's frames together.
    fn library_input(&self) -> Option<[u8; 32]> {
        NativeBodies::library_input(self)
    }

    /// Lend the module notes that settling the unit left, after either native driver placement.
    fn plan_admissions(&self) -> Option<&incan_lowering::PlanAdmissions> {
        Some(self.admissions())
    }

    /// Transfer a frame's executable to rustc, checking its dependencies against this request's declarations.
    fn claim(&self, position: usize, declarations: &DeclarationInputs<'_>) -> Result<Arc<PositionedFunction>, String> {
        validate_body_dependencies(self.take(position)?, declarations)
    }

    /// Replay a settled report body without consuming a pending native owner, under identical dependency checks.
    fn read(&self, position: usize, declarations: &DeclarationInputs<'_>) -> Result<Arc<PositionedFunction>, String> {
        validate_body_dependencies(self.open(position)?, declarations)
    }
}

/// Hold both consuming native bodies and reloadable report bodies to the same per-request external declarations.
fn validate_body_dependencies(
    (function, externals): (Arc<PositionedFunction>, Vec<ExternalFunction>),
    declarations: &DeclarationInputs<'_>,
) -> Result<Arc<PositionedFunction>, String> {
    for used in &externals {
        if !declarations.externals_for(&used.path).any(|declared| {
            declared.parameters == used.parameters
                && declared.return_type == used.return_type
                && declared.type_arguments == used.type_arguments
        }) {
            return Err(format!(
                "checked body selected an undeclared native dependency `{}` at {}:{}:{}",
                used.path, used.span.file, used.span.line, used.span.column
            ));
        }
    }
    Ok(function)
}

#[cfg(test)]
#[path = "active_plan_checked_stored_tests.rs"]
mod stored_tests;

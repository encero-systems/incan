//! Validate source uses that require a callable's settled input to lend a value.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use incan_frontend::diagnostics::DiagnosticPhase;
use incan_frontend::parsed_module::ParsedModule;
use incan_frontend::typechecker::{CallableInputCheck, TypeCheckInfo};
use incan_semantics_core::body_ir::{Body, BodyIrModule};
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, IncanInputAccess, IncanType};

use crate::diagnostics::{CliDiagnostic, CliDiagnosticFailure};

/// Only modules with outstanding input-access requirements take part in the check.
#[derive(Debug, Clone, Default)]
pub(crate) struct CallableInputChecks {
    required: BTreeMap<usize, Vec<CallableInputCheck>>,
    place_aliases: BTreeMap<usize, Arc<TypeCheckInfo>>,
}

impl CallableInputChecks {
    /// Keep a checked module's requirements in source order without storing empty rows.
    pub(crate) fn record(&mut self, module: usize, checks: Vec<CallableInputCheck>) {
        if !checks.is_empty() {
            self.required.insert(module, checks);
        }
    }

    /// Keep a shared handle to each module with a place loan that needs a selected access fact.
    pub(crate) fn record_place_aliases(&mut self, module: usize, info: &Arc<TypeCheckInfo>) {
        if info.required_place_alias_targets().next().is_some() {
            self.place_aliases.insert(module, Arc::clone(info));
        }
    }

    /// The checks of the modules `kept` selects, renumbered to their positions among the kept modules.
    pub(crate) fn retain_modules(self, kept: &[bool]) -> Self {
        let positions = kept_positions(kept);
        let renumber = |module: usize| positions.get(module).copied().flatten();
        Self {
            required: self
                .required
                .into_iter()
                .filter_map(|(module, checks)| Some((renumber(module)?, checks)))
                .collect(),
            place_aliases: self
                .place_aliases
                .into_iter()
                .filter_map(|(module, info)| Some((renumber(module)?, info)))
                .collect(),
        }
    }

    /// Diagnostic-only requests can skip source Body IR when no use requires further input checking.
    pub(crate) fn is_empty(&self) -> bool {
        self.required.is_empty() && self.place_aliases.is_empty()
    }

    /// The exact declarations needed even when they are only implicitly called, as with equality.
    pub(crate) fn targets(&self) -> impl Iterator<Item = &CanonicalSymbolId> {
        self.required.values().flatten().map(CallableInputCheck::target).chain(
            self.place_aliases
                .values()
                .flat_map(|info| info.required_place_alias_targets()),
        )
    }

    /// Check the exact source or published frames selected by the unit's normal source settlement. Both CLI
    /// diagnostics and native compilation go through this boundary before consuming the settled source.
    pub(super) fn validate(
        &self,
        sources: &[ParsedModule],
        bodies: &[BodyIrModule],
    ) -> Result<(), CliDiagnosticFailure> {
        if self.is_empty() {
            return Ok(());
        }
        let frames = self.frames(bodies);
        let mut failure = CliDiagnosticFailure {
            diagnostics: Vec::new(),
            related_sources: Default::default(),
            warnings: Vec::new(),
        };
        for (&index, checks) in &self.required {
            let source = &sources[index];
            let inferred = inferred_lending_destinations(checks, &bodies[bodies.len() - sources.len() + index]);
            failure.diagnostics.extend(checks.iter().filter_map(|check| {
                if let Some((site, slot)) = check.inferred_destination()
                    && !inferred.contains(&(site, slot))
                {
                    return None;
                }
                let error = check.refusal(frames.get(check.target()).copied().flatten())?;
                Some(CliDiagnostic::in_module(source, error, DiagnosticPhase::Typecheck))
            }));
        }
        for (&index, info) in &self.place_aliases {
            let source = &sources[index];
            failure.diagnostics.extend(
                info.place_alias_refusals(|target| frames.get(target).copied().flatten())
                    .into_iter()
                    .map(|error| CliDiagnostic::in_module(source, error, DiagnosticPhase::Typecheck)),
            );
        }
        if failure.diagnostics.is_empty() {
            Ok(())
        } else {
            Err(failure)
        }
    }

    /// Read each selected declaration frame once, including declaration-only published Loaf frames.
    fn frames<'a>(&'a self, bodies: &'a [BodyIrModule]) -> HashMap<&'a CanonicalSymbolId, Option<&'a Body>> {
        let mut frames = self.targets().map(|target| (target, None)).collect::<HashMap<_, _>>();
        for module in bodies {
            for body in &module.bodies {
                if let Some(frame) = body.canonical.as_ref().and_then(|identity| frames.get_mut(identity)) {
                    *frame = Some(body);
                }
            }
            for callable in &module.loaf_callables {
                if let Some(frame) = frames.get_mut(&callable.canonical)
                    && let Some(declaration) = callable.declaration_frame()
                {
                    *frame = Some(declaration);
                }
            }
        }
        frames
    }
}

/// Read inferred lending at the checked conversion, so taking slots impose no Clone requirement.
fn inferred_lending_destinations(
    checks: &[CallableInputCheck],
    module: &BodyIrModule,
) -> HashSet<(HirSourceSpan, usize)> {
    let candidates = checks
        .iter()
        .filter_map(CallableInputCheck::inferred_destination)
        .collect::<HashSet<_>>();
    if candidates.is_empty() {
        return HashSet::new();
    }
    let mut lending = HashSet::new();
    for local in module.bodies.iter().flat_map(|body| &body.locals) {
        if let IncanType::Function { params, .. } = local.ty.callable_view_signature() {
            for (slot, parameter) in params.iter().enumerate() {
                let conversion = (local.span, slot);
                if parameter.input_access == IncanInputAccess::InferredShared && candidates.contains(&conversion) {
                    lending.insert(conversion);
                }
            }
        }
    }
    lending
}

/// The position of each module among the modules `kept` selects; `None` for a module left out.
pub(crate) fn kept_positions(kept: &[bool]) -> Vec<Option<usize>> {
    let mut next = 0;
    kept.iter()
        .map(|&keep| {
            keep.then(|| {
                next += 1;
                next - 1
            })
        })
        .collect()
}

//! Validate source uses that require a callable's settled input to lend a value.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use incan_frontend::diagnostics::DiagnosticPhase;
use incan_frontend::parsed_module::ParsedModule;
use incan_frontend::typechecker::{CallableInputCheck, PendingPlaceChecks, TypeCheckInfo};
use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::{Body, BodyIrModule};

use crate::diagnostics::{CliDiagnostic, CliDiagnosticFailure};

/// Only modules with outstanding input-access requirements take part in the check.
#[derive(Debug, Clone, Default)]
pub(crate) struct CallableInputChecks {
    required: BTreeMap<usize, Vec<CallableInputCheck>>,
    place_aliases: BTreeMap<usize, Arc<TypeCheckInfo>>,
    migration: BTreeMap<usize, Vec<Arc<PendingPlaceChecks>>>,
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

    /// Keep a module's unfinished advisory graphs along the same route as its required callable input checks.
    pub(crate) fn record_migration(&mut self, module: usize, info: &TypeCheckInfo) {
        let checks = info.pending_place_checks().cloned().collect::<Vec<_>>();
        if !checks.is_empty() {
            self.migration.insert(module, checks);
        }
    }

    /// Diagnostic-only requests can skip source Body IR when no use requires further input checking.
    pub(crate) fn is_empty(&self) -> bool {
        !self.has_required_checks() && self.migration.is_empty()
    }

    /// Only existing language requirements can turn a check request into a refusal.
    pub(super) fn has_required_checks(&self) -> bool {
        !self.required.is_empty() || !self.place_aliases.is_empty()
    }

    /// The exact declarations needed even when they are only implicitly called, as with equality.
    pub(crate) fn targets(&self) -> impl Iterator<Item = &CanonicalSymbolId> {
        self.required
            .values()
            .flatten()
            .map(CallableInputCheck::target)
            .chain(
                self.place_aliases
                    .values()
                    .flat_map(|info| info.required_place_alias_targets()),
            )
            .chain(self.migration.values().flatten().flat_map(|pending| pending.targets()))
    }

    /// Check the exact source or published frames selected by the unit's normal source settlement. Both CLI
    /// diagnostics and native compilation go through this boundary before consuming the settled source.
    pub(super) fn validate(
        &self,
        sources: &[ParsedModule],
        bodies: &[BodyIrModule],
        report: Option<(&super::CompilationAnalysis, &mut Vec<CliDiagnostic>)>,
    ) -> Result<(), CliDiagnosticFailure> {
        if self.is_empty() {
            return Ok(());
        }
        let frames = self.frames(bodies);
        if let Some((analysis, warnings)) = report {
            self.settle_migration(sources, analysis, &frames, warnings);
        }
        let mut failure = CliDiagnosticFailure {
            diagnostics: Vec::new(),
            related_sources: Default::default(),
            warnings: Vec::new(),
        };
        for (&index, checks) in &self.required {
            let source = &sources[index];
            failure.diagnostics.extend(checks.iter().filter_map(|check| {
                let error = check.refusal(frames.get(check.target()).copied().flatten())?;
                Some(CliDiagnostic {
                    file_path: source.file_path.to_string_lossy().into_owned(),
                    source: source.source.clone(),
                    phase: DiagnosticPhase::Typecheck,
                    error,
                })
            }));
        }
        for (&index, info) in &self.place_aliases {
            let source = &sources[index];
            failure.diagnostics.extend(
                info.place_alias_refusals(|target| frames.get(target).copied().flatten())
                    .into_iter()
                    .map(|error| CliDiagnostic {
                        file_path: source.file_path.to_string_lossy().into_owned(),
                        source: source.source.clone(),
                        phase: DiagnosticPhase::Typecheck,
                        error,
                    }),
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

    /// Update the staged warnings in source order without copying any caller source text.
    fn settle_migration(
        &self,
        sources: &[ParsedModule],
        analysis: &super::CompilationAnalysis,
        frames: &HashMap<&CanonicalSymbolId, Option<&Body>>,
        warnings: &mut Vec<CliDiagnostic>,
    ) {
        for (&index, checks) in &self.migration {
            let source = &sources[index];
            let path = source.file_path.to_string_lossy();
            let Some(info) = analysis.type_info_for_path(&source.file_path) else {
                continue;
            };
            for check in checks {
                let claims = |warning: &CliDiagnostic| warning.file_path == path && check.claims(&warning.error);
                let staged = warnings
                    .iter()
                    .filter(|warning| claims(warning))
                    .map(|warning| warning.error.clone())
                    .collect();
                let selected = check.warnings(info, staged, |target| frames.get(target).copied().flatten());
                let mut selected = selected
                    .into_iter()
                    .map(|warning| (warning.span, warning))
                    .collect::<BTreeMap<_, _>>();
                warnings.retain_mut(|warning| {
                    if !claims(warning) {
                        return true;
                    }
                    let Some(settled) = selected.remove(&warning.error.span) else {
                        return false;
                    };
                    warning.error = settled;
                    true
                });
            }
        }
    }
}

//! Validate source uses that require a callable's settled input to lend a value.

use std::collections::{BTreeMap, HashMap};

use incan_frontend::diagnostics::DiagnosticPhase;
use incan_frontend::parsed_module::ParsedModule;
use incan_frontend::typechecker::CallableInputCheck;
use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::BodyIrModule;

use crate::diagnostics::{CliDiagnostic, CliDiagnosticFailure};

/// Only modules with outstanding input-access requirements take part in the check.
#[derive(Debug, Clone, Default)]
pub(crate) struct CallableInputChecks(BTreeMap<usize, Vec<CallableInputCheck>>);

impl CallableInputChecks {
    /// Keep a checked module's requirements in source order without storing empty rows.
    pub(crate) fn record(&mut self, module: usize, checks: Vec<CallableInputCheck>) {
        if !checks.is_empty() {
            self.0.insert(module, checks);
        }
    }

    /// Diagnostic-only requests can skip source Body IR when no use requires further input checking.
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The exact declarations needed even when they are only implicitly called, as with equality.
    pub(crate) fn targets(&self) -> impl Iterator<Item = &CanonicalSymbolId> {
        self.0.values().flatten().map(CallableInputCheck::target)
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
        let mut failure = CliDiagnosticFailure {
            diagnostics: Vec::new(),
            related_sources: Default::default(),
            warnings: Vec::new(),
        };
        for (&index, checks) in &self.0 {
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
        if failure.diagnostics.is_empty() {
            Ok(())
        } else {
            Err(failure)
        }
    }
}

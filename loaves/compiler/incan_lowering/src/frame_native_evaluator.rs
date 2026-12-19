//! Select the native declarations for an independently addressed checked evaluator.

use std::collections::BTreeMap;

use incan_mir_plan_native::{Callee, EnumDeclaration, PlanType};
use incan_semantics_core::HirSourceSpan;
use internal_models_native::namespace_nominal_records::{ClosureFrameFacts, NominalFrameFacts};

use crate::checked_values::indexed_location;
use crate::helper_sites::HelperSite;

use super::{FrameDeclaration, FrameDependencies, FrameSelection, closure_frames};

impl FrameSelection<'_> {
    /// Close the evaluator's own checked runtime and native uses at its stable lifted identity.
    pub(super) fn declare_evaluator_inputs(
        &self,
        parent: &str,
        site: &ClosureFrameFacts,
        types: &[PlanType],
        intrinsics: &[EnumDeclaration],
        declaration: &FrameDeclaration,
        authored: Option<&NominalFrameFacts>,
    ) -> Result<(FrameDependencies, bool), String> {
        let location = |start| indexed_location(&declaration.line_starts, &HirSourceSpan::new(start, start), self.file);
        let mut dependencies = FrameDependencies::default();
        let address = crate::nominal_frames::evaluator_owner(parent, site);
        let retained = self.program.recorded.namespace_evaluator(self.body, &address)?;
        let facts = retained.as_ref().map(|record| record.facts).or(authored);
        if let Some(record) = facts {
            let suffix = HelperSite::closure_suffix(&site.branches, site.statement);
            let name = crate::closure_lifting::lifted_closure_name(declaration.native_owner(), &suffix);
            self.declare_retained_native_inputs(&record.demands, intrinsics, &location, &name, &mut dependencies)?;
            let mut item_carriers = BTreeMap::new();
            dependencies.guarded_helpers.extend(dependencies.stored_items.declare(
                self,
                &record.demands.callable_items,
                types,
                intrinsics,
                (&name, &declaration.line_starts),
                &mut dependencies.externals,
                &mut item_carriers,
            )?);
            dependencies
                .stored_items
                .declare_pointer_uses(&name, &item_carriers, &mut dependencies.guarded_helpers)?;
            crate::dictionary_key_text::declare_key_formatters(
                &name,
                &self.program.nominals,
                &self.program.enums,
                &mut dependencies.externals,
                &mut dependencies.guarded_helpers,
            )?;
            crate::frozen_key_probes::declare_key_predicates(
                &name,
                &mut dependencies.externals,
                &mut dependencies.guarded_helpers,
            )?;
        } else {
            for format in &site.formats {
                let span = location(format.start);
                if let Some(formatter) = crate::frame_format_uses::declare_format_use(
                    self,
                    format,
                    intrinsics,
                    &span,
                    &mut dependencies.externals,
                    &mut dependencies.calls,
                )? {
                    dependencies.calls.push(Callee {
                        kind: formatter.kind,
                        span,
                    });
                }
            }
        }
        let scoped = facts.is_some_and(|record| record.demands.operation_sites.is_some())
            && closure_frames::has_scoped_evaluator(self.body, site);
        Ok((dependencies, scoped))
    }
}

//! Native injected declarations selected by one checked executable's projected facts.

use incan_mir_plan_native::{Callee, CalleeKind, EnumDeclaration};
use incan_semantics_core::HirSourceSpan;
use internal_models_native::namespace_nominal_records::FrameDemandFacts;

use super::FrameSelection;
use crate::checked_values::indexed_location;
use crate::foreign_calls::checked_foreign_declaration;
use crate::layout_types::native_source_type;
use crate::nominal_frames::{FrameNativeUse, visit_native_uses};
use crate::reflection::field_metadata_carrier;
use crate::type_metadata::{require_field_table, type_metadata_owner};

impl FrameSelection<'_> {
    /// Lend the recorded native effects of the selected role. Authored frames still have their checked prefix.
    pub(super) fn declared_native_uses(
        &self,
        intrinsics: &[EnumDeclaration],
        line_starts: &[i64],
        facts: Option<&FrameDemandFacts>,
    ) -> Result<Vec<Callee>, String> {
        let mut effects = Vec::new();
        let mut retain = |effect: FrameNativeUse<'_>, start: usize| -> Result<(), String> {
            let kind = self.native_use(intrinsics, effect)?;
            let span = indexed_location(line_starts, &HirSourceSpan::new(start, start), self.file);
            effects.push(Callee { kind, span });
            Ok(())
        };
        if let Some(facts) = facts {
            for (target, start) in &facts.foreign_calls {
                retain(FrameNativeUse::Foreign(target), *start)?;
            }
            for (target, start) in &facts.field_tables {
                retain(FrameNativeUse::FieldTable(target), *start)?;
            }
        } else {
            let mut selected = Ok(());
            visit_native_uses(self.body, |effect, start| {
                if selected.is_ok() {
                    selected = retain(effect, start);
                }
            });
            selected?;
        }
        Ok(effects)
    }

    /// Build the native bridge or metadata requirement from checked identities and the declared layout tables.
    fn native_use(&self, intrinsics: &[EnumDeclaration], effect: FrameNativeUse<'_>) -> Result<CalleeKind, String> {
        let constructors = &self.program.constructors;
        let nominals = &self.module.nominal_declarations;
        match effect {
            FrameNativeUse::Foreign(target) => checked_foreign_declaration(target, |ty| {
                native_source_type(
                    constructors,
                    nominals,
                    &self.module.enum_declarations,
                    self.unions,
                    ty,
                    intrinsics,
                    "",
                )
            })
            .map(CalleeKind::Foreign),
            FrameNativeUse::FieldTable(target) => {
                let owner = type_metadata_owner(
                    constructors,
                    nominals,
                    target,
                    (&self.body.type_parameters, self.type_arguments),
                )?;
                require_field_table(target)?;
                let (info, _) = field_metadata_carrier(nominals, owner)?;
                Ok(CalleeKind::FieldMetadata(owner, info))
            }
        }
    }
}

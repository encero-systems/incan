//! Lend the selected whole-module Plan's exact members to individual native requests.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use incan_mir_plan_native::{AdmittedFunction, AdmittedModule, FunctionSlot};
use incan_semantics_core::body_ir::BodyIrModule;

use super::super::{FrameAddress, OrdinaryDeclarationTables, OrdinaryRecipe, PreparedOrdinaryFrames};
use super::OrdinaryProducts;
use crate::classes::body_module_identity;
use crate::plan_modules::{AdmittedProduct, ModulePage, PlanAdmissions, SettledMembers, admitted_page, settle_members};
use crate::program_entries::modules::{
    ModuleContext, ModuleInput, matching_positioned_reuse, restore_positioned_member,
};
use crate::program_entries::{no_emitted_frames, selected_positioned_page};

/// Exact executable addresses for modules whose checked and positioned selection agree.
#[derive(Default)]
pub(super) struct PositionedNativeProducts {
    modules: Vec<ModuleLease>,
    owners: BTreeMap<usize, (usize, usize)>,
}

/// An authenticated positioned page and the original source placement of its executables.
struct ModuleLease {
    owner: String,
    file: String,
    page: ModulePage,
}

impl PositionedNativeProducts {
    /// Certify the selected module roster through the same checked context as ordinary positioned reuse.
    pub(super) fn select(
        prepared: &PreparedOrdinaryFrames,
        tables: &OrdinaryDeclarationTables,
        products: &OrdinaryProducts,
        admissions: &mut PlanAdmissions,
    ) -> Result<Self, String> {
        let source_enums = usize::try_from(tables.source_enums).map_err(|why| why.to_string())?;
        let enums = tables
            .enums
            .get(..source_enums)
            .ok_or("positioned module source enum prefix is unavailable")?;
        let Some(mut layout) = ModuleContext::from_declarations(
            &tables.models,
            enums,
            &prepared.context,
            &products.nominals,
            &products.linked,
            Some(&products.generation),
            prepared.program.overflow_checks,
        ) else {
            return Ok(Self::default());
        };
        let Some(layout) = layout.witness(&prepared.intrinsics) else {
            return Ok(Self::default());
        };
        let emitted = no_emitted_frames();
        let mut candidates = BTreeMap::<_, (usize, Vec<usize>)>::new();
        for (position, pending) in prepared.pending.iter().enumerate() {
            let Some(OrdinaryRecipe::Checked(FrameAddress::Callable(body), Ok(_))) = pending.declaration.as_ref()
            else {
                continue;
            };
            let Some(selection) = admissions.selection() else {
                break;
            };
            let owner = body_module_identity(&prepared.context.bodies[*body])?;
            if selection.module(&owner).is_some_and(|module| module.positioned) {
                candidates
                    .entry(owner)
                    .or_insert_with(|| (pending.source, Vec::new()))
                    .1
                    .push(position);
            }
        }
        let mut selected = Self::default();
        for (owner, (source, positions)) in candidates {
            let page = admitted_page(Some(&products.directory), &owner, Some(&products.generation));
            if !selected_positioned_page(admissions, &owner, &page) {
                continue;
            }
            let file = &prepared.files[source];
            let body_positions = positions
                .iter()
                .map(|&position| match &prepared.pending[position].declaration {
                    Some(OrdinaryRecipe::Checked(FrameAddress::Callable(body), Ok(_))) => Ok(*body),
                    _ => Err("positioned module no longer names its checked callable"),
                })
                .collect::<Result<Vec<_>, _>>()?;
            let Ok(input) = ModuleInput::resolve(
                &owner,
                file,
                &body_positions,
                &prepared.context,
                &prepared.program,
                &emitted,
                &prepared.checked_witnesses,
                layout,
            ) else {
                continue;
            };
            let Some(reuse) = matching_positioned_reuse(&input, &page, &owner)? else {
                continue;
            };
            if !reuse.externals.is_empty()
                || !reuse.requests.is_empty()
                || !reuse.carriers.is_empty()
                || reuse
                    .members
                    .iter()
                    .any(|member| !member.helpers.is_empty() || !member.references.is_empty())
            {
                continue;
            }
            if input.positions.len() != positions.len() {
                continue;
            }
            for (&body, member) in input.positions.iter().zip(&reuse.members) {
                if crate::async_::evaluator_name(&prepared.context, &prepared.context.bodies[body]) != member.function {
                    return Err("positioned Plan reuse changes the ordered function set".into());
                }
            }
            let members = ModuleLease::evidence(&owner, &page, &reuse.members)?;
            settle_members(
                admissions,
                &products.report,
                &products.directory,
                &members,
                page.positioned_content(),
            )?;
            let module = selected.modules.len();
            selected.modules.push(ModuleLease {
                owner,
                file: file.clone(),
                page,
            });
            for (member, position) in positions.into_iter().enumerate() {
                selected.owners.insert(position, (module, member));
            }
        }
        Ok(selected)
    }

    /// Open only the native function rustc or the ordered publication reader currently needs.
    pub(super) fn claim(
        &mut self,
        position: usize,
        context: &BodyIrModule,
        linked: &BTreeSet<String>,
    ) -> Result<Option<FunctionSlot>, String> {
        let Some((module, member)) = self.owners.remove(&position) else {
            return Ok(None);
        };
        let lease = &self.modules[module];
        let member = lease
            .page
            .reuse
            .as_ref()
            .and_then(|reuse| reuse.members.get(member))
            .ok_or("positioned module omits a leased member")?;
        let (restored, _, _) =
            restore_positioned_member(member, &lease.page, &lease.owner, &lease.file, context, linked)?;
        if !restored.slot.keeps_placement() || !restored.frames.is_empty() || !restored.runtime.is_empty() {
            return Err("positioned module member changes its admitted native declaration inventory".into());
        }
        Ok(Some(restored.slot))
    }
}

impl ModuleLease {
    /// Retain the compact publication proof from each member's authenticated record header.
    fn evidence(
        owner: &str,
        page: &ModulePage,
        members: &[incan_mir_plan_native::PlanModuleReuseMember],
    ) -> Result<Arc<SettledMembers>, String> {
        let mut functions = Vec::with_capacity(members.len());
        let mut products = Vec::with_capacity(members.len());
        for member in members {
            let definition = page.definition(&member.function)?;
            functions.push(AdmittedFunction {
                function: definition.function,
                identity: definition.identity,
                references: Vec::new(),
                placement: None,
            });
            products.push(AdmittedProduct {
                key: definition.key,
                digest: definition.digest,
                helpers: Vec::new(),
            });
        }
        Ok(Arc::new(SettledMembers {
            note: AdmittedModule {
                module: owner.to_owned(),
                complete: true,
                functions,
                inspected: false,
            },
            products,
        }))
    }
}

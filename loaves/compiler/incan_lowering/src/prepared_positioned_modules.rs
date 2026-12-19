//! Lend the selected whole-module Plan's exact members to individual native requests.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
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
use crate::program_entries::no_emitted_frames;

/// Exact executable addresses and selected module pages that can lend their separately keyed members.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct PositionedNativeProducts {
    modules: Vec<ModuleLease>,
    owners: BTreeMap<usize, (usize, usize)>,
}

/// An authenticated positioned page and the original source placement of its executables.
#[derive(serde::Serialize, serde::Deserialize)]
struct ModuleLease {
    owner: String,
    file: String,
    digest: [u8; 32],
    #[serde(skip)]
    page: Option<ModulePage>,
}

impl PositionedNativeProducts {
    /// Whether a checked declaration already has its published module product admitted.
    pub(super) fn contains(&self, position: usize) -> bool {
        self.owners.contains_key(&position)
    }

    /// Lend every exact positioned page selected for whole-module or keyed member reuse.
    pub(super) fn selected_pages(&self) -> impl Iterator<Item = (&str, [u8; 32])> {
        self.modules
            .iter()
            .filter_map(|lease| lease.page.as_ref()?.staged_selection())
    }

    /// Lend the current authenticated page even when its complete module context could not be reused.
    pub(super) fn page(&self, owner: &str) -> Option<&ModulePage> {
        let index = self
            .modules
            .binary_search_by(|lease| lease.owner.as_str().cmp(owner))
            .ok()?;
        self.modules[index].page.as_ref()
    }

    /// Pin the selected pages, then certify their whole-module rosters wherever the complete checked context agrees.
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
            &products.checked_links,
            Some(&products.generation),
            prepared.program.overflow_checks,
        ) else {
            return Ok(Self::default());
        };
        let Some(layout) = layout.witness(&prepared.intrinsics) else {
            return Ok(Self::default());
        };
        let emitted = no_emitted_frames();
        let candidates = positioned_candidates(prepared, admissions)?;
        let frames = Arc::clone(admissions.staged(Path::new(&products.directory))?);
        let mut selected = Self::default();
        for (owner, (source, positions)) in candidates {
            let page = admitted_page(Some(&frames), &owner, Some(&products.generation));
            let Some(authority) = admissions.selection().and_then(|selection| selection.module(&owner)) else {
                continue;
            };
            if !page.matches_selection(authority) {
                continue;
            }
            let whole = authority.positioned;
            let module = selected.modules.len();
            let (_, digest) = page.staged_selection().ok_or("selected Plan page has no content pin")?;
            selected.modules.push(ModuleLease {
                owner,
                file: prepared.files[source].clone(),
                digest,
                page: Some(page),
            });
            // The keyed reader can relocate these members. Whole-module reuse requires current positions.
            if !whole {
                continue;
            }
            let lease = &selected.modules[module];
            let owner = &lease.owner;
            let page = lease
                .page
                .as_ref()
                .ok_or("selected positioned Plan page has no backing")?;
            let body_positions = positions
                .iter()
                .map(|&position| match &prepared.pending[position].declaration {
                    Some(OrdinaryRecipe::Checked(FrameAddress::Callable(body), Ok(_))) => Ok(*body),
                    _ => Err("positioned module no longer names its checked callable"),
                })
                .collect::<Result<Vec<_>, _>>()?;
            let Ok(input) = ModuleInput::resolve(
                owner,
                &lease.file,
                &body_positions,
                &prepared.context,
                &prepared.program,
                &emitted,
                &prepared.checked_witnesses,
                layout,
            ) else {
                continue;
            };
            let Some(reuse) = matching_positioned_reuse(&input, page, owner)? else {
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
            let members = ModuleLease::evidence(owner, page, &reuse.members)?;
            settle_members(
                admissions,
                &products.report,
                &products.directory,
                &members,
                page.positioned_content(),
            )?;
            for (member, position) in positions.into_iter().enumerate() {
                selected.owners.insert(position, (module, member));
            }
        }
        Ok(selected)
    }

    /// Reopen each transferred page under the same independent selection and exact content pin.
    pub(super) fn rebind(
        &mut self,
        directory: &str,
        generation: &str,
        admissions: &PlanAdmissions,
    ) -> Result<(), String> {
        let frames = admissions.staged(Path::new(directory))?;
        for held in &mut self.modules {
            let page = admitted_page(Some(frames), &held.owner, Some(generation));
            let exact = admissions
                .selection()
                .and_then(|selection| selection.module(&held.owner))
                .is_some_and(|selected| page.matches_selection(selected));
            if !exact || page.staged_selection().map(|(_, digest)| digest) != Some(held.digest) {
                return Err("selected Plan page differs from the checked recipe receipt".into());
            }
            held.page = Some(page);
        }
        Ok(())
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
        let lease = self
            .modules
            .get(module)
            .ok_or("positioned owner has no selected page")?;
        let page = lease.page.as_ref().ok_or("positioned page has no admitted backing")?;
        let member = page
            .reuse
            .as_ref()
            .and_then(|reuse| reuse.members.get(member))
            .ok_or("positioned module omits a leased member")?;
        let (restored, _, _) = restore_positioned_member(member, page, &lease.owner, &lease.file, context, linked)?;
        if !restored.slot.keeps_placement() || !restored.frames.is_empty() || !restored.runtime.is_empty() {
            return Err("positioned module member changes its admitted native declaration inventory".into());
        }
        Ok(Some(restored.slot))
    }
}

/// Group the selected checked callable addresses by owner, preserving their source and declaration order.
fn positioned_candidates(
    prepared: &PreparedOrdinaryFrames,
    admissions: &PlanAdmissions,
) -> Result<BTreeMap<String, (usize, Vec<usize>)>, String> {
    let mut candidates = BTreeMap::<_, (usize, Vec<usize>)>::new();
    for (position, pending) in prepared.pending.iter().enumerate() {
        let Some(OrdinaryRecipe::Checked(FrameAddress::Callable(body), Ok(_))) = pending.declaration.as_ref() else {
            continue;
        };
        let Some(selection) = admissions.selection() else {
            break;
        };
        let owner = body_module_identity(&prepared.context.bodies[*body])?;
        if selection.module(&owner).is_some() {
            candidates
                .entry(owner)
                .or_insert_with(|| (pending.source, Vec::new()))
                .1
                .push(position);
        }
    }
    Ok(candidates)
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

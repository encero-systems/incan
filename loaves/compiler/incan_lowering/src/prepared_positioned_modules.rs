//! Read a unit's selected module pages: whole modules rustc can claim members of, and single members that still match.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use incan_mir_plan_native::{AdmittedFunction, AdmittedModule, FunctionSlot};

use super::staged_products::NativeProduct;
use super::{FrameAddress, OrdinaryDeclarationTables, OrdinaryRecipe, PreparedOrdinaryFrames};
use crate::classes::body_module_identity;
use crate::plan_modules::{
    AdmittedProduct, ModulePage, PlanAdmissions, PlanModuleSelection, SettledMembers, admitted_page, report_admitted,
    settle_members,
};
use crate::program_entries::modules::{ModuleContext, ModuleInput, matching_positioned_reuse, restore_whole_member};
use crate::program_entries::no_emitted_frames;

/// The module pages publication selected for this unit, and what their members gave it.
#[derive(Default)]
pub(super) struct SelectedPages {
    admissions: PlanAdmissions,
    /// Each page the unit asked for, opened once. A module without a current page has none.
    pages: BTreeMap<String, Option<Arc<ModulePage>>>,
    /// The members that the unit read one by one, by module and by the position of the body each lowers.
    restored: BTreeMap<String, BTreeMap<usize, (AdmittedFunction, AdmittedProduct)>>,
    /// The modules of which the unit reported a product or a refusal of its own.
    reported: BTreeSet<String>,
}

/// A module page that the unit admitted whole, and where the unit's source places its members.
pub(super) struct ModuleLease {
    owner: String,
    file: String,
    digest: [u8; 32],
    page: Option<Arc<ModulePage>>,
}

impl SelectedPages {
    /// Read modules under the selection that Oven staged for this unit.
    pub(super) fn new(selection: Option<PlanModuleSelection>) -> Self {
        Self {
            admissions: PlanAdmissions::with_selection(selection),
            ..Self::default()
        }
    }

    /// Open one module's selected page the first time the unit asks for it.
    pub(super) fn open(
        &mut self,
        owner: &str,
        directory: &str,
        generation: &str,
    ) -> Result<Option<&Arc<ModulePage>>, String> {
        let Some(selected) = self
            .admissions
            .selection()
            .and_then(|selection| selection.module(owner))
        else {
            return Ok(None);
        };
        if !self.pages.contains_key(owner) {
            let frames = self.admissions.staged(Path::new(directory))?;
            let page = admitted_page(Some(frames), owner, Some(generation));
            let page = page.matches_selection(selected).then(|| Arc::new(page));
            self.pages.insert(owner.to_owned(), page);
        }
        Ok(self.pages.get(owner).and_then(Option::as_ref))
    }

    /// Note that the unit reported a product or a refusal of its own for a module.
    pub(super) fn report(&mut self, owner: &str) {
        if !self.reported.contains(owner) {
            self.reported.insert(owner.to_owned());
        }
    }

    /// Keep the evidence that admits one member of a module's page.
    pub(super) fn restored(&mut self, owner: String, position: usize, evidence: (AdmittedFunction, AdmittedProduct)) {
        self.restored.entry(owner).or_default().insert(position, evidence);
    }

    /// Name every selected page the unit read, for its transfer to a worker.
    pub(super) fn selected(&self) -> Vec<(String, [u8; 32])> {
        let pages = self.pages.values().flatten();
        pages
            .filter_map(|page| page.staged_selection())
            .map(|(name, digest)| (name.to_owned(), digest))
            .collect()
    }

    /// Note each module of which the unit read single members, then give up the unit's admissions.
    pub(super) fn into_admissions(mut self, report: &str) -> Result<PlanAdmissions, String> {
        for (owner, members) in std::mem::take(&mut self.restored) {
            let page = self
                .pages
                .get(&owner)
                .and_then(Option::as_ref)
                .ok_or("restored member lost its selected Plan page")?;
            let (functions, evidence) = members.into_values().unzip();
            report_admitted(
                &mut self.admissions,
                Some(report),
                &owner,
                functions,
                evidence,
                page.events.len(),
                page.inspect_placement,
                Some(report),
                page.positioned_content(),
            )?;
        }
        Ok(self.admissions)
    }
}

impl PreparedOrdinaryFrames {
    /// Admit each selected module whole when its complete checked context still agrees with its page, and address the
    /// frames that wait for a product by their members. A module of which this unit reported a product of its own
    /// keeps its members apart, because publication accepts one product for each function.
    pub(super) fn admit_modules(&mut self, tables: &OrdinaryDeclarationTables) -> Result<(), String> {
        let Some(mut products) = self.products.take() else {
            return Ok(());
        };
        let admitted = self.admit_selected_modules(tables, &mut products);
        self.products = Some(products);
        for (position, member) in admitted? {
            self.pending[position].product.get_or_insert(member);
        }
        Ok(())
    }

    /// Certify each selected module against the unit's declarations, and return its members by native position.
    fn admit_selected_modules(
        &mut self,
        tables: &OrdinaryDeclarationTables,
        products: &mut super::products::OrdinaryProducts,
    ) -> Result<Vec<(usize, NativeProduct)>, String> {
        let mut admitted = Vec::new();
        let candidates = self.positioned_candidates(&products.pages.admissions)?;
        if candidates.is_empty() {
            return Ok(admitted);
        }
        let source_enums = usize::try_from(tables.source_enums).map_err(|why| why.to_string())?;
        let enums = tables
            .enums
            .get(..source_enums)
            .ok_or("positioned module source enum prefix is unavailable")?;
        let Some(mut layout) = ModuleContext::from_declarations(
            &tables.models,
            enums,
            &self.context,
            products.authority().0,
            &products.checked_links,
            Some(products.generation()),
            self.program.overflow_checks,
        ) else {
            return Ok(admitted);
        };
        let Some(layout) = layout.witness(&self.intrinsics) else {
            return Ok(admitted);
        };
        let emitted = no_emitted_frames();
        let (directory, generation) = (products.directory().to_owned(), products.generation().to_owned());
        for (owner, (source, positions)) in candidates {
            // A page whose members can move is read member by member.
            let whole = products
                .pages
                .admissions
                .selection()
                .and_then(|selection| selection.module(&owner))
                .is_some_and(|selected| selected.positioned);
            let reported = products.pages.reported.contains(&owner);
            let Some(page) = products.pages.open(&owner, &directory, &generation)?.cloned() else {
                continue;
            };
            if !whole || reported {
                continue;
            }
            let body_positions = positions
                .iter()
                .map(|&position| match &self.pending[position].declaration {
                    OrdinaryRecipe::Checked(FrameAddress::Callable(body)) => Ok(*body),
                    _ => Err("positioned module no longer names its checked callable"),
                })
                .collect::<Result<Vec<_>, _>>()?;
            let file = &self.files[source];
            let Ok(input) = ModuleInput::resolve(
                &owner,
                file,
                &body_positions,
                &self.context,
                &self.program,
                &emitted,
                &self.checked_witnesses,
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
                if crate::async_::evaluator_name(&self.context, &self.context.bodies[body]) != member.function {
                    return Err("positioned Plan reuse changes the ordered function set".into());
                }
            }
            let members = ModuleLease::evidence(&owner, &page, &reuse.members)?;
            let content = page.positioned_content();
            let lease = ModuleLease {
                owner: owner.clone(),
                file: file.clone(),
                digest: page
                    .staged_selection()
                    .ok_or("selected Plan page has no content pin")?
                    .1,
                page: Some(Arc::clone(&page)),
            };
            settle_members(
                &mut products.pages.admissions,
                &products.report,
                &directory,
                &members,
                content,
            )?;
            products.pages.restored.remove(&owner);
            let module = self.modules.len();
            self.modules.push(lease);
            admitted.extend(
                positions
                    .into_iter()
                    .enumerate()
                    .map(|(member, position)| (position, NativeProduct::Positioned { module, member })),
            );
        }
        Ok(admitted)
    }

    /// Group the selected checked callables by module, in their native order.
    fn positioned_candidates(
        &self,
        admissions: &PlanAdmissions,
    ) -> Result<BTreeMap<String, (usize, Vec<usize>)>, String> {
        let mut candidates = BTreeMap::<_, (usize, Vec<usize>)>::new();
        let Some(selection) = admissions.selection() else {
            return Ok(candidates);
        };
        for (position, pending) in self.pending.iter().enumerate() {
            let OrdinaryRecipe::Checked(FrameAddress::Callable(body)) = &pending.declaration else {
                continue;
            };
            let owner = body_module_identity(&self.context.bodies[*body])?;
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
}

impl ModuleLease {
    /// Capture only the selected module's identity and placement metadata, leaving its shared page unopened.
    pub(crate) fn capture_receipt(&self) -> internal_models::NativeModuleLease {
        // The live shared page cache is reopened under the independently verified module selection.
        let Self {
            owner,
            file,
            digest,
            page: _,
        } = self;
        internal_models::NativeModuleLease {
            owner: owner.clone(),
            file: file.clone(),
            digest: digest.to_vec(),
        }
    }

    /// Restore a selected lease without a page owner; reopening must verify the independently accepted selection.
    pub(crate) fn restore_receipt(value: internal_models::NativeModuleLease) -> Result<Self, String> {
        Ok(Self {
            owner: value.owner,
            file: value.file,
            digest: value
                .digest
                .try_into()
                .map_err(|_| "native module lease digest must have 32 bytes; rebuild the native request")?,
            page: None,
        })
    }

    /// Reopen the page in a worker, under the same selection and the same content.
    pub(super) fn reopen(
        &mut self,
        directory: &Path,
        generation: &str,
        admissions: &PlanAdmissions,
    ) -> Result<(), String> {
        let page = admitted_page(Some(admissions.staged(directory)?), &self.owner, Some(generation));
        let exact = admissions
            .selection()
            .and_then(|selection| selection.module(&self.owner))
            .is_some_and(|selected| page.matches_selection(selected));
        if !exact || page.staged_selection().map(|(_, digest)| digest) != Some(self.digest) {
            return Err("selected Plan page differs from the one the unit admitted".into());
        }
        self.page = Some(Arc::new(page));
        Ok(())
    }

    /// Read one member's native function from the page.
    pub(super) fn member(&self, member: usize) -> Result<FunctionSlot, String> {
        let page = self.page.as_ref().ok_or("positioned page has no admitted backing")?;
        let member = page
            .reuse
            .as_ref()
            .and_then(|reuse| reuse.members.get(member))
            .ok_or("positioned module omits a leased member")?;
        restore_whole_member(member, page, &self.owner, &self.file)
    }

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

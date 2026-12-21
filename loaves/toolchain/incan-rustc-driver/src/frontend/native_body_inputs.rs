//! Select the exact checked sources that already prepared a native declaration roster.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::typechecker::executable_frames::nominal_planning::{decode_nominal_frames, encode_nominal_frames};
use incan_lowering::RecordedLayouts;
use internal_models_native::namespace_layout_records::PlanFrameWitness;
use serde::{Deserialize, Serialize};

use super::super::{checked_unit_spool::CheckedUnitSpool, namespace_lease::NamespaceLeases};
use super::{PlanDependencies, PlanDependencyReceipt};
use crate::frontend::native_checked_ranges::CheckedRanges;
use crate::frontend::native_loaf_receipt::NativeLoafReceipt;

/// The checking process lends these declarations and immutable addresses without reopening their checked bodies.
pub(super) struct PreparedBodyInputs {
    pub(super) layouts: Arc<RecordedLayouts>,
    pub(super) loaves: Arc<LoafIndex>,
    pub(super) namespace: Option<NamespaceLeases>,
    pub(super) published: BTreeMap<String, Arc<NativeLoafReceipt>>,
    pub(super) spool: Option<CheckedUnitSpool>,
    pub(super) dependencies: Option<Arc<PlanDependencies>>,
}

/// The worker opens only the archived roles and exact exchanged ranges the producer selected.
#[derive(Serialize, Deserialize)]
pub(super) struct NativeBodyInputReceipt {
    layouts: Vec<u8>,
    authored: BTreeMap<String, Vec<u8>>,
    namespace: Option<NamespaceLeases>,
    /// Positioned rosters the producer already read from the leased companions, by module.
    frames: Vec<u8>,
    published: BTreeMap<String, PublishedInput>,
    spool: Option<CheckedUnitSpool>,
    dependencies: Option<PlanDependencyReceipt>,
}

#[derive(Serialize, Deserialize)]
struct PublishedInput {
    encoded: Vec<u8>,
    nominals: Vec<u8>,
}

impl PreparedBodyInputs {
    /// Transfer the exact admitted input handles after native placement has selected a governed process.
    pub(super) fn stage(mut self, staging: &Path) -> Result<NativeBodyInputReceipt, Box<dyn std::error::Error>> {
        let mut ranges = CheckedRanges::default();
        // Only a leased companion is selected again in the worker, so only its already read roster travels.
        let mut frames = BTreeMap::new();
        if let Some(namespace) = &mut self.namespace {
            namespace.stage(staging, &mut ranges)?;
            frames.extend(self.layouts.opened_plan_frames());
        }
        let frames = postcard::to_allocvec(&frames)?;
        let mut published = BTreeMap::new();
        let dependencies = self
            .dependencies
            .map(|dependencies| {
                let owners: std::collections::BTreeSet<_> =
                    self.published.values().flat_map(|receipt| receipt.packages()).collect();
                dependencies.receipt(owners.into_iter())
            })
            .transpose()?;
        for (owner, selected) in self.published {
            selected.stage(&self.loaves, &mut ranges)?;
            let facts = self
                .layouts
                .native_dependency_nominals(&owner)
                .ok_or("prepared Loaf body has no checked nominal tape")?;
            let nominals = encode_nominal_frames(facts)
                .map_err(|why| format!("encode checked Loaf layout facts for {owner}: {why}"))?;
            published.insert(
                owner,
                PublishedInput {
                    encoded: postcard::to_allocvec(selected.as_ref())?,
                    nominals,
                },
            );
        }
        ranges.write(staging)?;
        let authored = self
            .layouts
            .native_authored_nominals()
            .map(|(owner, facts)| {
                encode_nominal_frames(facts)
                    .map(|encoded| (owner.to_owned(), encoded))
                    .map_err(|why| format!("encode checked authored layout facts for {owner}: {why}"))
            })
            .collect::<Result<_, _>>()?;
        Ok(NativeBodyInputReceipt {
            layouts: self.layouts.native_layout_witnesses()?,
            authored,
            namespace: self.namespace,
            frames,
            published,
            spool: self.spool,
            dependencies,
        })
    }
}

impl NativeBodyInputReceipt {
    /// Bind the native recipes to their checked authority and leave resolving and lowering to body demand.
    pub(super) fn bind(
        self,
        staging: &Path,
        ranges: &Path,
    ) -> Result<Arc<RecordedLayouts>, Box<dyn std::error::Error>> {
        let mut layouts = RecordedLayouts::from_native_layout_witnesses(&self.layouts)?;
        if let Some(dependencies) = self.dependencies {
            layouts.select_dependencies(Arc::new(dependencies));
        }
        for (owner, facts) in self.authored {
            layouts.install_authored_nominals(&owner, decode_nominal_frames(&facts)?)?;
        }
        if let Some(namespace) = self.namespace {
            namespace.install_prepared(staging, ranges, &mut layouts)?;
            let frames: BTreeMap<String, Vec<PlanFrameWitness>> = postcard::from_bytes(&self.frames)?;
            for (module, frames) in frames {
                layouts.adopt_opened_plan_frames(&module, frames)?;
            }
        }
        let segments = ranges.join("segments");
        for (owner, selected) in self.published {
            let receipt: NativeLoafReceipt = postcard::from_bytes(&selected.encoded)?;
            let nominals = decode_nominal_frames(&selected.nominals)?;
            receipt.install_prepared(&owner, nominals, &segments, &mut layouts)?;
        }
        if let Some(spool) = self.spool {
            spool.install(staging, &mut layouts)?;
        }
        Ok(Arc::new(layouts))
    }
}

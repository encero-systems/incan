//! Issue declarations and closed instances selected by retained checked calls.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use incan_mir_plan_native::StaticCell;
use incan_semantics_core::body_ir::BodyIrModule;

use crate::native_type_identity::ConstructorIndex;

use super::{FrameAddress, OrdinaryRecipe, PendingFrame, PreparedOrdinaryFrames, SourcePositions};
use crate::classes::body_module_identity;
use crate::frame_instances::ExternalBatch;

impl PreparedOrdinaryFrames {
    /// Follow checked calls in owning frame order and admit each reached callable application once. The lazy bodies a
    /// native comparison bridge forwards to come first: the bridge is their caller, and no checked call selects them.
    #[allow(clippy::too_many_arguments)] // Publish into the same provisional frame and linkage inventories.
    pub(super) fn declare_required_callables(
        &mut self,
        bridges: &[usize],
        owners: &[String],
        locations: &[SourcePositions<'_>],
        sources: &[String],
        templates: (&BodyIrModule, &ConstructorIndex),
        externals: &mut ExternalBatch<'_>,
        positions: &mut BTreeMap<Arc<str>, usize>,
        pending: &mut Vec<PendingFrame>,
        cells: &mut Vec<StaticCell>,
    ) -> Result<(), String> {
        let provenance: BTreeMap<_, _> = owners.iter().map(String::as_str).zip(0..).collect();
        let mut issued = BTreeSet::new();
        for &position in bridges {
            if issued.insert(position) {
                let source = self.callable_source(position, &provenance)?;
                self.declare_guarded_method(position, source, locations, externals, positions, pending)?;
            }
        }
        let mut scanned = 0;
        while let Some(owner) = pending.get_mut(scanned) {
            let requested = match owner.declaration.as_mut() {
                Some(OrdinaryRecipe::Checked(_, Ok(declaration))) => declaration.take_required_callables(),
                Some(OrdinaryRecipe::Instance(instance)) => instance.declaration.take_required_callables(),
                _ => Vec::new(),
            };
            for request in requested {
                let position = request.position;
                let source = self.callable_source(position, &provenance)?;
                if !request.arguments.is_empty() {
                    self.declare_instance(
                        position,
                        request.arguments,
                        request.owned_callable_slots,
                        request.callable_defaults,
                        source,
                        locations[source].shared(),
                        &sources[source],
                        templates,
                        externals,
                        positions,
                        pending,
                        cells,
                    )?;
                    continue;
                }
                if issued.insert(position) {
                    self.declare_guarded_method(position, source, locations, externals, positions, pending)?;
                }
            }
            scanned += 1;
        }
        Ok(())
    }

    /// The unit source that owns a selected callable's checked body.
    fn callable_source(&self, position: usize, provenance: &BTreeMap<&str, usize>) -> Result<usize, String> {
        let body = self
            .context
            .bodies
            .get(position)
            .ok_or("checked call lost its selected callable body")?;
        let owner = body_module_identity(body)?;
        provenance
            .get(owner.as_str())
            .copied()
            .ok_or_else(|| "checked callable has no retained source provenance".into())
    }

    /// Admit one nongeneric lazy method frame, unless a frame of its native name is already admitted.
    fn declare_guarded_method(
        &mut self,
        position: usize,
        source: usize,
        locations: &[SourcePositions<'_>],
        externals: &mut ExternalBatch<'_>,
        positions: &mut BTreeMap<Arc<str>, usize>,
        pending: &mut Vec<PendingFrame>,
    ) -> Result<(), String> {
        let address = FrameAddress::Callable(position);
        let selected = self.frame(address, source)?;
        let mut declaration = selected
            .declare(locations[source].shared(), &self.intrinsics)
            .map_err(String::from)?;
        if positions.contains_key(declaration.native_owner()) {
            self.instances.admit_guarded_method(position);
            return Ok(());
        }
        let mut calls = declaration.prologue_externals(&self.context, selected.file);
        calls.extend(selected.declare_selected_inputs(&self.intrinsics, address.role(), &mut declaration)?);
        let runtime_inputs = self.runtime_inputs(&calls);
        externals.merge(calls)?;
        let name = Arc::from(declaration.native_owner());
        let helpers = declaration.take_lifted_declarations();
        let method = pending.len();
        PendingFrame {
            name,
            source,
            runtime_inputs,
            declaration: Some(OrdinaryRecipe::Checked(address, Ok(declaration))),
        }
        .admit(positions, pending)?;
        self.lifted.declare(method, source, helpers, positions, pending)?;
        self.instances.admit_guarded_method(position);
        Ok(())
    }
}

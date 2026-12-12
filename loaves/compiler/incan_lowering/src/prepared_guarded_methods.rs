//! Issue checked declarations for lazy methods selected by retained call sites.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use incan_mir_plan_native::ExternalFunction;
use incan_semantics_core::body_ir::BodyIrModule;

use crate::native_type_identity::ConstructorIndex;

use super::{FrameAddress, OrdinaryRecipe, PendingFrame, PreparedOrdinaryFrames, SourcePositions};
use crate::classes::body_module_identity;
use crate::frame_instances::merge_externals;

impl PreparedOrdinaryFrames {
    /// Follow ordinary and guarded call declarations in owning frame order, issuing each method instance once.
    #[allow(clippy::too_many_arguments)] // Publish into the same provisional frame and linkage inventories.
    pub(super) fn declare_required_methods(
        &mut self,
        owners: &[String],
        locations: &[SourcePositions<'_>],
        sources: &[String],
        templates: (&BodyIrModule, &ConstructorIndex),
        externals: &mut Vec<ExternalFunction>,
        positions: &mut BTreeMap<Arc<str>, usize>,
        pending: &mut Vec<PendingFrame>,
    ) -> Result<(), String> {
        let provenance: BTreeMap<_, _> = owners.iter().map(String::as_str).zip(0..).collect();
        let mut scanned = 0;
        let mut issued = BTreeSet::new();
        while let Some(owner) = pending.get_mut(scanned) {
            let requested = match owner.declaration.as_mut() {
                Some(OrdinaryRecipe::Checked(_, Ok(declaration))) => declaration.take_required_methods(),
                Some(OrdinaryRecipe::Instance(instance)) => instance.declaration.take_required_methods(),
                _ => Vec::new(),
            };
            for request in requested {
                let position = request.position;
                let body = self
                    .context
                    .bodies
                    .get(position)
                    .ok_or("checked call lost its selected method body")?;
                let owner = body_module_identity(body)?;
                let &source = provenance
                    .get(owner.as_str())
                    .ok_or("checked method has no retained source provenance")?;
                if !request.arguments.is_empty() {
                    self.declare_instance(
                        position,
                        request.arguments,
                        request.owned_callable_slots,
                        source,
                        locations[source].shared(),
                        &sources[source],
                        templates,
                        externals,
                        positions,
                        pending,
                    )?;
                    continue;
                }
                if !issued.insert(position) {
                    continue;
                }
                let address = FrameAddress::Callable(position);
                let selected = self.frame(address, source)?;
                let mut declaration = selected
                    .declare(locations[source].shared(), &self.intrinsics)
                    .map_err(String::from)?;
                if positions.contains_key(declaration.native_owner()) {
                    self.instances.admit_guarded_method(position);
                    continue;
                }
                let mut calls = declaration.prologue_externals(&self.context, selected.file);
                calls.extend(selected.declare_selected_inputs(&self.intrinsics, address.role(), &mut declaration)?);
                let runtime_inputs = self.runtime_inputs(&calls);
                merge_externals(externals, calls)?;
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
            }
            scanned += 1;
        }
        Ok(())
    }
}

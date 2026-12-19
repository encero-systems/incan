//! Transfer a checked frame and its lifted products to separately requesting native owners.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::{OrdinaryRecipe, PendingFrame};
use crate::closure_evaluator::LiftedDeclaration;
use crate::function_frames::LoweredFrame;

/// Helpers keep their declaration positions while one checked scope supplies every product in the group.
#[derive(Default)]
pub(super) struct LiftedProducts {
    groups: BTreeMap<usize, BTreeMap<Arc<str>, usize>>,
    available: BTreeMap<usize, LoweredFrame>,
}

impl LiftedProducts {
    /// Index the existing positions after transfer. The producer's declaration order is already settled.
    pub(super) fn restore_positions(&mut self, pending: &[PendingFrame]) -> Result<(), String> {
        for (position, slot) in pending.iter().enumerate() {
            let Some(OrdinaryRecipe::Lifted { owner, .. }) = &slot.declaration else {
                continue;
            };
            if *owner >= position
                || self
                    .groups
                    .entry(*owner)
                    .or_default()
                    .insert(Arc::clone(&slot.name), position)
                    .is_some()
            {
                return Err("invalid lifted recipe positions in checked receipt".into());
            }
        }
        Ok(())
    }

    /// A handoff takes place before any executable owner or derived product has been requested.
    pub(super) fn is_unopened(&self) -> bool {
        self.available.is_empty()
    }

    /// Reserve each named helper immediately after its checked root, without opening their shared executable.
    pub(super) fn declare(
        &mut self,
        owner: usize,
        source: usize,
        helpers: Vec<LiftedDeclaration>,
        positions: &mut BTreeMap<Arc<str>, usize>,
        pending: &mut Vec<PendingFrame>,
    ) -> Result<(), String> {
        if helpers.is_empty() {
            return Ok(());
        }
        let helper_start = pending.len();
        if let Some(table) = pending
            .get_mut(owner)
            .ok_or("native helpers have no declared owner")?
            .declaration
            .as_mut()
            .and_then(OrdinaryRecipe::recipe_frame_mut)
            .and_then(|frame| frame.operation_table.as_mut())
        {
            crate::operation_recipes::offset_helpers(table, helper_start);
        }
        let group = self.groups.entry(owner).or_default();
        for mut declaration in helpers {
            if let Some(scope) = declaration.scoped_operations_mut()? {
                crate::operation_recipes::offset_helpers(scope, helper_start);
            }
            let name: Arc<str> = Arc::from(declaration.signature().name);
            group.insert(Arc::clone(&name), pending.len());
            PendingFrame {
                name,
                source,
                runtime_inputs: Vec::new(),
                declaration: Some(OrdinaryRecipe::Lifted {
                    owner,
                    declaration: Arc::new(declaration),
                }),
            }
            .admit(positions, pending)?;
        }
        Ok(())
    }

    /// Move the requested native product out of the group once its checked scope has finished lowering.
    pub(super) fn take(&mut self, position: usize) -> Option<LoweredFrame> {
        self.available.remove(&position)
    }

    /// Keep only the sibling products that another declared native owner can still claim.
    pub(super) fn partition(
        &mut self,
        owner: usize,
        position: usize,
        mut parent: LoweredFrame,
    ) -> Result<LoweredFrame, String> {
        let Some(mut group) = self.groups.remove(&owner) else {
            return Ok(parent);
        };
        let mut positions = Vec::with_capacity(parent.3.len());
        for helper in &parent.3 {
            let Some(slot) = group.remove(helper.name.as_str()) else {
                return Err(format!(
                    "checked body produced an undeclared helper {} at {}:{}:{}",
                    helper.name, helper.span.file, helper.span.line, helper.span.column,
                ));
            };
            positions.push(slot);
        }
        if let Some((name, _)) = group.first_key_value() {
            return Err(format!("checked body did not produce its declared helper {name}"));
        }
        for (slot, helper) in positions.into_iter().zip(parent.3.drain(..)) {
            self.available
                .insert(slot, (helper, Vec::new(), Vec::new(), Vec::new()));
        }
        if position == owner {
            return Ok(parent);
        }
        let current = self
            .take(position)
            .ok_or("checked helper has no selected native product")?;
        self.available.insert(owner, parent);
        Ok(current)
    }
}

//! Place typed operation roots before the prepared frame control segment.

use std::io::{Read, Write};

use incan_mir_plan_native::ExternalFunction;
use incan_mir_plan_native::nominal::preserving_remap;
use incan_mir_plan_native::operation_recipe::{
    BorrowedOperationFrame, MAX_OPERATION_RECIPE_BYTES, OperationFrameOrigin, OperationFrameSelector,
    OperationRecipeReader, write_operation_recipe_roots,
};

use super::{FrameAddress, OrdinaryRecipe, PendingFrame, PreparedOrdinaryFrames};
use crate::closure_evaluator::LiftedDeclaration;

const SECTION: &[u8; 8] = b"INCOPR13";

/// Keep each staged root in its own owned backing so Plan admission can take it without a copy.
pub struct NativeRecipeExtent {
    roots: Vec<Vec<u8>>,
    pub(super) control: Vec<u8>,
}

impl NativeRecipeExtent {
    /// Read bounded sections once. The request owner authenticates the containing extent before opening them.
    pub fn read(mut reader: impl Read) -> Result<Self, String> {
        let mut section = [0; SECTION.len()];
        reader.read_exact(&mut section).map_err(|why| why.to_string())?;
        if &section != SECTION {
            return Err("unsupported checked operation receipt section".into());
        }
        let mut roots = Vec::new();
        loop {
            let mut size = [0; 4];
            reader.read_exact(&mut size).map_err(|why| why.to_string())?;
            let size = u32::from_be_bytes(size);
            if size == 0 {
                break;
            }
            if size > MAX_OPERATION_RECIPE_BYTES {
                return Err("checked operation receipt root exceeds the Plan byte limit".into());
            }
            let size = usize::try_from(size).map_err(|_| "checked operation root size exceeds host limits")?;
            let mut root = vec![0; size];
            reader.read_exact(&mut root).map_err(|why| why.to_string())?;
            roots.push(root);
        }
        let mut control = Vec::new();
        reader.read_to_end(&mut control).map_err(|why| why.to_string())?;
        Ok(Self { roots, control })
    }

    /// Attach each admitted table to the exact pending owner, before the driver can expose any body.
    pub(super) fn attach(self, pending: &mut [PendingFrame], externals: &[ExternalFunction]) -> Result<(), String> {
        let mut reader = OperationRecipeReader::default();
        let mut placement = preserving_remap();
        for root in self.roots {
            reader.read(root, &mut placement, externals, |frame| {
                let position = frame.selector.pending;
                let slot = pending
                    .get(position)
                    .ok_or("checked operation receipt names an absent owner")?;
                if slot.operation_selector(position) != Some(frame.selector) {
                    return Err("checked operation receipt disagrees with its pending owner or source role".into());
                }
                let owner = match frame.selector.origin {
                    OperationFrameOrigin::Evaluator(owner) => owner,
                    _ => position,
                };
                slot.verify_recipe_helpers(owner, &frame.table, pending)?;
                let recipe = pending[position]
                    .declaration
                    .as_mut()
                    .ok_or("checked operation receipt has no checked declaration for its owner")?;
                if let OrdinaryRecipe::Lifted { declaration, .. } = recipe {
                    let Some(LiftedDeclaration::Evaluator(evaluator)) = std::sync::Arc::get_mut(declaration) else {
                        return Err("checked evaluator scope has no unique declaration owner".into());
                    };
                    evaluator.restore_scope(frame.table)?;
                } else {
                    recipe
                        .recipe_frame_mut()
                        .ok_or("checked operation receipt lost its frame declaration")?
                        .attach_operations(frame.table)?;
                }
                Ok(())
            })?;
        }
        reader.finish()
    }
}

impl PreparedOrdinaryFrames {
    /// Share the actual placed helper declarations with one executing checked owner.
    pub(super) fn borrow_operation_helpers(
        &self,
        owner: usize,
        frame: &mut crate::function_frames::FrameDeclaration,
    ) -> Result<(), String> {
        let Some(table) = &frame.operation_table else {
            return Ok(());
        };
        self.lend_operation_helpers(owner, table, &mut frame.operation_helpers)
    }

    /// Lend the helper declarations reached by this table and the checked evaluators it invokes.
    fn lend_operation_helpers(
        &self,
        owner: usize,
        table: &incan_mir_plan_native::operation_recipe::FrameOperationTable,
        borrowed: &mut std::collections::BTreeMap<usize, std::sync::Arc<LiftedDeclaration>>,
    ) -> Result<(), String> {
        use incan_mir_plan_native::operation_recipe::OperationEffect;
        for effect in &table.effects {
            let OperationEffect::Helper { position, .. } = effect else {
                continue;
            };
            if borrowed.contains_key(position) {
                continue;
            }
            let Some(OrdinaryRecipe::Lifted {
                owner: expected,
                declaration,
            }) = self.pending.get(*position).and_then(|slot| slot.declaration.as_ref())
            else {
                return Err("closed operation helper has no placed declaration".into());
            };
            if *expected != owner {
                return Err("closed operation helper belongs to another frame".into());
            }
            borrowed.insert(*position, std::sync::Arc::clone(declaration));
            if let LiftedDeclaration::Evaluator(evaluator) = declaration.as_ref()
                && let Some(scope) = &evaluator.operations
            {
                self.lend_operation_helpers(owner, scope, borrowed)?;
            }
        }
        Ok(())
    }

    /// Write pending tables in their existing declaration order without reopening any checked executable.
    pub(super) fn write_operation_roots<'index>(
        &self,
        mut writer: impl Write,
        externals: &[ExternalFunction],
        external_positions: impl Fn(&str) -> &'index [usize],
    ) -> Result<(), String> {
        writer.write_all(SECTION).map_err(|why| why.to_string())?;
        let frames = self.pending.iter().enumerate().filter_map(|(position, slot)| {
            let selector = slot.operation_selector(position)?;
            let recipe = slot.declaration.as_ref()?;
            let table = if let Some(evaluator) = recipe.evaluator() {
                evaluator.operations.as_deref()?
            } else {
                recipe.recipe_frame()?.operation_table.as_ref()?
            };
            Some(BorrowedOperationFrame { selector, table })
        });
        write_operation_recipe_roots(
            frames,
            &mut preserving_remap(),
            externals,
            external_positions,
            |bytes| {
                let length = u32::try_from(bytes.len()).map_err(|_| "checked operation root exceeds its extent")?;
                writer.write_all(&length.to_be_bytes()).map_err(|why| why.to_string())?;
                writer.write_all(&bytes).map_err(|why| why.to_string())
            },
        )?;
        writer.write_all(&0_u32.to_be_bytes()).map_err(|why| why.to_string())
    }
}

impl PendingFrame {
    /// Match the transferred table against the same source and role that select the executable frame.
    fn operation_selector(&self, pending: usize) -> Option<OperationFrameSelector> {
        let origin = match self.declaration.as_ref()? {
            OrdinaryRecipe::Checked(FrameAddress::Callable(position), Ok(_)) => {
                OperationFrameOrigin::Callable(*position)
            }
            OrdinaryRecipe::Checked(FrameAddress::StaticInitializer(position), Ok(_)) => {
                OperationFrameOrigin::StaticInitializer(*position)
            }
            OrdinaryRecipe::Checked(FrameAddress::ModuleOriginal(position), Ok(_)) => {
                OperationFrameOrigin::DecoratedOriginal(*position)
            }
            OrdinaryRecipe::Instance(instance) => instance.operation_origin(),
            OrdinaryRecipe::Lifted { owner, declaration } if matches!(declaration.as_ref(), LiftedDeclaration::Evaluator(evaluator) if evaluator.scope_issued) => {
                OperationFrameOrigin::Evaluator(*owner)
            }
            _ => return None,
        };
        Some(OperationFrameSelector {
            pending,
            source: self.source,
            origin,
        })
    }

    /// A recipe can refer only to helpers placed by this checked owner.
    fn verify_recipe_helpers(
        &self,
        owner: usize,
        table: &incan_mir_plan_native::operation_recipe::FrameOperationTable,
        pending: &[PendingFrame],
    ) -> Result<(), String> {
        use incan_mir_plan_native::operation_recipe::OperationEffect;
        for effect in &table.effects {
            if let OperationEffect::Helper { position, .. } = effect
                && !matches!(
                    pending.get(*position).and_then(|slot| slot.declaration.as_ref()),
                    Some(OrdinaryRecipe::Lifted { owner: expected, .. }) if *expected == owner
                )
            {
                return Err("checked operation receipt names a helper of another frame".into());
            }
        }
        Ok(())
    }
}

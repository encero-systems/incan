//! Place typed operation roots before the prepared frame control segment.

use std::io::{Read, Write};

use incan_mir_plan_native::ExternalFunction;
use incan_mir_plan_native::nominal::preserving_remap;
use incan_mir_plan_native::operation_recipe::{
    BorrowedOperationFrame, MAX_OPERATION_RECIPE_BYTES, OperationFrameOrigin, OperationFrameSelector,
    decode_operation_recipe_root, encode_operation_recipe_root,
};

use super::{FrameAddress, OrdinaryRecipe, PendingFrame, PreparedOrdinaryFrames};

const SECTION: &[u8; 8] = b"INCOPR01";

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
        let mut previous = None;
        let mut placement = preserving_remap();
        for root in self.roots {
            for frame in decode_operation_recipe_root(root, &mut placement, externals)? {
                let position = frame.selector.pending;
                if previous.is_some_and(|earlier| earlier >= position) {
                    return Err("checked operation receipt repeats or reorders a pending owner".into());
                }
                previous = Some(position);
                let slot = pending
                    .get(position)
                    .ok_or("checked operation receipt names an absent owner")?;
                if slot.operation_selector(position) != Some(frame.selector) {
                    return Err("checked operation receipt disagrees with its pending owner or source role".into());
                }
                slot.verify_recipe_helpers(position, &frame.table, pending)?;
                let declaration = pending[position]
                    .declaration
                    .as_mut()
                    .and_then(OrdinaryRecipe::recipe_frame_mut)
                    .ok_or("checked operation receipt has no checked declaration for its owner")?;
                declaration.operation_table = Some(frame.table);
            }
        }
        Ok(())
    }
}

impl PreparedOrdinaryFrames {
    /// Share the actual placed helper declarations with one executing checked owner.
    pub(super) fn borrow_operation_helpers(
        &self,
        owner: usize,
        frame: &mut crate::function_frames::FrameDeclaration,
    ) -> Result<(), String> {
        use incan_mir_plan_native::operation_recipe::OperationEffect;
        let Some(table) = &frame.operation_table else {
            return Ok(());
        };
        for effect in &table.effects {
            let OperationEffect::Helper { position, .. } = effect else {
                continue;
            };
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
            frame
                .operation_helpers
                .insert(*position, std::sync::Arc::clone(declaration));
        }
        Ok(())
    }

    /// Write pending tables in their existing declaration order without reopening any checked executable.
    pub(super) fn write_operation_roots(
        &self,
        mut writer: impl Write,
        externals: &[ExternalFunction],
    ) -> Result<(), String> {
        const FRAME_BATCH: usize = 64;

        writer.write_all(SECTION).map_err(|why| why.to_string())?;
        let mut batch = Vec::with_capacity(FRAME_BATCH);
        for (position, slot) in self.pending.iter().enumerate() {
            let Some(selector) = slot.operation_selector(position) else {
                continue;
            };
            let Some(table) = slot
                .declaration
                .as_ref()
                .and_then(OrdinaryRecipe::recipe_frame)
                .and_then(|frame| frame.operation_table.as_ref())
            else {
                continue;
            };
            batch.push(BorrowedOperationFrame { selector, table });
            if batch.len() == FRAME_BATCH {
                write_root(&mut writer, &batch, externals)?;
                batch.clear();
            }
        }
        if !batch.is_empty() {
            write_root(&mut writer, &batch, externals)?;
        }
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

/// Encode and release one root before accepting any following frame tables.
fn write_root(
    writer: &mut impl Write,
    frames: &[BorrowedOperationFrame<'_>],
    externals: &[ExternalFunction],
) -> Result<(), String> {
    let bytes = encode_operation_recipe_root(frames, &mut preserving_remap(), externals)?;
    let length = u32::try_from(bytes.len()).map_err(|_| "checked operation root exceeds its extent")?;
    writer.write_all(&length.to_be_bytes()).map_err(|why| why.to_string())?;
    writer.write_all(&bytes).map_err(|why| why.to_string())
}

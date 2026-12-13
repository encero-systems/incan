//! Transfer prepared checked recipes before the native session requests any executable owner.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use super::{OrdinaryRecipe, PreparedOrdinaryFrames};
use crate::RecordedLayouts;
use crate::function_frames::FrameDeclaration;

#[derive(serde::Serialize, serde::Deserialize)]
struct SourceLines(#[serde(with = "crate::receipt_fields")] Arc<[i64]>);

impl PreparedOrdinaryFrames {
    /// Write the already selected positioned page addresses for transfer before native code generation.
    pub fn stage_native_page_selection(&self, directory: &Path) -> Result<(), std::io::Error> {
        let Some(products) = &self.products else {
            return Ok(());
        };
        let mut pages = products.selected_pages().peekable();
        if pages.peek().is_none() {
            return Ok(());
        }
        let file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(directory.join("native-pages.list"))?;
        let mut output = std::io::BufWriter::new(file);
        for (owner, digest) in pages {
            writeln!(
                output,
                "{}{}\t{}",
                hex::encode(owner),
                incan_mir_plan_native::POSITIONED_MODULE_PAGE,
                hex::encode(digest),
            )?;
        }
        output.flush()
    }

    /// Encode checked byte positions and recipes without lowering or reading any selected executable.
    pub fn write_native_receipt(&self, writer: impl Write) -> Result<(), String> {
        if !self.lifted.is_unopened() || self.pending.iter().any(|slot| slot.declaration.is_none()) {
            return Err("cannot transfer checked recipes after executable demand".into());
        }
        let mut lines = BTreeMap::<usize, &[i64]>::new();
        for slot in &self.pending {
            if let Some(frame) = slot.declaration.as_ref().and_then(OrdinaryRecipe::recipe_frame) {
                lines.entry(slot.source).or_insert(frame.source_lines());
            }
        }
        postcard::to_io(&(&lines, self), writer)
            .map(|_| ())
            .map_err(|why| why.to_string())
    }

    /// Attach the exact authorized sources to the prepared recipes, keeping all positioning from the producer.
    pub fn read_native_receipt(
        encoded: &[u8],
        recorded: Arc<RecordedLayouts>,
        products: Option<(&Path, &Path)>,
    ) -> Result<Self, String> {
        let (lines, mut frames): (BTreeMap<usize, SourceLines>, Self) =
            postcard::from_bytes(encoded).map_err(|why| why.to_string())?;
        frames.program.recorded = recorded;
        match (&mut frames.products, products) {
            (Some(selected), Some((directory, report))) => selected.rebind(directory, report)?,
            (Some(_), None) => return Err("checked recipes have no admitted product exchange".into()),
            (None, _) => {}
        }
        for slot in &mut frames.pending {
            if slot.source >= frames.files.len() {
                return Err("checked recipe has no selected source position".into());
            }
            let recipe = slot.declaration.as_mut().ok_or("checked recipe was already consumed")?;
            if let Some(frame) = recipe.recipe_frame_mut() {
                let lines = lines
                    .get(&slot.source)
                    .ok_or("checked recipe has no selected line index")?;
                frame.attach_source_lines(&lines.0);
            }
        }
        frames.lifted.restore_positions(&frames.pending)?;
        Ok(frames)
    }
}

impl OrdinaryRecipe {
    /// A source frame needs its line index. Compiler-issued wrappers already hold their spans.
    fn recipe_frame(&self) -> Option<&FrameDeclaration> {
        match self {
            Self::Checked(_, Ok(frame)) => Some(frame),
            Self::Instance(instance) => Some(&instance.declaration),
            _ => None,
        }
    }

    /// Rejoin only the position table that belongs to this prepared frame.
    fn recipe_frame_mut(&mut self) -> Option<&mut FrameDeclaration> {
        match self {
            Self::Checked(_, Ok(frame)) => Some(frame),
            Self::Instance(instance) => Some(&mut instance.declaration),
            _ => None,
        }
    }
}

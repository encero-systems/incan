//! Transfer prepared checked recipes before the native session requests any executable owner.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use super::{PreparedOrdinaryFrames, StagedProducts};
use crate::RecordedLayouts;

impl PreparedOrdinaryFrames {
    /// Write the exact selected page filenames and digests for transfer before native code generation.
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
        for (name, digest) in pages {
            writeln!(output, "{name}\t{}", hex::encode(digest))?;
        }
        output.flush()
    }

    /// Encode the issued recipes, and leave the products they were declared from in the same directory.
    pub fn write_native_receipt(&self, writer: impl Write, directory: &Path) -> Result<(), String> {
        if !self.late.is_empty() || self.pending.iter().any(|slot| slot.declaration.is_none()) {
            return Err("cannot transfer checked recipes after executable demand".into());
        }
        self.staged
            .transfer(directory)
            .map_err(|why| format!("cannot transfer the staged frame products: {why}"))?;
        postcard::to_io(self, writer).map(|_| ()).map_err(|why| why.to_string())
    }

    /// Attach the exact authorized sources to the prepared recipes, keeping all positioning from the producer.
    pub fn read_native_receipt(
        encoded: &[u8],
        directory: &Path,
        recorded: Arc<RecordedLayouts>,
        products: Option<(&Path, &Path)>,
    ) -> Result<Self, String> {
        let (mut frames, trailing): (Self, _) = postcard::take_from_bytes(encoded).map_err(|why| why.to_string())?;
        if !trailing.is_empty() {
            return Err("trailing bytes in checked recipe receipt".into());
        }
        frames.staged = StagedProducts::reopen(directory)
            .map_err(|why| format!("cannot reopen the staged frame products: {why}"))?;
        frames.program.recorded = recorded;
        match (&mut frames.products, products) {
            (Some(selected), Some((directory, report))) => selected.rebind(directory, report)?,
            (Some(_), None) => return Err("checked recipes have no admitted product exchange".into()),
            (None, _) => {}
        }
        for slot in &frames.pending {
            if slot.source >= frames.files.len() {
                return Err("checked recipe has no selected source position".into());
            }
            if slot.declaration.is_none() {
                return Err("checked recipe was already consumed".into());
            }
        }
        Ok(frames)
    }
}

//! Transfer prepared checked recipes before the native session requests any executable owner.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use incan_mir_plan_native::ExternalFunction;

use super::{NativeRecipeExtent, OrdinaryRecipe, PreparedOrdinaryFrames};
use crate::RecordedLayouts;
use crate::function_frames::FrameDeclaration;

#[derive(serde::Serialize, serde::Deserialize)]
struct SourceLines(#[serde(with = "crate::receipt_fields")] Arc<[i64]>);

impl PreparedOrdinaryFrames {
    /// Borrow the authority behind the checked header at the same pending position.
    pub fn checked_header_effects(&self, position: usize) -> Option<crate::NativeFrameEffects<'_>> {
        let declaration = self.pending.get(position)?.declaration.as_ref()?;
        if let Some(evaluator) = declaration.evaluator() {
            return evaluator
                .operations
                .as_ref()
                .map(|_| evaluator.signature().native_effects);
        }
        declaration.recipe_frame()?.checked_header_effects()
    }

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

    /// Encode the issued recipes against the same indexed native declarations the receiver will admit.
    pub fn write_native_receipt<'index>(
        &self,
        mut writer: impl Write,
        externals: &[ExternalFunction],
        external_positions: impl Fn(&str) -> &'index [usize],
    ) -> Result<(), String> {
        if !self.lifted.is_unopened() || self.pending.iter().any(|slot| slot.declaration.is_none()) {
            return Err("cannot transfer checked recipes after executable demand".into());
        }
        let mut lines = BTreeMap::<usize, &[i64]>::new();
        for slot in &self.pending {
            if let Some(frame) = slot.declaration.as_ref().and_then(OrdinaryRecipe::recipe_frame) {
                lines.entry(slot.source).or_insert(frame.source_lines());
            }
        }
        self.write_operation_roots(&mut writer, externals, external_positions)?;
        postcard::to_io(&(&lines, self), writer)
            .map(|_| ())
            .map_err(|why| why.to_string())
    }

    /// Attach the exact authorized sources to the prepared recipes, keeping all positioning from the producer.
    pub fn read_native_receipt(
        encoded: NativeRecipeExtent,
        recorded: Arc<RecordedLayouts>,
        products: Option<(&Path, &Path)>,
        externals: &[ExternalFunction],
    ) -> Result<Self, String> {
        let ((lines, mut frames), trailing): ((BTreeMap<usize, SourceLines>, Self), _) =
            postcard::take_from_bytes(&encoded.control).map_err(|why| why.to_string())?;
        if !trailing.is_empty() {
            return Err("trailing bytes in checked recipe control segment".into());
        }
        encoded.attach(&mut frames.pending, externals)?;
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
            if recipe
                .evaluator()
                .is_some_and(|evaluator| evaluator.scope_issued && evaluator.operations.is_none())
            {
                return Err("checked native receipt omitted an issued evaluator scope".into());
            }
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
    /// Locate an independently checked evaluator whose body is supplied by its enclosing frame.
    pub(super) fn evaluator(&self) -> Option<&crate::closure_evaluator::ClosureEvaluator> {
        let Self::Lifted { declaration, .. } = self else {
            return None;
        };
        let crate::closure_evaluator::LiftedDeclaration::Evaluator(evaluator) = declaration.as_ref() else {
            return None;
        };
        Some(evaluator)
    }

    /// A source frame needs its line index. Compiler-issued wrappers already hold their spans.
    pub(super) fn recipe_frame(&self) -> Option<&FrameDeclaration> {
        match self {
            Self::Checked(_, Ok(frame)) => Some(frame),
            Self::Instance(instance) => Some(&instance.declaration),
            _ => None,
        }
    }

    /// Rejoin only the position table that belongs to this prepared frame.
    pub(super) fn recipe_frame_mut(&mut self) -> Option<&mut FrameDeclaration> {
        match self {
            Self::Checked(_, Ok(frame)) => Some(frame),
            Self::Instance(instance) => Some(&mut instance.declaration),
            _ => None,
        }
    }
}

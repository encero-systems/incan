//! Publish companions while the check still owns the bodies from its one successful attempt.

use super::{NamespacePages, Path};
use crate::frontend::checked_program::CheckedPlanning;

impl NamespacePages {
    /// Publish once per newly checked namespace, skipping restored namespaces and consuming each preparation once.
    /// Temporary layout admissions belong to this operation and are dropped when it returns.
    pub(in crate::frontend) fn publish_checked_layouts(
        &self,
        planning: &mut CheckedPlanning,
        project: &Path,
        output: &Path,
    ) -> Result<usize, String> {
        let Some(layouts) = &self.layouts else {
            return Ok(0);
        };
        let project = incan_loaf_names::physical(project)
            .map_err(|error| format!("cannot resolve project directory {}: {error}", project.display()))?;
        let mut checked = self
            .checked
            .lock()
            .map_err(|_| "checked namespace selections are poisoned")?;
        let admitted = planning.owners.iter().map(|(owner, _)| owner).collect();
        let mut recorded = incan_lowering::RecordedLayouts::default();
        let mut written = 0;
        for (ir, (path, text)) in planning
            .modules
            .iter_mut()
            .zip(planning.files.iter().zip(&planning.sources))
        {
            let Some(source) = crate::frontend::source_keys::source_key(&project, Path::new(path)) else {
                continue;
            };
            let Some(current) = checked.get_mut(source.as_str()) else {
                continue;
            };
            let Some(preparation) = current.preparation.take() else {
                continue;
            };
            let frames = incan_lowering::namespace_plan_frames(ir, text, &admitted);
            layouts.publish(
                &source,
                ir,
                frames,
                current.digest.value.clone(),
                preparation,
                output,
                &mut recorded,
            )?;
            written += 1;
        }
        Ok(written)
    }
}

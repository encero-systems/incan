//! Issue and reopen the immutable checked executable archive of one prepared unit.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Component, Path};
use std::sync::Arc;

use incan_lowering::{RecordedLayouts, SpooledExecutables, UnitBodySpool, UnitBodySpoolInputs};
use incan_semantics_core::body_ir::BodyIrModule;
use serde::{Deserialize, Serialize};

/// One unit's staged archive and the independently issued receipt for its exact contents and owner set.
/// The caller owns the staging directory until the last native consumer returns.
#[derive(Serialize, Deserialize)]
pub(crate) struct CheckedUnitSpool {
    file_name: String,
    authority: UnitBodySpool,
}

impl CheckedUnitSpool {
    /// Reserve a source for every authored role before releasing its executable fields.
    ///
    /// Published roles keep their existing authority. Any other role joins one immutable archive, and a failed
    /// write leaves the authored module intact. The caller has already finished checked-body publication.
    pub(crate) fn issue(
        staging: &Path,
        layouts: &RecordedLayouts,
        modules: &mut [BodyIrModule],
    ) -> Result<Option<Self>, String> {
        let issued = layouts
            .select_authored_spool(modules.iter())?
            .map(|selected| Self::write_archive(staging, selected))
            .transpose()?;
        for (frame, _) in modules.iter_mut().flat_map(BodyIrModule::executable_roles_mut) {
            frame.block.stmts = Vec::new();
            frame.scopes = Vec::new();
            frame.panic_facts = Vec::new();
        }
        Ok(issued)
    }

    /// Keep a file receipt only after the selected archive has been flushed and its writing handle released.
    fn write_archive(staging: &Path, selected: UnitBodySpoolInputs<'_>) -> Result<Self, String> {
        let mut pending = tempfile::Builder::new()
            .prefix("checked-")
            .suffix(".incnbody")
            .tempfile_in(staging)
            .map_err(|why| why.to_string())?;
        let file_name = pending
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("checked unit archive has no staged file name")?
            .to_owned();
        let authority = {
            let mut writer = BufWriter::new(pending.as_file_mut());
            let authority = selected.write(&mut writer)?;
            writer.flush().map_err(|why| why.to_string())?;
            authority
        };
        let (file, _) = pending.keep().map_err(|why| why.to_string())?;
        drop(file);
        Ok(Self { file_name, authority })
    }

    /// Reopen the issued archive with the same role-aware reader in either native process placement.
    pub(crate) fn install(
        self,
        staging: &Path,
        layouts: &mut RecordedLayouts,
    ) -> Result<Arc<SpooledExecutables<File>>, String> {
        let path = Path::new(&self.file_name);
        let mut components = path.components();
        if !matches!(
            (components.next(), components.next()),
            (Some(Component::Normal(_)), None)
        ) {
            return Err("checked unit archive is outside its staging directory".into());
        }
        let backing = File::open(staging.join(path)).map_err(|why| why.to_string())?;
        self.authority.install(layouts, backing)
    }
}

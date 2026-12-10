//! Issue and reopen the immutable checked executable archive of one prepared unit.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Component, Path};
use std::sync::Arc;

use incan_lowering::{RecordedLayouts, SpooledExecutables, UnitBodySpool};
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
    /// Stage only authored bodies whose declaration roster supplies no published executable address.
    /// The receipt becomes transferable after the complete archive has been written and the writer is released.
    pub(crate) fn issue<'a>(
        staging: &Path,
        layouts: &RecordedLayouts,
        modules: impl IntoIterator<Item = &'a BodyIrModule>,
    ) -> Result<Option<Self>, String> {
        let Some(selected) = layouts.select_authored_spool(modules)? else {
            return Ok(None);
        };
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
        Ok(Some(Self { file_name, authority }))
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

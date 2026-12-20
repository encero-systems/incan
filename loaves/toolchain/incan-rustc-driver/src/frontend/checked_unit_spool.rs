//! Issue and reopen the immutable checked executable archive of one prepared unit.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use incan_lowering::{RecordedLayouts, SpooledExecutables, UnitBodySpool, UnitBodySpoolInputs};
use incan_semantics_core::CompilerNodeId;
use incan_semantics_core::body_ir::BodyIrModule;
use serde::{Deserialize, Serialize};

/// One unit's staged archive and the independently issued receipt for its exact contents and owner set.
/// The caller owns the staging directory until the last native consumer returns.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct CheckedUnitSpool {
    file_name: String,
    authority: UnitBodySpool,
}

/// Checked body eligibility and the native product format selected for this unit.
pub(super) struct CheckedSpoolProducts<'a> {
    pub(super) admitted: BTreeSet<&'a CompilerNodeId>,
    pub(super) positioned: bool,
}

/// A checked module may lend its exact executable bytes to the spool while still owning the resident template.
pub(super) struct AuthoredSpoolInput<'a, 'source> {
    pub(super) module: &'a mut BodyIrModule,
    pub(super) source: &'source str,
    pub(super) keep_resident: bool,
    /// The unit's entry module, which holds every module's checked callables once the unit has joined them.
    pub(super) entry: bool,
}

impl<'a> CheckedSpoolProducts<'a> {
    /// Select only the authored owners already admitted by the current product request.
    pub(super) fn selected(
        eligible: &'a [(CompilerNodeId, String)],
        products: Option<&str>,
        positioned: bool,
    ) -> Option<Self> {
        (products.is_some() && !eligible.is_empty()).then(|| Self {
            admitted: eligible.iter().map(|(owner, _)| owner).collect(),
            positioned,
        })
    }
}

/// Bind an archive name to its request-owned staging directory without following directory components.
pub(super) fn staged_path(staging: &Path, name: &str) -> Result<PathBuf, String> {
    let path = Path::new(name);
    let mut components = path.components();
    if !matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    ) {
        return Err("checked unit archive is outside its staging directory".into());
    }
    Ok(staging.join(path))
}

impl CheckedUnitSpool {
    /// Open the exact checked encoding for library publication before handing the lease to the native process.
    pub(super) fn publication_reader(&self, staging: &Path) -> Result<SpooledExecutables<File>, String> {
        let backing = File::open(staged_path(staging, &self.file_name)?).map_err(|why| why.to_string())?;
        self.authority.publication_reader(backing)
    }

    /// Reserve a source for every authored role before releasing its executable fields.
    ///
    /// Published roles keep their existing authority. Any other role joins one immutable archive, and a failed
    /// write leaves the authored modules intact. A module without a graph companion lends its declaration facts
    /// directly from the checked input before releasing the executable.
    #[cfg(test)]
    pub(crate) fn issue<'a>(
        staging: &Path,
        layouts: &mut RecordedLayouts,
        modules: impl IntoIterator<Item = &'a mut BodyIrModule>,
    ) -> Result<Option<Self>, String> {
        Self::issue_selected(
            staging,
            layouts,
            modules.into_iter().map(|module| AuthoredSpoolInput {
                module,
                source: "",
                keep_resident: false,
                entry: true,
            }),
            None,
        )
    }

    /// Stage the authored modules while retaining the complete inputs of their already authorized native products.
    pub(super) fn issue_selected<'a, 'source>(
        staging: &Path,
        layouts: &mut RecordedLayouts,
        modules: impl IntoIterator<Item = AuthoredSpoolInput<'a, 'source>>,
        products: Option<CheckedSpoolProducts<'_>>,
    ) -> Result<Option<Self>, String> {
        let mut modules: Vec<_> = modules.into_iter().collect();
        let mut entries = modules.iter().filter(|input| input.entry);
        let callables = match (entries.next(), entries.next()) {
            (Some(entry), None) => entry.module.loaf_callables.as_slice(),
            _ => return Err("checked unit spool needs exactly one entry module".into()),
        };
        for AuthoredSpoolInput { module, source, .. } in &modules {
            layouts.admit_authored_frames(module, callables);
            if let Some(products) = &products {
                layouts.admit_authored_products(module, source, &products.admitted, products.positioned)?;
            }
        }
        let issued = layouts
            .select_authored_spool(modules.iter().map(|input| &*input.module))?
            .map(|selected| Self::write_archive(staging, selected))
            .transpose()?;
        for (frame, _) in modules
            .iter_mut()
            .filter(|input| !input.keep_resident)
            .flat_map(|input| input.module.executable_roles_mut())
        {
            drop(frame.take_statement_block());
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
        let backing = File::open(staged_path(staging, &self.file_name)?).map_err(|why| why.to_string())?;
        self.authority.install(layouts, backing)
    }
}

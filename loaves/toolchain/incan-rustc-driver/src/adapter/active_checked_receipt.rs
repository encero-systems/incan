//! Authenticated transport for already positioned native declarations and settled bodies.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;
use std::sync::Arc;

use incan_lowering::NativeBodies;
use incan_mir_plan_native::Plan;
use serde::{Deserialize, Serialize};

use super::{CheckedNativeCompilation, CheckedNativeRoster};
use crate::native_declarations::{CallableHeader, DeclarationIndexes};
use crate::native_plan_report::PlanDigest;
use crate::native_requirements::{InjectedBody, NativeRequirements};

const ROSTER: &str = "native-roster";
const BODIES: &str = "native-bodies";

/// The request packet binds the exact checked extents before the worker opens their declarations or bodies.
#[derive(Serialize, Deserialize)]
pub(crate) struct CheckedNativeReceipt {
    roster: Extent,
    bodies: Extent,
}

/// The byte count and hash produced as the owner writes an extent.
#[derive(Serialize, Deserialize)]
struct Extent {
    size: usize,
    digest: [u8; 32],
}

/// The already positioned native requirements and definition identities, with no executable blocks.
#[derive(Deserialize)]
struct RosterReceipt {
    declarations: Plan,
    callables: Vec<CallableHeader>,
    requirements: NativeRequirements,
    indexes: DeclarationIndexes,
    injected: BTreeMap<String, InjectedBody>,
}

impl CheckedNativeCompilation {
    /// Seal the unit's native declarations, and where each settled body lies. No body is encoded or hashed here: each
    /// is named by its frame's position and the digest it was staged under.
    pub(crate) fn stage(&self, directory: &Path) -> Result<CheckedNativeReceipt, Box<dyn std::error::Error>> {
        let roster = self.roster();
        let roster = Extent::write(&directory.join(ROSTER), |writer| {
            postcard::to_io(
                &(
                    roster.declarations.as_ref(),
                    roster.callables.as_ref(),
                    roster.requirements.as_ref(),
                    roster.indexes.as_ref(),
                    roster.injected.as_ref(),
                ),
                writer,
            )?;
            Ok(())
        })?;
        let settled = self.body_provider();
        let bodies = Extent::write(&directory.join(BODIES), |writer| {
            settled
                .write(writer, directory)
                .map_err(|why| format!("encode the unit's settled bodies: {why}"))?;
            Ok(())
        })?;
        settled.stage_page_selection(directory)?;
        Ok(CheckedNativeReceipt { roster, bodies })
    }
}

impl CheckedNativeReceipt {
    /// Reopen the unit's declarations and bodies. `records` is this process's copy of the unit's published products.
    pub(crate) fn open(
        self,
        directory: &Path,
        records: Option<&Path>,
    ) -> Result<CheckedNativeCompilation, Box<dyn std::error::Error>> {
        let roster: RosterReceipt = postcard::from_bytes(&self.roster.open(&directory.join(ROSTER))?)
            .map_err(|why| format!("decode checked native roster: {why}"))?;
        let bodies = NativeBodies::read(&self.bodies.open(&directory.join(BODIES))?, directory, records)
            .map_err(|why| format!("decode the unit's settled bodies: {why}"))?;
        if !roster.declarations.functions.is_empty() || bodies.len() != roster.callables.len() {
            return Err("native declaration roster and settled bodies disagree".into());
        }
        Ok(CheckedNativeCompilation::from_receipt(
            CheckedNativeRoster {
                declarations: Arc::new(roster.declarations),
                callables: roster.callables.into(),
                requirements: Arc::new(roster.requirements),
                indexes: Arc::new(roster.indexes),
                injected: Arc::new(roster.injected),
            },
            bodies,
        ))
    }
}

impl Extent {
    /// Hash the accepted bytes during the single write into private staging.
    fn write(
        path: &Path,
        encode: impl FnOnce(&mut PlanDigest<BufWriter<File>>) -> Result<(), Box<dyn std::error::Error>>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let file = OpenOptions::new().create_new(true).write(true).open(path)?;
        let mut writer = PlanDigest::new(BufWriter::new(file));
        encode(&mut writer)?;
        writer.flush()?;
        let (size, digest) = writer.finish();
        Ok(Self { size, digest })
    }

    /// Admit only bytes named by the packet, bounding the read to the issued extent length.
    fn open(&self, path: &Path) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let file = File::open(path)?;
        let meta = file.metadata()?;
        let size = u64::try_from(self.size)?;
        if !meta.is_file() || meta.len() != size {
            return Err("checked native extent differs from its issued length".into());
        }
        let bound = size
            .checked_add(1)
            .ok_or("checked native extent exceeds its wire address")?;
        let mut bytes = Vec::with_capacity(self.size);
        file.take(bound).read_to_end(&mut bytes)?;
        let mut proof = PlanDigest::new(io::sink());
        proof.write_all(&bytes)?;
        if proof.finish() != (self.size, self.digest) {
            return Err("checked native extent differs from its issued bytes".into());
        }
        Ok(bytes)
    }
}

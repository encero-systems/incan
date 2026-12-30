//! Authenticated transport for already positioned native declarations and settled bodies.

use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;
use std::sync::Arc;

use incan_lowering::NativeBodies;
use serde::{Deserialize, Serialize};

use super::{CheckedNativeCompilation, CheckedNativeRoster};
use crate::native_plan_report::PlanDigest;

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

#[path = "active_checked_roster.rs"]
mod roster;

impl CheckedNativeCompilation {
    /// Seal the unit's native declarations, and where each settled body lies. No body is encoded or hashed here: each
    /// is named by its frame's position and the digest it was staged under.
    pub(crate) fn stage(&self, directory: &Path) -> Result<CheckedNativeReceipt, Box<dyn std::error::Error>> {
        let roster = self.roster();
        let roster = Extent::write(&directory.join(ROSTER), |writer| {
            let encoded = roster::encode(&roster)?;
            writer.write_all(&encoded)?;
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
    /// Copy the two issued extent facts into the declared positioned packet without opening either payload.
    pub(crate) fn handoff_extents(&self) -> [(usize, [u8; 32]); 2] {
        [
            (self.roster.size, self.roster.digest),
            (self.bodies.size, self.bodies.digest),
        ]
    }

    /// Restore only the extent authority; ordinary opening still verifies each selected file's size and digest.
    pub(crate) fn from_handoff_extents(
        [(roster_size, roster_digest), (body_size, body_digest)]: [(usize, [u8; 32]); 2],
    ) -> Self {
        Self {
            roster: Extent {
                size: roster_size,
                digest: roster_digest,
            },
            bodies: Extent {
                size: body_size,
                digest: body_digest,
            },
        }
    }

    /// Reopen the unit's declarations and bodies. `records` is this process's copy of the unit's published products.
    pub(crate) fn open(
        self,
        directory: &Path,
        records: Option<&Path>,
    ) -> Result<CheckedNativeCompilation, Box<dyn std::error::Error>> {
        let roster = roster::decode(self.roster.open(&directory.join(ROSTER))?).map_err(|why| {
            format!(
                "native roster {}: {why}; prepare the request again with the matching compiler",
                directory.join(ROSTER).display()
            )
        })?;
        let bodies = NativeBodies::read(self.bodies.open(&directory.join(BODIES))?, directory, records)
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

#[cfg(test)]
impl CheckedNativeCompilation {
    /// Qualify declared roster metadata on the existing native-session transfer fixture.
    pub(crate) fn qualify_declared_roster(&self) -> Result<(), Box<dyn std::error::Error>> {
        roster::qualify(&self.roster())
    }
}

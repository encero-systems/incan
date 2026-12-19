//! Authenticated transport for already positioned native declarations and executable recipes.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;
use std::sync::Arc;

use incan_lowering::{NativeRecipeExtent, PreparedOrdinaryFrames, RecordedLayouts};
use incan_mir_plan_native::Plan;
use serde::{Deserialize, Serialize};

use super::{CheckedBodyProvider, CheckedNativeCompilation, CheckedNativeRoster};
use crate::native_declarations::{CallableHeader, DeclarationIndexes};
use crate::native_plan_report::PlanDigest;
use crate::native_requirements::{InjectedBody, NativeRequirements};

const ROSTER: &str = "native-roster";
const RECIPES: &str = "native-recipes";

/// The request packet binds the exact checked extents before the worker opens their declarations or recipes.
#[derive(Serialize, Deserialize)]
pub(crate) struct CheckedNativeReceipt {
    roster: Extent,
    recipes: Extent,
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
    source_enums: i64,
}

impl CheckedNativeCompilation {
    /// Seal the same native declarations and body reader that reached the process-selection boundary.
    pub(crate) fn stage(&self, directory: &Path) -> Result<CheckedNativeReceipt, Box<dyn std::error::Error>> {
        let roster = self.roster();
        let bodies = self.body_provider();
        let roster = Extent::write(&directory.join(ROSTER), |writer| {
            postcard::to_io(
                &(
                    roster.declarations.as_ref(),
                    roster.callables.as_ref(),
                    roster.requirements.as_ref(),
                    roster.indexes.as_ref(),
                    roster.injected.as_ref(),
                    bodies.source_enums,
                ),
                writer,
            )?;
            Ok(())
        })?;
        let pending = bodies.pending.lock().map_err(|why| why.to_string())?;
        let recipes = Extent::write(&directory.join(RECIPES), |writer| {
            pending
                .write_native_receipt(writer, &self.roster().declarations.externals)
                .map_err(|why| format!("encode checked native recipes: {why}"))?;
            Ok(())
        })?;
        pending.stage_native_page_selection(directory)?;
        Ok(CheckedNativeReceipt { roster, recipes })
    }
}

impl CheckedNativeReceipt {
    /// Attach the selected authorities without running the native declaration planner again.
    pub(crate) fn open(
        self,
        directory: &Path,
        recorded: Arc<RecordedLayouts>,
        products: Option<(&Path, &Path)>,
    ) -> Result<CheckedNativeCompilation, Box<dyn std::error::Error>> {
        let roster: RosterReceipt = postcard::from_bytes(&self.roster.open(&directory.join(ROSTER))?)
            .map_err(|why| format!("decode checked native roster: {why}"))?;
        let recipes = self.recipes.open_with(&directory.join(RECIPES), |reader| {
            NativeRecipeExtent::read(reader).map_err(Into::into)
        })?;
        let frames =
            PreparedOrdinaryFrames::read_native_receipt(recipes, recorded, products, &roster.declarations.externals)
                .map_err(|why| format!("decode checked native recipes: {why}"))?;
        if !roster.declarations.functions.is_empty()
            || !frames
                .owners()
                .eq(roster.callables.iter().map(|header| header.name.as_str()))
        {
            return Err("native declaration roster and checked recipes disagree".into());
        }
        Ok(CheckedNativeCompilation::from_receipt(
            CheckedNativeRoster {
                declarations: Arc::new(roster.declarations),
                callables: roster.callables.into(),
                requirements: Arc::new(roster.requirements),
                indexes: Arc::new(roster.indexes),
                injected: Arc::new(roster.injected),
            },
            CheckedBodyProvider::new(frames, roster.source_enums),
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

    /// Admit only bytes named by the packet and bound the read to the issued extent length.
    fn open(&self, path: &Path) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        self.open_with(path, |reader| {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes)?;
            Ok(bytes)
        })
    }

    /// Read each extent once, admitting owned section buffers only after the promised byte identity matches.
    fn open_with<T>(
        &self,
        path: &Path,
        read: impl FnOnce(&mut dyn Read) -> Result<T, Box<dyn std::error::Error>>,
    ) -> Result<T, Box<dyn std::error::Error>> {
        let file = File::open(path)?;
        let meta = file.metadata()?;
        let size = u64::try_from(self.size)?;
        if !meta.is_file() || meta.len() != size {
            return Err("checked native extent differs from its issued length".into());
        }
        let bound = size
            .checked_add(1)
            .ok_or("checked native extent exceeds its wire address")?;
        let mut reader = ExtentReader {
            input: file.take(bound),
            proof: PlanDigest::new(io::sink()),
        };
        let result = read(&mut reader);
        if result.is_err() {
            io::copy(&mut reader, &mut io::sink())?;
        }
        if reader.proof.finish() != (self.size, self.digest) {
            return Err("checked native extent differs from its issued bytes".into());
        }
        result
    }
}

/// Fingerprint exactly the owned bytes read by the native receipt or its framing reader.
struct ExtentReader<R> {
    input: R,
    proof: PlanDigest<io::Sink>,
}

impl<R: Read> Read for ExtentReader<R> {
    /// Update the extent's byte count and hash without keeping a second copy of the input.
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let count = self.input.read(output)?;
        self.proof.write_all(&output[..count])?;
        Ok(count)
    }
}

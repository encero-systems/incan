//! Seal one compact declaration authority after the staged bodies without moving their authenticated extents.

use std::io::Write;

use incan_mir_plan_native::records::shape_authority::{decode_shape_authority, encode_shape_authority};
use incan_mir_plan_native::shape_authority::ShapeAuthority;
use sha2::{Digest, Sha256};

use super::StagedProducts;

const MAGIC: &[u8] = b"shpftr1\n";
const FOOTER_BYTES: usize = 48;

impl StagedProducts {
    /// Capture only before the request's first read or transfer freezes its immutable graph owner.
    pub(super) fn capture_shapes(
        &mut self,
    ) -> Result<&mut incan_mir_plan_native::shape_authority::ShapeAuthorityBuilder, String> {
        if self.frozen_shapes.get().is_some() || self.admitted_shapes.is_some() {
            return Err(
                "INCAN-NATIVE-SHAPE-AUTHORITY: native products have already frozen their shape authority; settle producers before selecting bodies"
                    .into(),
            );
        }
        self.shapes
            .get_mut()
            .map_err(
                |_| "INCAN-NATIVE-SHAPE-AUTHORITY: native shape capture was interrupted; rebuild the native request",
            )?
            .as_mut()
            .ok_or_else(|| {
                "INCAN-NATIVE-SHAPE-AUTHORITY: native products have no shape producer; rebuild the native request"
                    .into()
            })
    }

    /// Transfer the builder once into an immutable native owner shared by every selected body and retained record.
    pub(super) fn authority(&self) -> Result<&std::sync::Arc<ShapeAuthority>, String> {
        if let Some(authority) = &self.admitted_shapes {
            return Ok(authority);
        }
        self.frozen_shapes
            .get_or_init(|| {
                let builder = self
                    .shapes
                    .lock()
                    .map_err(|_| "INCAN-NATIVE-SHAPE-AUTHORITY: native shape capture was interrupted; rebuild the native request")?
                    .take()
                    .ok_or("INCAN-NATIVE-SHAPE-AUTHORITY: native products have no shape producer; rebuild the native request")?;
                Ok(std::sync::Arc::new(builder.finish()?))
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}

/// Append the unique authority and a fixed footer; body offsets and their semantic shape references stay unchanged.
pub(super) fn write_footer(output: &mut impl Write, authority: &ShapeAuthority) -> Result<(), String> {
    let encoded = encode_shape_authority(authority)?;
    let size = u64::try_from(encoded.len()).map_err(
        |_| "INCAN-NATIVE-SHAPE-AUTHORITY: native shape authority exceeds its file address; split the native request",
    )?;
    let digest = Sha256::digest(&encoded);
    output.write_all(&encoded).map_err(|why| why.to_string())?;
    output.write_all(MAGIC).map_err(|why| why.to_string())?;
    output.write_all(&size.to_le_bytes()).map_err(|why| why.to_string())?;
    output.write_all(&digest).map_err(|why| why.to_string())?;
    output.flush().map_err(|why| why.to_string())
}

/// Admit the same file's bounded footer and exact compact graph bytes before any body reference can be restored.
pub(super) fn read_footer(bytes: &[u8], header_bytes: usize) -> Result<(ShapeAuthority, u64), String> {
    let footer_start = bytes
        .len()
        .checked_sub(FOOTER_BYTES)
        .ok_or("INCAN-NATIVE-SHAPE-AUTHORITY: native products have no shape footer; rebuild the native request")?;
    let footer = &bytes[footer_start..];
    if !footer.starts_with(MAGIC) {
        return Err(
            "INCAN-NATIVE-SHAPE-AUTHORITY: native products have another shape footer; rebuild the native request"
                .into(),
        );
    }
    let size =
        u64::from_le_bytes(footer[8..16].try_into().map_err(
            |_| "INCAN-NATIVE-SHAPE-AUTHORITY: native shape footer has no extent; rebuild the native request",
        )?);
    let size = usize::try_from(size).map_err(
        |_| "INCAN-NATIVE-SHAPE-AUTHORITY: native shape footer extent exceeds its address; rebuild the native request",
    )?;
    let start = footer_start
        .checked_sub(size)
        .filter(|start| *start >= header_bytes)
        .ok_or("INCAN-NATIVE-SHAPE-AUTHORITY: native shape authority is outside its products file; rebuild the native request")?;
    let encoded = &bytes[start..footer_start];
    if Sha256::digest(encoded).as_slice() != &footer[16..] {
        return Err("INCAN-NATIVE-SHAPE-AUTHORITY: native shape authority differs from its sealed footer; rebuild the native request".into());
    }
    let end = u64::try_from(start)
        .map_err(|_| "native product bodies exceed their file address; split the native request")?;
    Ok((decode_shape_authority(encoded)?, end))
}

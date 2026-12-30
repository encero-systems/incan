//! Capture authenticated product ranges without selecting or decoding a staged executable.

use super::{NativeProduct, ProductExtent};
use internal_models::{NativeProductExtent, SettledNativeProduct};

impl ProductExtent {
    /// Copy only compact range metadata; the staged payload remains with its file or memory owner.
    fn capture(&self) -> Result<NativeProductExtent, String> {
        let ProductExtent {
            offset,
            size,
            digest,
            cells,
        } = self;
        Ok(NativeProductExtent {
            offset: *offset,
            size: u64::try_from(*size).map_err(|why| why.to_string())?,
            digest: digest.to_vec(),
            cells: cells.map(|digest| digest.to_vec()),
        })
    }

    /// Admit platform-sized bounds and exact fixed digests before a range can select staged bytes.
    fn restore(value: NativeProductExtent) -> Result<Self, String> {
        let size = usize::try_from(value.size).map_err(|why| why.to_string())?;
        value
            .offset
            .checked_add(value.size)
            .ok_or("native product extent overflows; rebuild the native request")?;
        Ok(Self {
            offset: value.offset,
            size,
            digest: digest(value.digest)?,
            cells: value.cells.map(digest).transpose()?,
        })
    }
}

impl NativeProduct {
    /// Capture one closed range or positioned-member alternative without opening its body.
    pub(crate) fn capture_receipt(&self) -> Result<SettledNativeProduct, String> {
        Ok(match self {
            Self::Lowered(extent) => SettledNativeProduct::Lowered(extent.capture()?),
            Self::Placed(extent) => SettledNativeProduct::Placed(extent.capture()?),
            Self::Retained {
                record,
                function,
                cells,
            } => SettledNativeProduct::Retained(
                record.capture()?,
                u64::try_from(*function).map_err(|why| why.to_string())?,
                cells.map(|digest| digest.to_vec()),
            ),
            Self::Positioned { module, member } => SettledNativeProduct::Positioned(
                u64::try_from(*module).map_err(|why| why.to_string())?,
                u64::try_from(*member).map_err(|why| why.to_string())?,
            ),
        })
    }

    /// Restore only admitted range metadata; source placement and payload checks remain with their existing owners.
    pub(crate) fn restore_receipt(value: SettledNativeProduct) -> Result<Self, String> {
        Ok(match value {
            SettledNativeProduct::Lowered(extent) => Self::Lowered(ProductExtent::restore(extent)?),
            SettledNativeProduct::Placed(extent) => Self::Placed(ProductExtent::restore(extent)?),
            SettledNativeProduct::Retained(record, function, cells) => Self::Retained {
                record: ProductExtent::restore(record)?,
                function: usize::try_from(function).map_err(|why| why.to_string())?,
                cells: cells.map(digest).transpose()?,
            },
            SettledNativeProduct::Positioned(module, member) => Self::Positioned {
                module: usize::try_from(module).map_err(|why| why.to_string())?,
                member: usize::try_from(member).map_err(|why| why.to_string())?,
            },
        })
    }
}

/// Refuse non-digest binary values before they can authenticate a staged product or static-cell input.
pub(super) fn digest(value: Vec<u8>) -> Result<[u8; 32], String> {
    value
        .try_into()
        .map_err(|_| "native receipt digest must have 32 bytes; rebuild the native request".into())
}

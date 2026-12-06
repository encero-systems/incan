//! Bake the runtime's lookup table from the static key values already admitted by the native plan.

use std::hash::{DefaultHasher, Hash, Hasher};

use rustc_abi::{Endian, Size};
use rustc_middle::mir::interpret::Scalar;
use rustc_middle::ty::TyCtxt;

use crate::error::PlanError;
use crate::plan::{Constant, FrozenValue, PlanType};

/// Name a literal that cannot supply the same hash as its runtime key.
fn invalid(reason: &str) -> PlanError {
    PlanError::Invalid {
        function: "frozen key index".into(),
        reason: reason.into(),
    }
}

/// Insert source-ordered row positions in a table at most half full. Earliest duplicate keys stay first on their
/// shared probe path. Each dictionary row begins with a key, so hashing never visits a dictionary value. Use the same
/// pinned Rust hasher and bucket order as the runtime.
pub(super) fn bake(tcx: TyCtxt<'_>, values: &[FrozenValue], width: usize) -> Result<Vec<u64>, PlanError> {
    let rows = values.len() / width;
    if rows == 0 {
        return Ok(Vec::new());
    }
    let capacity = rows
        .checked_mul(2)
        .and_then(usize::checked_next_power_of_two)
        .ok_or_else(|| invalid("literal index exceeds addressable size"))?;
    let mut index = vec![0; capacity];
    for (row, entries) in values.chunks_exact(width).enumerate() {
        let mut state = DefaultHasher::new();
        hash_value(tcx, &entries[0], &mut state)?;
        let start = (state.finish() as usize) & (capacity - 1);
        let slot = (start..capacity)
            .chain(0..start)
            .find(|slot| index[*slot] == 0)
            .ok_or_else(|| invalid("literal index has no vacant slot"))?;
        index[slot] = u64::try_from(row + 1).map_err(|_| invalid("literal row position exceeds u64"))?;
    }
    Ok(index)
}

/// Feed the same hash as the admitted runtime representation. A tuple and a structurally derived model hash their
/// fields in declaration order. The only enum value admitted by the baked storage validator is an empty Option.
fn hash_value(tcx: TyCtxt<'_>, value: &FrozenValue, state: &mut DefaultHasher) -> Result<(), PlanError> {
    match value {
        FrozenValue::Scalar(Constant::Int(value)) => hash_integer(tcx, Scalar::from_i64(*value), state)?,
        FrozenValue::Scalar(Constant::Bool(value)) => value.hash(state),
        FrozenValue::Scalar(Constant::Unit) => ().hash(state),
        FrozenValue::Scalar(Constant::Text(value)) => value.as_str().hash(state),
        FrozenValue::Scalar(Constant::Numeric(value, ty)) if !matches!(ty, PlanType::F32 | PlanType::F64) => {
            hash_integer(tcx, crate::values::numeric_constant_scalar(tcx, value, ty)?, state)?;
        }
        FrozenValue::Bytes(bytes) => {
            // The slice Hash implementation prefixes its length and then writes the bytes in sequence.
            write_integer(
                tcx.data_layout.endian,
                tcx.data_layout.pointer_size(),
                bytes.len() as u128,
                state,
            );
            for byte in bytes {
                state.write_u8(u8::try_from(*byte).map_err(|_| invalid("non-byte key data"))?);
            }
        }
        FrozenValue::Collection(PlanType::Model(..) | PlanType::Tuple(_), fields) => {
            for field in fields {
                hash_value(tcx, field, state)?;
            }
        }
        FrozenValue::Collection(PlanType::Enum(..), fields) if fields.is_empty() => {
            // Rust's derived Hash writes the Option discriminant as isize. None has discriminant zero.
            write_integer(tcx.data_layout.endian, tcx.data_layout.pointer_size(), 0, state);
        }
        _ => return Err(invalid("literal key has no admitted hash representation")),
    }
    Ok(())
}

/// Use the same checked integer bits as baked storage, including the target width of isize and usize.
fn hash_integer(tcx: TyCtxt<'_>, scalar: Scalar, state: &mut DefaultHasher) -> Result<(), PlanError> {
    let Scalar::Int(value) = scalar else {
        return Err(invalid("literal key integer has pointer provenance"));
    };
    write_integer(tcx.data_layout.endian, value.size(), value.to_bits_unchecked(), state);
    Ok(())
}

/// Match the runtime's native-endian integer Hash even when the compiler and target differ in layout.
fn write_integer(endian: Endian, size: Size, value: u128, state: &mut DefaultHasher) {
    let width = size.bytes_usize();
    match endian {
        Endian::Little => state.write(&value.to_le_bytes()[..width]),
        Endian::Big => state.write(&value.to_be_bytes()[16 - width..]),
    }
}

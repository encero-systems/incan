//! Encode and decode the native plan's stored sized-numeric alternatives.

use super::prelude::{SizedNumeric, Wire, WireField, WirePositions, unit, wire_variant};

/// Project one `StoredLayoutSizedNumeric` alternative onto its identity and positional payload.
pub(crate) fn wire_sized_numeric(value: &SizedNumeric) -> Result<Wire, String> {
    Ok(match value {
        SizedNumeric::I8 => unit(b"1Fb\x8c\x11\x8c"),
        SizedNumeric::I16 => unit(b"\xb9\xff?nq\xda"),
        SizedNumeric::I32 => unit(b"\xbe-,\xd01}"),
        SizedNumeric::I128 => unit(b"G\xeck\xdaM\xa3"),
        SizedNumeric::U8 => unit(b"4s\xd3\x8a\x12A"),
        SizedNumeric::U16 => unit(b"\xef\x09\xbc\x80\xcdb"),
        SizedNumeric::U32 => unit(b"\x80\x07$\x86\xf2\xea"),
        SizedNumeric::U64 => unit(b"\x84\xb8\x9e\x22ET"),
        SizedNumeric::U128 => unit(b"\x0c\x80\x0d\xc4\xf9I"),
        SizedNumeric::F32 => unit(b"\x82%Z\xeel\xcc"),
        SizedNumeric::F64 => unit(b"\xa4M\x7ft\xc8)"),
        SizedNumeric::ISize => unit(b"\xec|D\x91\xf6\x86"),
        SizedNumeric::USize => unit(b"\xbaL\xadu\xa6Z"),
    })
}

/// Read one `StoredLayoutSizedNumeric` alternative by its identity, requiring its exact payload arity.
pub(crate) fn read_sized_numeric(value: &Wire, positions: &WirePositions) -> Result<SizedNumeric, String> {
    let (identity, fields) = wire_variant(value)?;
    read_sized_numeric_alternative(identity, fields, positions)
}

/// Restore one `StoredLayoutSizedNumeric` alternative from part 0 of its identity table.
fn read_sized_numeric_alternative(
    identity: &[u8],
    fields: &[WireField],
    _positions: &WirePositions,
) -> Result<SizedNumeric, String> {
    Ok(match identity {
        b"1Fb\x8c\x11\x8c" if fields.is_empty() => SizedNumeric::I8,
        b"\xb9\xff?nq\xda" if fields.is_empty() => SizedNumeric::I16,
        b"\xbe-,\xd01}" if fields.is_empty() => SizedNumeric::I32,
        b"G\xeck\xdaM\xa3" if fields.is_empty() => SizedNumeric::I128,
        b"4s\xd3\x8a\x12A" if fields.is_empty() => SizedNumeric::U8,
        b"\xef\x09\xbc\x80\xcdb" if fields.is_empty() => SizedNumeric::U16,
        b"\x80\x07$\x86\xf2\xea" if fields.is_empty() => SizedNumeric::U32,
        b"\x84\xb8\x9e\x22ET" if fields.is_empty() => SizedNumeric::U64,
        b"\x0c\x80\x0d\xc4\xf9I" if fields.is_empty() => SizedNumeric::U128,
        b"\x82%Z\xeel\xcc" if fields.is_empty() => SizedNumeric::F32,
        b"\xa4M\x7ft\xc8)" if fields.is_empty() => SizedNumeric::F64,
        b"\xec|D\x91\xf6\x86" if fields.is_empty() => SizedNumeric::ISize,
        b"\xbaL\xadu\xa6Z" if fields.is_empty() => SizedNumeric::USize,
        _ => return Err("unknown or incomplete StoredLayoutSizedNumeric alternative".to_owned()),
    })
}

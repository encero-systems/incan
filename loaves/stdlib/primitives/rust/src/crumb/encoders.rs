//! Crumb's native integer and length encoders, with the logical work the Incan codec contract charges for each.
//!
//! This file depends on nothing else, so a crate that compiles Crumb's row sources by path includes it as its own
//! `crumb` module and those sources name the encoders the same way in both crates.

/// The `u64` of an in-memory length or position, as Crumb's receipts, keys and fixed-width offsets record it.
///
/// A `usize` is at most 64 bits wide on every target Rust supports, so the value is always kept; `u64::MAX` stands in
/// only for a wider target, where it still exceeds every allowance.
pub(crate) fn recorded_length(length: usize) -> u64 {
    u64::try_from(length).unwrap_or(u64::MAX)
}

/// The 128-bit value a Crumb count records for an in-memory length, position or index.
///
/// A `usize` is at most 64 bits wide on every target Rust supports, so the value is always kept; `u128::MAX` stands in
/// only for a wider target.
pub(crate) fn wide_count(length: usize) -> u128 {
    u128::try_from(length).unwrap_or(u128::MAX)
}

/// Encoded bytes and the exact logical work charged by the Incan codec contract.
pub struct Encoded {
    pub data: Vec<u8>,
    pub byte_charge: u64,
    pub element_charge: u64,
}

/// Encode one native unsigned value with shortest little-endian base-128 groups.
pub fn encode_native_unsigned(value: u128) -> Encoded {
    let data = encode_base128(value, false);
    let groups = recorded_length(data.len());
    Encoded {
        data,
        byte_charge: groups,
        element_charge: top_bits(value) + groups,
    }
}

/// Zigzag and encode one native signed value without overflowing at either endpoint.
pub fn encode_native_signed(value: i128) -> Encoded {
    let negative = value < 0;
    let magnitude = value.unsigned_abs();
    encode_zigzag(magnitude, negative)
}

/// Zigzag and encode one logical unsigned value, whose physical form may require 129 bits.
pub fn encode_integer_unsigned(value: u128) -> Encoded {
    encode_zigzag(value, false)
}

/// Prefix owned bytes with their shortest native length.
pub fn frame(data: Vec<u8>) -> Encoded {
    let prefix = encode_native_unsigned(wide_count(data.len()));
    let data_len = recorded_length(data.len());
    let prefix_len = recorded_length(prefix.data.len());
    let mut output = Vec::with_capacity(prefix.data.len() + data.len());
    output.extend_from_slice(&prefix.data);
    output.extend(data);
    Encoded {
        data: output,
        byte_charge: prefix.byte_charge + prefix_len + data_len,
        element_charge: prefix.element_charge,
    }
}

/// Encode the zigzag value, `2 * magnitude` or `2 * magnitude - 1` when negative, as shortest U groups. The receipt
/// follows the Incan contract: magnitude bytes, the doubled bytes of a negative value, top-byte bits and groups.
fn encode_zigzag(magnitude: u128, negative: bool) -> Encoded {
    let magnitude_len = magnitude_bytes(magnitude);
    let mut groups = zigzag_groups(magnitude, negative);
    if groups.is_empty() {
        groups.push(0);
    } else {
        let last = groups.len() - 1;
        for byte in &mut groups[..last] {
            *byte |= 0x80;
        }
    }
    let doubled_len = zigzag_bytes(magnitude, negative);
    let group_count = recorded_length(groups.len());
    let bit_charge = zigzag_top_bits(magnitude, negative);
    let negative_bytes = if negative { doubled_len } else { 0 };
    Encoded {
        data: groups,
        byte_charge: magnitude_len + 1 + negative_bytes + group_count,
        element_charge: magnitude_len + negative_bytes + bit_charge + group_count,
    }
}

/// Split `value` into shortest little-endian 7-bit groups with continuation bits on all but the last; `continued` marks
/// the last as well.
fn encode_base128(mut value: u128, continued: bool) -> Vec<u8> {
    let mut result = Vec::new();
    loop {
        let mut group = value.to_le_bytes()[0] & 0x7f;
        value >>= 7;
        if value != 0 || continued {
            group |= 0x80;
        }
        result.push(group);
        if value == 0 {
            return result;
        }
    }
}

/// Split the zigzag value, up to 129 bits held as the low 128 bits plus the high bit, into at most 19 seven-bit groups,
/// trimmed to the shortest form and marked with continuation bits.
fn zigzag_groups(magnitude: u128, negative: bool) -> Vec<u8> {
    let doubled = magnitude.wrapping_mul(2);
    let low = if negative { doubled.wrapping_sub(1) } else { doubled };
    let high = zigzag_high(magnitude, doubled, negative);
    let mut groups = Vec::with_capacity(19);
    for index in 0..19 {
        let group = if index < 18 {
            (low >> (index * 7)).to_le_bytes()[0] & 0x7f
        } else {
            ((low >> 126).to_le_bytes()[0] & 0x03) | (high.to_le_bytes()[0] << 2)
        };
        groups.push(group);
    }
    while groups.len() > 1 && groups.last() == Some(&0) {
        groups.pop();
    }
    let last = groups.len() - 1;
    for byte in &mut groups[..last] {
        *byte |= 0x80;
    }
    groups
}

/// Count the bytes in the shortest unsigned spelling of `value`, zero for zero.
fn magnitude_bytes(value: u128) -> u64 {
    if value == 0 {
        0
    } else {
        u64::from(value.ilog2() / 8 + 1)
    }
}

/// Count the bytes needed to hold the zigzag value, zero for zero.
fn zigzag_bytes(magnitude: u128, negative: bool) -> u64 {
    let bits = zigzag_bit_length(magnitude, negative);
    if bits == 0 { 0 } else { bits.div_ceil(8) }
}

/// Return the zigzag value's bit length: 0 for zero, and 129 when doubling carries out of 128 bits.
fn zigzag_bit_length(magnitude: u128, negative: bool) -> u64 {
    if magnitude == 0 {
        return 0;
    }
    let doubled = if negative {
        magnitude.wrapping_mul(2).wrapping_sub(1)
    } else {
        magnitude.wrapping_mul(2)
    };
    if zigzag_high(magnitude, magnitude.wrapping_mul(2), negative) != 0 {
        129
    } else {
        u64::from(128 - doubled.leading_zeros())
    }
}

/// Return bit 128 of the zigzag value: the magnitude's top bit, unless a negative value's minus one borrows it away.
fn zigzag_high(magnitude: u128, doubled: u128, negative: bool) -> u128 {
    let high = magnitude >> 127;
    if negative && doubled == 0 && high != 0 {
        high - 1
    } else {
        high
    }
}

/// Count the significant bits in the zigzag value's most significant byte, zero for zero.
fn zigzag_top_bits(magnitude: u128, negative: bool) -> u64 {
    let bits = zigzag_bit_length(magnitude, negative);
    if bits == 0 { 0 } else { (bits - 1) % 8 + 1 }
}

/// Count the significant bits in `value`'s most significant byte, zero for zero.
fn top_bits(value: u128) -> u64 {
    if value == 0 {
        0
    } else {
        u64::from(128 - value.leading_zeros() - (value.ilog2() / 8) * 8)
    }
}

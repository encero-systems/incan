//! Bounded byte and ordinal framing for positioned modules.

/// Write a shortest-form unsigned integer in little-endian seven-bit groups.
pub(super) fn put_unsigned(mut value: u64, output: &mut Vec<u8>) {
    while value >= 0x80 {
        output.push(value.to_le_bytes()[0] | 0x80);
        value >>= 7;
    }
    output.push(value.to_le_bytes()[0]);
}

/// Write a signed integer with nearby positive and negative values both close to zero.
pub(super) fn put_signed(value: i64, output: &mut Vec<u8>) {
    let bits = u64::from_ne_bytes(value.to_ne_bytes());
    put_unsigned((bits << 1) ^ (0_u64.wrapping_sub(bits >> 63)), output);
}

/// Write a byte length or a table ordinal. Neither can exceed the addressable row size.
pub(super) fn put_count(count: usize, output: &mut Vec<u8>) {
    put_unsigned(count as u64, output);
}

/// One strictly bounded reader, with an independent budget for expanded shared cells.
pub(super) struct Input<'a> {
    pub(super) remaining: &'a [u8],
    pub(super) elements: usize,
    pub(super) text_bytes: usize,
}

impl<'a> Input<'a> {
    /// Start a reader with an explicit logical cell allowance.
    pub(super) fn new(bytes: &'a [u8], elements: usize, text_bytes: usize) -> Self {
        Self {
            remaining: bytes,
            elements,
            text_bytes,
        }
    }

    /// Borrow exactly the next bytes, withholding truncated values.
    pub(super) fn take(&mut self, length: usize) -> Result<&'a [u8], String> {
        let (value, rest) = self
            .remaining
            .split_at_checked(length)
            .ok_or("truncated positioned module")?;
        self.remaining = rest;
        Ok(value)
    }

    /// Read one unframed byte.
    pub(super) fn byte(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    /// Admit only shortest-form unsigned integers, refusing values wider than 64 bits.
    pub(super) fn unsigned(&mut self) -> Result<u64, String> {
        let mut result = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            if (shift == 63 && byte > 1) || (shift != 0 && byte == 0) {
                return Err("invalid positioned module integer".into());
            }
            result |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Ok(result);
            }
        }
        Err("invalid positioned module integer".into())
    }

    /// Reverse the module's signed integer projection without truncation.
    pub(super) fn signed(&mut self) -> Result<i64, String> {
        let value = self.unsigned()?;
        let decoded = (value >> 1) ^ 0_u64.wrapping_sub(value & 1);
        Ok(i64::from_ne_bytes(decoded.to_ne_bytes()))
    }

    /// Read an ordinal or byte length within the host's address space.
    pub(super) fn index(&mut self) -> Result<usize, String> {
        usize::try_from(self.unsigned()?).map_err(|_| "positioned module index exceeds its address space".into())
    }

    /// Bound a count before allocating. Every item has at least one encoded byte.
    pub(super) fn count(&mut self) -> Result<usize, String> {
        let count = self.index()?;
        if count > self.remaining.len() || count > self.elements || count > 4_194_304 {
            return Err("positioned module count exceeds its allowance".into());
        }
        Ok(count)
    }

    /// Charge logical cells, including the expanded weight of shared cells.
    pub(super) fn charge(&mut self, amount: usize) -> Result<(), String> {
        self.elements = self
            .elements
            .checked_sub(amount)
            .ok_or("positioned module exceeds its cell allowance")?;
        Ok(())
    }

    /// Bound the expanded text that owned native names can allocate after resolving shared ordinals.
    pub(super) fn charge_text(&mut self, length: usize) -> Result<(), String> {
        self.text_bytes = self
            .text_bytes
            .checked_sub(length)
            .ok_or("positioned module exceeds its text allowance")?;
        Ok(())
    }

    /// Require that the complete selected value was consumed.
    pub(super) fn finish(self) -> Result<(), String> {
        if self.remaining.is_empty() {
            Ok(())
        } else {
            Err("positioned module contains trailing bytes".into())
        }
    }
}

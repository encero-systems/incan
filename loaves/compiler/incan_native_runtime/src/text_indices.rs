//! Sparse Unicode scalar checkpoints for one unchanged string in a native loop.

use incan_lang::indexing::normalize_slice_bounds;
use incan_lang::strings::{StringAccessError, str_char_at, str_slice};

/// One byte checkpoint per chunk bounds the number of characters each seek decodes.
const SCALARS_PER_CHECKPOINT: usize = 32;

/// Read a string and the checkpoints retained for its unchanged contents.
struct Positions<'a> {
    text: &'a str,
    count: usize,
    checkpoints: &'a [usize],
}

impl<'a> Positions<'a> {
    /// Fill an empty loop cache once. Its first entry is the total, and ASCII needs no byte checkpoints.
    fn new(text: &'a str, cache: &'a mut Vec<usize>) -> Self {
        if cache.is_empty() {
            if text.is_ascii() {
                cache.push(text.len());
            } else {
                cache.push(0);
                let mut count = 0;
                for (offset, _) in text.char_indices() {
                    if count % SCALARS_PER_CHECKPOINT == 0 {
                        cache.push(offset);
                    }
                    count += 1;
                }
                cache[0] = count;
            }
        }
        Self {
            text,
            count: cache[0],
            checkpoints: &cache[1..],
        }
    }

    /// Answer the byte boundary before a normalized scalar position, including the end of the string.
    fn byte(&self, scalar: i64) -> Option<usize> {
        let scalar = usize::try_from(scalar).ok()?;
        if scalar == self.count {
            return Some(self.text.len());
        }
        if scalar >= self.count {
            return None;
        }
        if self.checkpoints.is_empty() {
            return Some(scalar);
        }
        let start = *self.checkpoints.get(scalar / SCALARS_PER_CHECKPOINT)?;
        let (offset, _) = self
            .text
            .get(start..)?
            .char_indices()
            .nth(scalar % SCALARS_PER_CHECKPOINT)?;
        Some(start + offset)
    }

    /// Count the string's scalar positions in the language's integer carrier.
    fn length(&self) -> i64 {
        i64::try_from(self.count).unwrap_or(i64::MAX)
    }
}

/// Index the same unchanged text repeatedly with a fresh cache scoped to its owner by lowering.
pub(crate) fn indexed_str_char_at(s: &str, position: i64, cache: &mut Vec<usize>) -> Result<String, StringAccessError> {
    let positions = Positions::new(s, cache);
    let scalar = if position < 0 {
        positions.length() + position
    } else {
        position
    };
    let byte = positions.byte(scalar).ok_or(StringAccessError::IndexOutOfRange)?;
    let suffix = s.get(byte..).ok_or(StringAccessError::IndexOutOfRange)?;
    str_char_at(suffix, 0)
}

/// Count the Unicode scalars in the unchanged text whose positions the loop caches.
pub(crate) fn indexed_str_len(s: &str, cache: &mut Vec<usize>) -> i64 {
    Positions::new(s, cache).length()
}

/// Normalize signed scalar bounds, then give the canonical slicer only the selected UTF-8 window and stride.
pub(crate) fn indexed_str_slice(
    s: &str,
    start: Option<i64>,
    end: Option<i64>,
    step: Option<i64>,
    cache: &mut Vec<usize>,
) -> Result<String, StringAccessError> {
    let stride = step.unwrap_or(1);
    if stride == 0 {
        return Err(StringAccessError::SliceStepZero);
    }
    let positions = Positions::new(s, cache);
    let (first, last) = normalize_slice_bounds(positions.length(), start, end, stride);
    let (lo, hi) = if stride > 0 {
        (first, last)
    } else {
        (last + 1, first + 1)
    };
    if lo >= hi {
        return Ok(String::new());
    }
    let lo = positions.byte(lo).ok_or(StringAccessError::IndexOutOfRange)?;
    let hi = positions.byte(hi).ok_or(StringAccessError::IndexOutOfRange)?;
    let window = s.get(lo..hi).ok_or(StringAccessError::IndexOutOfRange)?;
    str_slice(window, None, None, step)
}

#[cfg(test)]
mod tests {
    use super::{indexed_str_char_at, indexed_str_len, indexed_str_slice, str_char_at, str_slice};
    use incan_lang::strings::str_len;

    /// Reuse one index for arbitrary signed reads and slices across checkpoint boundaries, with direct access as the
    /// oracle.
    #[test]
    fn cached_scalar_access_preserves_signed_bounds_and_steps() {
        let ascii = "abcefg".repeat(12);
        let unicode = "Aé🙂e\u{301}Z".repeat(12);
        let positions = [0, -65, 33, i64::MAX, 31, -1, 32, i64::MIN, 71, 72];
        for text in ["", ascii.as_str(), unicode.as_str()] {
            let mut cache = Vec::new();
            for position in positions {
                assert_eq!(
                    indexed_str_char_at(text, position, &mut cache),
                    str_char_at(text, position)
                );
                for step in [None, Some(0), Some(1), Some(-1), Some(3), Some(-3)] {
                    for end in [None, Some(-2), Some(65), Some(i64::MAX)] {
                        assert_eq!(
                            indexed_str_slice(text, Some(position), end, step, &mut cache),
                            str_slice(text, Some(position), end, step),
                        );
                    }
                }
            }
            assert_eq!(indexed_str_len(text, &mut cache), str_len(text));
        }
    }
}

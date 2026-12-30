//! A compiler-owned current dictionary, admitted once before checking independently encoded row envelopes.

use super::{Budget, Meta, Stored, admit_written, hash, validate_selectors};
use crate::crumb::row_cursor::{Place, Positioned, Span, at};

/// Proof of one exact reference dictionary and its sole selected record root. It retains schema state only;
/// independently selected row bytes are borrowed for the duration of each check.
pub struct PreparedRecordRoot {
    wire: Vec<u8>,
    root: Stored,
    slot: usize,
}

impl PreparedRecordRoot {
    /// Validate the complete current schema closure once and retain its canonical reference framing. This consumes
    /// no producer payload and does not permit inline, unknown or reordered descriptions on later reads.
    pub fn prepare(supplied: Vec<Meta>, root: &[u8], budget: &mut Budget) -> Result<Self, &'static str> {
        for description in &supplied {
            validate_selectors(description, &[], budget)?;
        }
        let mut dictionary = admit_written(supplied.into_iter().map(|value| (value, false)).collect(), &[], budget)?;
        let slot = dictionary
            .iter()
            .position(|entry| entry.record && entry.key == root)
            .ok_or("missing_description")?;
        let mut wire = Vec::new();
        hash::unsigned(&mut wire, crate::crumb::wide_count(dictionary.len()));
        for entry in &dictionary {
            wire.extend(crate::crumb::row_write::encode_entry(entry).ok_or("invalid_description")?);
        }
        let root = dictionary.swap_remove(slot);
        Ok(Self { wire, root, slot })
    }

    /// Bind one unsealed envelope to the already admitted exact dictionary, then check only its sole root's required
    /// field index. Nested cells remain unopened until their selected typed reader asks for them.
    pub fn admit(&self, data: &[u8], budget: &mut Budget) -> Positioned<()> {
        let mut cursor = Span::new(data, 0);
        let magic = cursor.take(4, budget)?;
        budget.bytes(4).place(0)?;
        if magic != b"CRMB" {
            return Err(at("bad_magic", 0));
        }
        if cursor.length(budget)? != 1 || cursor.length(budget)? != 1 || cursor.byte(budget)? != 0 {
            return Err(at("unsupported_profile", 4));
        }
        let payload = cursor.frame(budget)?;
        let origin = cursor.absolute() - payload.len();
        cursor.finished()?;
        if !payload.starts_with(&self.wire) {
            return Err(at("description_mismatch", origin));
        }
        budget.bytes(self.wire.len()).place(origin)?;
        let mut body = Span::new(&payload[self.wire.len()..], origin + self.wire.len());
        let origin = body.absolute();
        if body.length(budget)? != 1 || body.length(budget)? != self.slot {
            return Err(at("record_index", origin));
        }
        let raw = body.frame(budget)?;
        let offset = body.absolute() - raw.len();
        body.finished()?;
        crate::crumb::row_cells::admit_record_index(&self.root, raw, offset, budget)
    }
}

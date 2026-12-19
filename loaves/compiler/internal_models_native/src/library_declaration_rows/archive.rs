//! A library archive's declaration identity slots. The physical storage restores the original logical Crumb row.

use std::collections::BTreeMap;
use std::ops::Range;

use super::EmittedDeclaration;
use crate::graph_crumb_fields::MAX_GRAPH_RECORD_BYTES;
use crate::library_declaration_cells::{read_length, write_length};

/// Assign an archive-local slot on first use and keep one owned copy of each identity.
#[derive(Default)]
pub(crate) struct DeclarationIdentities {
    slots: BTreeMap<String, usize>,
}

impl DeclarationIdentities {
    /// Store the identity slots and compact payload while leaving the logical Crumb framing intact.
    pub(crate) fn write_row(
        &mut self,
        declaration: &EmittedDeclaration<'_>,
        output: &mut Vec<u8>,
    ) -> Result<(), String> {
        self.write(declaration, output, None)
    }

    /// Omit a byte-equal typed signature already selected by the directory's signature table.
    pub(crate) fn write_implementation(
        &mut self,
        declaration: &EmittedDeclaration<'_>,
        cell: Range<usize>,
        slot: Option<usize>,
        output: &mut Vec<u8>,
    ) -> Result<(), String> {
        let reference = slot.map(|slot| (cell, slot));
        if reference.is_none() {
            write_length(output, 0);
        }
        self.write(declaration, output, reference)
    }

    /// Apply the identity patches and the optional terminal signature reference in physical order.
    fn write(
        &mut self,
        declaration: &EmittedDeclaration<'_>,
        output: &mut Vec<u8>,
        signature: Option<(Range<usize>, usize)>,
    ) -> Result<(), String> {
        let payload = declaration.payload();
        let ranges = declaration.identities()?;
        if let Some((cell, slot)) = &signature {
            let last = ranges.last().ok_or("missing archived declaration identity")?.end;
            let gap = cell
                .start
                .checked_sub(last)
                .ok_or("archived signature overlaps a declaration identity")?;
            write_length(output, slot.checked_add(1).ok_or("archived signature slot overflow")?);
            write_length(output, gap);
        }
        write_length(output, ranges.len());
        let mut previous = 0;
        for range in &ranges {
            let identity = std::str::from_utf8(&payload[range.clone()]).map_err(|error| error.to_string())?;
            let slot = if let Some(&known) = self.slots.get(identity) {
                known
            } else {
                let slot = self.slots.len();
                self.slots.insert(identity.to_owned(), slot);
                slot
            };
            write_length(output, range.start - previous);
            write_length(output, slot);
            previous = range.end;
        }
        previous = 0;
        for range in ranges {
            output.extend_from_slice(&payload[previous..range.start]);
            previous = range.end;
        }
        if let Some((cell, _)) = signature {
            output.extend_from_slice(&payload[previous..cell.start]);
            output.extend_from_slice(&payload[cell.end..]);
        } else {
            output.extend_from_slice(&payload[previous..]);
        }
        Ok(())
    }

    /// Transfer the dictionary to the directory writer in its stable slot order.
    pub(crate) fn into_symbols(self) -> Vec<String> {
        let mut symbols = vec![String::new(); self.slots.len()];
        for (symbol, slot) in self.slots {
            symbols[slot] = symbol;
        }
        symbols
    }
}

/// A signature slot authenticates its bytes before use, whether local or in a shared immutable publication.
pub(crate) trait SignatureSelection {
    /// Borrow the exact cell selected by the admitted archive directory.
    fn select(&self, slot: usize) -> Result<&[u8], String>;
}

impl SignatureSelection for Vec<Vec<u8>> {
    /// Resolve a checked slot into the archive's original inline signature table.
    fn select(&self, slot: usize) -> Result<&[u8], String> {
        self.get(slot)
            .map(Vec::as_slice)
            .ok_or("unknown archived signature slot".into())
    }
}

/// A checked row replacement plan borrowing the authenticated directory and one physical extent.
pub struct ArchivedDeclaration<'a> {
    patches: Vec<(usize, &'a str)>,
    payload: &'a [u8],
    length: usize,
    signature: Option<(usize, &'a [u8])>,
}

impl<'a> ArchivedDeclaration<'a> {
    /// Read and bound the slot patches before allocating the logical row. Each gap is relative to the prior slot.
    pub fn read(mut physical: &'a [u8], symbols: &'a [String]) -> Result<Self, String> {
        Self::read_patches(&mut physical, symbols, None)
    }

    /// Resolve a typed signature slot against the directory already admitted with this declaration's range.
    pub fn read_implementation(
        mut physical: &'a [u8],
        symbols: &'a [String],
        signatures: &'a dyn SignatureSelection,
    ) -> Result<Self, String> {
        let slot = read_length(&mut physical)?;
        let signature = if let Some(slot) = slot.checked_sub(1) {
            Some((read_length(&mut physical)?, signatures.select(slot)?))
        } else {
            None
        };
        Self::read_patches(&mut physical, symbols, signature)
    }

    /// Bind identity and signature patches before allocating the logical row.
    fn read_patches(
        physical: &mut &'a [u8],
        symbols: &'a [String],
        signature: Option<(usize, &'a [u8])>,
    ) -> Result<Self, String> {
        let count = read_length(physical)?;
        if count == 0 || count > physical.len() / 2 {
            return Err("invalid archived declaration identity count".into());
        }
        let mut patches = Vec::with_capacity(count);
        let mut retained = 0usize;
        let mut omitted = 0usize;
        for _ in 0..count {
            let gap = read_length(physical)?;
            let slot = read_length(physical)?;
            let symbol = symbols.get(slot).ok_or("unknown archived declaration identity slot")?;
            retained = retained
                .checked_add(gap)
                .ok_or("archived declaration identity gap overflow")?;
            omitted = omitted
                .checked_add(symbol.len())
                .ok_or("archived declaration size overflow")?;
            patches.push((gap, symbol.as_str()));
        }
        if let Some((gap, cell)) = signature {
            retained = retained.checked_add(gap).ok_or("archived signature offset overflow")?;
            omitted = omitted
                .checked_add(cell.len())
                .ok_or("archived signature size overflow")?;
        }
        let length = physical
            .len()
            .checked_add(omitted)
            .filter(|&bytes| i64::try_from(bytes).is_ok_and(|bytes| bytes <= MAX_GRAPH_RECORD_BYTES))
            .ok_or("archived declaration exceeds its decoded size boundary")?;
        if retained > physical.len() {
            return Err("archived declaration identity refers beyond its payload".into());
        }
        Ok(Self {
            patches,
            payload: *physical,
            length,
            signature,
        })
    }

    /// Report the exact logical payload size for restoring its shared Crumb envelope.
    pub fn payload_len(&self) -> usize {
        self.length
    }

    /// Restore the original text at each slot before the archive reader authenticates the logical bytes.
    pub fn append_to(self, output: &mut Vec<u8>) {
        let mut payload = self.payload;
        for (length, symbol) in self.patches {
            let (before, after) = payload.split_at(length);
            output.extend_from_slice(before);
            output.extend_from_slice(symbol.as_bytes());
            payload = after;
        }
        if let Some((length, signature)) = self.signature {
            let (before, after) = payload.split_at(length);
            output.extend_from_slice(before);
            output.extend_from_slice(signature);
            payload = after;
        }
        output.extend_from_slice(payload);
    }
}

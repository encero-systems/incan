//! A library archive's declaration identity slots. The physical storage restores the original logical Crumb row.

use std::collections::BTreeMap;

use crate::graph_crumb_fields::MAX_GRAPH_RECORD_BYTES;
use crate::library_declaration_cells::{read_length, write_length};

/// Assign an archive-local slot on first use and keep one owned copy of each identity.
#[derive(Default)]
pub struct DeclarationIdentities {
    slots: BTreeMap<String, usize>,
}

impl DeclarationIdentities {
    /// Store the identity slots and compact payload while leaving the logical Crumb framing intact.
    pub fn write_row(&mut self, payload: &[u8], output: &mut Vec<u8>) -> Result<(), String> {
        let ranges = super::emitted_declaration_identities(payload)?;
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
        output.extend_from_slice(&payload[previous..]);
        Ok(())
    }

    /// Transfer the dictionary to the directory writer in its stable slot order.
    pub fn into_symbols(self) -> Vec<String> {
        let mut symbols = vec![String::new(); self.slots.len()];
        for (symbol, slot) in self.slots {
            symbols[slot] = symbol;
        }
        symbols
    }
}

/// A checked row replacement plan borrowing the authenticated directory and one physical extent.
pub struct ArchivedDeclaration<'a> {
    patches: Vec<(usize, &'a str)>,
    payload: &'a [u8],
    length: usize,
}

impl<'a> ArchivedDeclaration<'a> {
    /// Read and bound the slot patches before allocating the logical row. Each gap is relative to the prior slot.
    pub fn read(mut physical: &'a [u8], symbols: &'a [String]) -> Result<Self, String> {
        let count = read_length(&mut physical)?;
        if count == 0 || count > physical.len() / 2 {
            return Err("invalid archived declaration identity count".into());
        }
        let mut patches = Vec::with_capacity(count);
        let mut retained = 0usize;
        let mut omitted = 0usize;
        for _ in 0..count {
            let gap = read_length(&mut physical)?;
            let slot = read_length(&mut physical)?;
            let symbol = symbols.get(slot).ok_or("unknown archived declaration identity slot")?;
            retained = retained
                .checked_add(gap)
                .ok_or("archived declaration identity gap overflow")?;
            omitted = omitted
                .checked_add(symbol.len())
                .ok_or("archived declaration size overflow")?;
            patches.push((gap, symbol.as_str()));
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
            payload: physical,
            length,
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
        output.extend_from_slice(payload);
    }
}

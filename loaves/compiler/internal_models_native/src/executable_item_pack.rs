//! The transport of one namespace's executable items from the compiler to Oven.
//!
//! A pack is the item rows one after another, each after its length as eight little-endian bytes. Each row is one bare
//! item value, which its reader admits under the namespace reader's dictionary, and the namespace directory names it by
//! the SHA-256 of its bytes, so the pack itself carries no other structure. It is never stored: Oven checks each row
//! against the directory and stages it as its own value. The writer and the reader hold a row to the same bound, that
//! of one stored value.

use crate::graph_crumb_fields::MAX_GRAPH_RECORD_BYTES;
use internal_models_bindings::{MappedView, view_bytes};

const LENGTH_BYTES: usize = 8;

/// Whether a row of `length` bytes is one the pack carries: not empty, and within the bound of one stored value.
fn admitted_row_length(length: u64) -> bool {
    length != 0 && i64::try_from(length).is_ok_and(|length| length <= MAX_GRAPH_RECORD_BYTES)
}

/// Join a namespace's item rows into its pack, refusing a row over the byte bound of one stored value.
pub fn encode_executable_item_pack(items: &[Vec<u8>]) -> Result<Vec<u8>, String> {
    let mut pack = Vec::with_capacity(items.iter().map(|item| item.len() + LENGTH_BYTES).sum());
    for item in items {
        let length = u64::try_from(item.len())
            .ok()
            .filter(|length| admitted_row_length(*length))
            .ok_or("executable item exceeds the byte bound of one stored value")?;
        pack.extend_from_slice(&length.to_le_bytes());
        pack.extend_from_slice(item);
    }
    Ok(pack)
}

/// Split a pack into its item rows, refusing a truncated pack or a row over the byte bound of one stored value.
pub fn split_executable_item_pack(pack: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let mut items = Vec::new();
    let mut rest = pack;
    while !rest.is_empty() {
        let (length, tail) = rest
            .split_first_chunk::<LENGTH_BYTES>()
            .ok_or("executable item pack is truncated")?;
        let length = u64::from_le_bytes(*length);
        if !admitted_row_length(length) {
            return Err("executable item exceeds the byte bound of one stored value".into());
        }
        let length = usize::try_from(length).map_err(|_| "executable item pack is truncated")?;
        let item = tail.get(..length).ok_or("executable item pack is truncated")?;
        items.push(item.to_vec());
        rest = &tail[length..];
    }
    Ok(items)
}

/// Copy one item selected from a snapshot, so that it can leave the thread that holds the snapshot's lease.
pub fn executable_item_bytes(view: &MappedView) -> Vec<u8> {
    view_bytes(view)
}

#[cfg(test)]
mod tests {
    use super::{LENGTH_BYTES, encode_executable_item_pack, split_executable_item_pack};
    use crate::graph_crumb_fields::MAX_GRAPH_RECORD_BYTES;

    #[test]
    fn a_pack_returns_its_items_and_refuses_a_truncated_row() -> Result<(), String> {
        let items = vec![b"first".to_vec(), b"second item".to_vec()];
        let pack = encode_executable_item_pack(&items)?;
        assert_eq!(split_executable_item_pack(&pack)?, items);
        assert!(split_executable_item_pack(&pack[..pack.len() - 1]).is_err());
        assert!(encode_executable_item_pack(&[Vec::new()]).is_err());
        Ok(())
    }

    /// A row length the writer refuses is refused by the reader too, at the bound and past it.
    #[test]
    fn the_reader_refuses_every_row_length_the_writer_refuses() -> Result<(), String> {
        let past_bound = u64::try_from(MAX_GRAPH_RECORD_BYTES).map_err(|error| error.to_string())? + 1;
        for length in [0, past_bound, u64::MAX] {
            let mut pack = length.to_le_bytes().to_vec();
            pack.resize(LENGTH_BYTES + 4, 0);
            match split_executable_item_pack(&pack) {
                Err(refused) => assert!(refused.contains("byte bound"), "{length}: {refused}"),
                Ok(_) => return Err(format!("a row of {length} bytes was admitted")),
            }
        }
        Ok(())
    }
}

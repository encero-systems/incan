//! Standard row-read results backed by the shared codec's indexed Crumb projection.

use super::columns::Budget;
use super::row_entry::{RowData, RowRequest};
use super::row_set::{RowRead, allowance, cell_items, finish};
use super::rows::ReadInputs;
use incan_crumb_codec::crumb::row_cursor::at;
use incan_crumb_codec::crumb::row_list::IndexedRowList as IndexedCells;

/// Own one authenticated byte backing and the list offsets admitted by the shared Crumb codec.
pub struct IndexedRowList(IndexedCells<RowData>);

impl RowRequest {
    /// Validate one exact unsealed envelope and admit the required list directory without reading sibling rows.
    pub fn index_record_list(&self, root: &[u8], record: &[u8], list: &[u8]) -> Result<IndexedRowList, RowRead> {
        let (bytes, elements, depth) = self.allowance;
        let mut budget = Budget::new(bytes, elements, depth);
        let result = (|| {
            let supplied = self
                .supplied_descriptions(true)
                .ok_or_else(|| at("invalid_description", 0))?;
            let inputs = ReadInputs {
                supplied: &supplied,
                encoded_descriptions: Some((&self.supplied, &supplied)),
                kinds: &self.kinds,
                require_sealed: self.require_sealed,
                exact: self.exact,
            };
            IndexedCells::open(self.data.clone(), &inputs, root, record, list, &mut budget).map(IndexedRowList)
        })();
        result.map_err(|why| finish(Err(why), (bytes, elements), &budget))
    }
}

impl IndexedRowList {
    /// Number of exact element addresses in the validated directory.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether this directory has any element addresses.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Index another list in the same record behind the same admitted backing and dictionary.
    pub fn index_sibling(&self, list: &[u8], bytes: i64, elements: i64, depth: i64) -> Result<Self, RowRead> {
        let (limits, mut budget) = allowance(bytes, elements, depth);
        self.0
            .index_sibling(list, &mut budget)
            .map(Self)
            .map_err(|why| finish(Err(why), limits, &budget))
    }

    /// Restore one field of the root or nested record under the caller's remaining allowance.
    pub fn read_field(&self, nested: bool, identity: &[u8], bytes: i64, elements: i64, depth: i64) -> RowRead {
        let (limits, mut budget) = allowance(bytes, elements, depth);
        let result = self
            .0
            .read_field(nested, identity, &mut budget)
            .and_then(|(node, value, origin)| cell_items(&node, &value, self.0.dictionary(), origin));
        finish(result, limits, &budget)
    }

    /// Restore one field of a list record without reopening its sibling elements.
    pub fn read_item_field(&self, position: usize, identity: &[u8], bytes: i64, elements: i64, depth: i64) -> RowRead {
        let (limits, mut budget) = allowance(bytes, elements, depth);
        let result = self
            .0
            .read_item_field(position, identity, &mut budget)
            .and_then(|(node, value, origin)| cell_items(&node, &value, self.0.dictionary(), origin));
        finish(result, limits, &budget)
    }

    /// Restore one element directly through its two offsets, without opening sibling cells.
    pub fn read_item(&self, position: usize, bytes: i64, elements: i64, depth: i64) -> RowRead {
        let (limits, mut budget) = allowance(bytes, elements, depth);
        let result = self
            .0
            .read_item(position, &mut budget)
            .and_then(|(node, value, origin)| cell_items(node, &value, self.0.dictionary(), origin));
        finish(result, limits, &budget)
    }
}

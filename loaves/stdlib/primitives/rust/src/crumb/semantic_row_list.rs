//! Indexed reads inside one unsealed record whose immutable bytes the caller has independently authenticated.

use std::ops::Range;
use std::sync::Arc;

use super::columns::Budget;
use super::hash::{Node, closed_selector_charged};
use super::row_cells::{cell, read_selected, select_field};
use super::row_cursor::{CellIndexLocation, Place, Positioned, Span, at, read_index};
use super::row_entry::{RowData, RowRequest};
use super::row_set::{RowRead, allowance, cell_items, finish};
use super::rows::{ReadInputs, Stored, read_envelope};

/// One required list nested in a required record field. Opening the directory reads its offsets and schemas.
/// The caller retains the mapped backing and authenticates its bytes before using this projection.
pub struct IndexedRowList {
    data: RowData,
    dictionary: Arc<[Stored]>,
    root: RecordLocation,
    nested: RecordLocation,
    index: CellIndexLocation,
    element: Node,
}

/// A checked row extent and its matching description in the admitted reference dictionary.
#[derive(Clone)]
struct RecordLocation {
    range: Range<usize>,
    slot: usize,
}

impl RowRequest {
    /// Validate one exact unsealed envelope against its complete referenced dictionary and retain a list directory.
    /// The caller must authenticate the immutable envelope. Only requested fields and list items are decoded.
    pub fn index_record_list(&self, root: &[u8], record: &[u8], list: &[u8]) -> Result<IndexedRowList, RowRead> {
        let (bytes, elements, depth) = self.allowance;
        let mut budget = Budget::new(bytes, elements, depth);
        self.open_record_list(root, record, list, &mut budget)
            .map_err(|why| finish(Err(why), (bytes, elements), &budget))
    }

    /// Address the nested list as a Crumb cell, sharing the envelope parser and checked offset-table rules.
    fn open_record_list(
        &self,
        root: &[u8],
        record: &[u8],
        list: &[u8],
        budget: &mut Budget,
    ) -> Positioned<IndexedRowList> {
        if !self.exact || self.require_sealed {
            return Err(at("unsupported_profile", 6));
        }
        let supplied = self
            .supplied_descriptions(true)
            .ok_or_else(|| at("invalid_description", 0))?;
        let inputs = ReadInputs {
            supplied: &supplied,
            encoded_descriptions: Some((&self.supplied, &supplied)),
            kinds: &self.kinds,
            require_sealed: false,
            exact: true,
        };
        let backing = self.data.as_ref();
        let (dictionary, mut body, sealed, _) = read_envelope(backing, &inputs, budget)?;
        if sealed {
            return Err(at("unsupported_profile", 6));
        }
        if dictionary.len() != supplied.len() || dictionary.iter().any(|entry| entry.supplied.is_none()) {
            return Err(at("invalid_description", 0));
        }
        let outer = root_record(&mut body, &dictionary, root, budget)?;
        let nested = nested_record(backing, &dictionary, &outer, record, budget)?;
        let (index, element) = locate_list(backing, &dictionary, &nested, list, budget)?;
        Ok(IndexedRowList {
            data: self.data.clone(),
            dictionary,
            root: outer,
            nested,
            index,
            element,
        })
    }
}

/// Validate the sole root selector and frame extent before opening any selected field.
fn root_record(
    cursor: &mut Span<'_>,
    dictionary: &[Stored],
    root: &[u8],
    budget: &mut Budget,
) -> Positioned<RecordLocation> {
    let origin = cursor.absolute();
    if cursor.length(budget)? != 1 {
        return Err(at("record_index", origin));
    }
    let slot = cursor.length(budget)?;
    if !dictionary
        .get(slot)
        .is_some_and(|entry| entry.record && entry.key == root)
    {
        return Err(at("description_index", origin));
    }
    let raw = cursor.frame(budget)?;
    let end = cursor.absolute();
    cursor.finished()?;
    Ok(RecordLocation {
        range: end - raw.len()..end,
        slot,
    })
}

/// Resolve the nested record's own closed selector before interpreting its list field.
fn nested_record(
    backing: &[u8],
    dictionary: &[Stored],
    outer: &RecordLocation,
    identity: &[u8],
    budget: &mut Budget,
) -> Positioned<RecordLocation> {
    let field = select_field(
        &dictionary[outer.slot],
        &backing[outer.range.clone()],
        outer.range.start,
        identity,
        budget,
    )?;
    let (cell, origin) = required_cell(&field, identity, outer.range.start)?;
    let key = closed_selector_charged(&field.field.storage, budget).place(origin)?;
    let slot = dictionary
        .iter()
        .position(|entry| entry.record && entry.key == key)
        .ok_or_else(|| at("invalid_selector", origin).in_field(identity))?;
    Ok(RecordLocation {
        range: origin..origin + cell.len(),
        slot,
    })
}

/// Admit a list directory under an already checked record and shared schema dictionary.
fn locate_list(
    backing: &[u8],
    dictionary: &[Stored],
    nested: &RecordLocation,
    list: &[u8],
    budget: &mut Budget,
) -> Positioned<(CellIndexLocation, Node)> {
    let row = select_field(
        &dictionary[nested.slot],
        &backing[nested.range.clone()],
        nested.range.start,
        list,
        budget,
    )?;
    let (raw, origin) = required_cell(&row, list, nested.range.start)?;
    let Node::Container(kind, arguments) = &row.field.storage else {
        return Err(at("invalid_selector", origin).in_field(list));
    };
    let [element] = arguments.as_slice() else {
        return Err(at("invalid_selector", origin).in_field(list));
    };
    if kind != "list" {
        return Err(at("invalid_selector", origin).in_field(list));
    }
    let mut cursor = Span::new(raw, origin);
    let count = cursor.length(budget)?;
    let index = read_index(&mut cursor, count, budget)?.location();
    Ok((index, element.clone()))
}

/// An indexed path can pass only through required cells because absence changes the typed storage.
fn required_cell<'a>(
    selected: &super::row_cells::Selected<'a>,
    identity: &[u8],
    origin: usize,
) -> Positioned<(&'a [u8], usize)> {
    if selected.field.absent != 'r' {
        return Err(at("invalid_selector", origin).in_field(identity));
    }
    selected
        .cell
        .ok_or_else(|| at("missing_field", origin).in_field(identity))
}

impl IndexedRowList {
    /// Number of exact element addresses in the validated directory.
    pub fn len(&self) -> usize {
        self.index.count()
    }

    /// Whether this directory has any element addresses.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Index another list in the same record behind the same admitted backing and dictionary.
    pub fn index_sibling(&self, list: &[u8], bytes: i64, elements: i64, depth: i64) -> Result<Self, RowRead> {
        let (limits, mut budget) = allowance(bytes, elements, depth);
        let (index, element) = locate_list(self.data.as_ref(), &self.dictionary, &self.nested, list, &mut budget)
            .map_err(|why| finish(Err(why), limits, &budget))?;
        Ok(Self {
            data: self.data.clone(),
            dictionary: Arc::clone(&self.dictionary),
            root: self.root.clone(),
            nested: self.nested.clone(),
            index,
            element,
        })
    }

    /// Restore one field of the root or nested record under the caller's remaining allowance.
    pub fn read_field(&self, nested: bool, identity: &[u8], bytes: i64, elements: i64, depth: i64) -> RowRead {
        let (limits, mut budget) = allowance(bytes, elements, depth);
        let location = if nested { &self.nested } else { &self.root };
        let origin = location.range.start;
        let result = read_known_field(
            &self.dictionary,
            location.slot,
            &self.data.as_ref()[location.range.clone()],
            origin,
            identity,
            &mut budget,
        );
        finish(result, limits, &budget)
    }

    /// Restore a selected field of one list record without opening another element or the record's sibling fields.
    pub fn read_item_field(&self, position: usize, identity: &[u8], bytes: i64, elements: i64, depth: i64) -> RowRead {
        let (limits, mut budget) = allowance(bytes, elements, depth);
        let result = self
            .index
            .within(self.data.as_ref())
            .selected(position, &mut budget)
            .and_then(|(raw, origin)| {
                let root = closed_selector_charged(&self.element, &mut budget).place(origin)?;
                let slot = self
                    .dictionary
                    .iter()
                    .position(|entry| entry.record && entry.key == root)
                    .ok_or_else(|| at("invalid_selector", origin).in_field(identity))?;
                read_known_field(&self.dictionary, slot, raw, origin, identity, &mut budget)
            });
        finish(result, limits, &budget)
    }

    /// Restore one element directly through its two offsets, without opening sibling cells.
    pub fn read_item(&self, position: usize, bytes: i64, elements: i64, depth: i64) -> RowRead {
        let (limits, mut budget) = allowance(bytes, elements, depth);
        let result = self
            .index
            .within(self.data.as_ref())
            .selected(position, &mut budget)
            .and_then(|(raw, origin)| {
                let value = cell(&self.element, raw, origin, &self.dictionary, None, &mut budget)?;
                cell_items(&self.element, &value, &self.dictionary, origin)
            });
        finish(result, limits, &budget)
    }
}

/// Read one field under the same schema and span rules for a selected parent or list item.
fn read_known_field(
    dictionary: &[Stored],
    slot: usize,
    data: &[u8],
    origin: usize,
    identity: &[u8],
    budget: &mut Budget,
) -> Positioned<RowRead> {
    let field = select_field(&dictionary[slot], data, origin, identity, budget)?;
    let value = read_selected(&field, identity, dictionary, budget)?;
    cell_items(&field.field.storage, &value, dictionary, origin)
}

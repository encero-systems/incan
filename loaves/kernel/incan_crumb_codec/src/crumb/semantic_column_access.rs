//! Native access to one `crumb-columns/1` envelope (`specs/comic/spec/columns-v1.md`) for producers that build a
//! large record set one row at a time and readers that need a few records of it.
//!
//! The writer keeps each column in a compact form while rows arrive: a dictionary column holds each distinct key once
//! with one ordinal per row, a number column the numbers, a boolean column one byte per row. At the end it sorts each
//! dictionary once and writes one column at a time, so no column ever exists as a list of logical values. Its block
//! encodings are fixed: dictionary codes for strings and binaries, frame-of-reference packing for unsigned integers,
//! runs for booleans, and the empty indexed block the profile requires where a block stores nothing. The same rows
//! therefore always produce the same bytes, which equal what the shared column writer produces for those choices.
//!
//! The reader admits the envelope header, the description dictionary, the row-prefix and group tables, and every
//! group's column, dictionary-restart and block directories when it opens. It reads cell bytes only on request: a
//! point read decodes one block, and resolves a dictionary code through its sixteen-key restart without reconstructing
//! earlier keys. A column scan admits that whole column, its dictionary membership and every block, exactly as the
//! complete-envelope reader does. The view keeps byte ranges rather than borrowed slices, so its owner may hold the
//! bytes as an owned buffer or a mapping and pass them to every read.

use std::collections::HashMap;
use std::ops::Range;

use super::blocks::{self, CellType};
use super::columns::{self, Budget, Cursor, KeyType, Refused};
use super::hash::{self, Value};
use super::row_write;
use super::rows::{self, Meta, Stored};
use crate::crumb::{recorded_length, wide_count};

/// Rows per column block, a rule of the profile rather than a tuning choice.
const BLOCK_ROWS: usize = 256;

/// The row ordinal a dictionary column records for an absent value.
const ABSENT: u32 = u32::MAX;

/// One column under construction, using a dictionary or bounded pending block and encoded bytes.
pub enum ColumnBuilder {
    /// Strings or binaries: each distinct key once, and each row's first-use ordinal.
    Keys {
        text: bool,
        ordinals: HashMap<Box<[u8]>, u32>,
        rows: Vec<u32>,
    },
    /// Packed frame-of-reference integer blocks.
    Numbers { width: usize, packed: PackedRows<u64> },
    /// Run-coded flag blocks.
    Flags(PackedRows<bool>),
    /// Indexed blocks of already encoded typed cells.
    Typed(PackedRows<Vec<u8>>),
}

/// Keep up to one pending block and the encoded bytes of completed blocks.
pub struct PackedRows<T> {
    absent: char,
    rows: usize,
    pending: Vec<Option<T>>,
    blocks: Vec<Vec<u8>>,
}

impl<T> PackedRows<T> {
    /// Start a column under one known absence policy.
    fn new(absent: char) -> Self {
        Self {
            absent,
            rows: 0,
            pending: Vec::new(),
            blocks: Vec::new(),
        }
    }

    /// Append one row and emit a complete block as it fills.
    fn push(&mut self, value: Option<T>, encode: impl FnOnce(char, &[Option<T>]) -> Option<Vec<u8>>) -> Option<()> {
        if self.absent == 'r' && value.is_none() {
            return None;
        }
        self.pending.push(value);
        self.rows += 1;
        if self.pending.len() == BLOCK_ROWS {
            self.flush(encode)?;
        }
        Some(())
    }

    /// Emit and release the logical values of the pending block.
    fn flush(&mut self, encode: impl FnOnce(char, &[Option<T>]) -> Option<Vec<u8>>) -> Option<()> {
        if !self.pending.is_empty() {
            self.blocks.push(encode(self.absent, &self.pending)?);
            self.pending.clear();
        }
        Some(())
    }

    /// Finish the last partial block after verifying its absence policy.
    fn finish(
        mut self,
        absent: char,
        encode: impl FnOnce(char, &[Option<T>]) -> Option<Vec<u8>>,
    ) -> Option<Vec<Vec<u8>>> {
        if self.absent != absent {
            return None;
        }
        self.flush(encode)?;
        Some(self.blocks)
    }
}

impl ColumnBuilder {
    /// Start a dictionary, integer, flag or typed column with a known absence policy.
    pub fn new(storage: &str, optional: bool) -> Self {
        let absent = if optional { 'n' } else { 'r' };
        match storage {
            "string" | "binary" => Self::Keys {
                text: storage == "string",
                ordinals: HashMap::new(),
                rows: Vec::new(),
            },
            "boolean" => Self::Flags(PackedRows::new(absent)),
            _ => match columns::key_type(storage) {
                Some(KeyType::Integer(false, width)) if width <= 8 => Self::Numbers {
                    width,
                    packed: PackedRows::new(absent),
                },
                _ => Self::Typed(PackedRows::new(absent)),
            },
        }
    }

    /// Start an indexed typed column even when its declared cell is scalar.
    pub fn indexed() -> Self {
        Self::Typed(PackedRows::new('r'))
    }

    /// The number of rows pushed so far.
    pub fn len(&self) -> usize {
        match self {
            Self::Keys { rows, .. } => rows.len(),
            Self::Numbers { packed, .. } => packed.rows,
            Self::Flags(packed) => packed.rows,
            Self::Typed(packed) => packed.rows,
        }
    }

    /// The first-use ordinal of a key already in a dictionary column.
    pub fn ordinal(&self, key: &[u8]) -> Option<u32> {
        match self {
            Self::Keys { ordinals, .. } => ordinals.get(key).copied(),
            _ => None,
        }
    }

    /// Append a scalar or explicit absence to the specialized scalar builder.
    pub fn push(&mut self, value: Value) -> Option<()> {
        let value = column_value(value);
        match (self, value) {
            (Self::Keys { rows, .. }, None) => rows.push(ABSENT),
            (
                Self::Keys {
                    text: true,
                    ordinals,
                    rows,
                },
                Some(Value::Text(text)),
            ) => {
                rows.push(intern(ordinals, text.as_bytes())?);
            }
            (
                Self::Keys {
                    text: false,
                    ordinals,
                    rows,
                },
                Some(Value::Binary(data)),
            ) => {
                rows.push(intern(ordinals, data.as_ref())?);
            }
            (Self::Numbers { width, packed }, None) => {
                packed.push(None, |absent, block| numbers(absent, block, *width))?;
            }
            (Self::Numbers { width, packed }, Some(Value::Integer(false, number))) => {
                let number = u64::try_from(number).ok()?;
                if *width < 8 && number >> (*width * 8) != 0 {
                    return None;
                }
                packed.push(Some(number), |absent, block| numbers(absent, block, *width))?;
            }
            (Self::Flags(packed), None) => packed.push(None, flags)?,
            (Self::Flags(packed), Some(Value::Boolean(flag))) => packed.push(Some(flag), flags)?,
            _ => return None,
        }
        Some(())
    }

    /// Encode a nested value under its admitted cell type before retaining it in the column.
    pub fn push_typed(&mut self, value: Value, node: &CellType, dictionary: &[Stored]) -> Option<()> {
        let Self::Typed(packed) = self else { return None };
        let stored = blocks::stored_type(node, packed.absent)?;
        let value = if packed.absent == 'r' {
            Some(value)
        } else {
            column_value(value)
        };
        let encoded = match value {
            Some(value) => Some(blocks::write_cell(&stored, &value, dictionary)?),
            None => None,
        };
        packed.push(encoded, typed)
    }

    /// Write the complete column with the shared dictionary or the packed block directory.
    pub fn write(self, stored: &CellType, absent: char) -> Option<Vec<u8>> {
        if !matches!(absent, 'r' | 'n') || self.len() == 0 {
            return None;
        }
        let mut output = vec![0];
        let blocks = match (self, stored) {
            (Self::Keys { text, ordinals, rows }, CellType::Text | CellType::Binary)
                if text == matches!(stored, CellType::Text) =>
            {
                write_keys(&mut output, ordinals, &rows, absent)?
            }
            (Self::Numbers { width, packed }, CellType::Integer(false, declared)) if width == *declared => {
                packed.finish(absent, |absent, block| numbers(absent, block, width))?
            }
            (Self::Flags(packed), CellType::Boolean) => packed.finish(absent, flags)?,
            (Self::Typed(packed), _) => packed.finish(absent, typed)?,
            _ => return None,
        };
        output.extend(columns::indexed(&blocks));
        Some(output)
    }
}

/// Remove a column's outer optional layer.
fn column_value(value: Value) -> Option<Value> {
    match value {
        Value::Absent => None,
        Value::Some(inner) => Some(*inner),
        value => Some(value),
    }
}

/// Sort distinct keys once and remap the first-use ordinals to packed dictionary codes.
fn write_keys(
    output: &mut Vec<u8>,
    ordinals: HashMap<Box<[u8]>, u32>,
    rows: &[u32],
    absent: char,
) -> Option<Vec<Vec<u8>>> {
    let mut keys: Vec<(Box<[u8]>, u32)> = ordinals.into_iter().collect();
    keys.sort_unstable();
    let mut codes = vec![0u64; keys.len()];
    for (code, (_, ordinal)) in keys.iter().enumerate() {
        codes[usize::try_from(*ordinal).ok()?] = u64::try_from(code).ok()?;
    }
    if !keys.is_empty() {
        output[0] = 1;
        hash::frame(output, &dictionary(&keys));
    }
    let width = bit_length(keys.len().saturating_sub(1));
    let present = |row: &u32| *row != ABSENT;
    rows.chunks(BLOCK_ROWS)
        .map(|block| {
            let stored = block
                .iter()
                .filter(|row| present(row))
                .map(|row| usize::try_from(*row).ok().and_then(|row| codes.get(row).copied()))
                .collect::<Option<Vec<_>>>()?;
            let mut payload = Vec::new();
            hash::unsigned(&mut payload, wide_count(width));
            payload.extend(pack(width, stored.into_iter())?);
            write_block(absent, block, present, 4, payload)
        })
        .collect()
}

/// Pack one integer block using the minimum stored value as its base.
fn numbers(absent: char, block: &[Option<u64>], width: usize) -> Option<Vec<u8>> {
    let base = block.iter().flatten().copied().min().unwrap_or(0);
    let maximum = block.iter().flatten().map(|value| value - base).max().unwrap_or(0);
    let bits = bit_length_u64(maximum);
    let mut payload = Vec::new();
    hash::frame(&mut payload, &base.to_le_bytes()[..width]);
    hash::unsigned(&mut payload, wide_count(bits));
    payload.extend(pack(bits, block.iter().flatten().map(|value| value - base))?);
    write_block(absent, block, Option::is_some, 1, payload)
}

/// Coalesce adjacent present flags into runs in one block.
fn flags(absent: char, block: &[Option<bool>]) -> Option<Vec<u8>> {
    let mut runs: Vec<(usize, bool)> = Vec::new();
    for &flag in block.iter().flatten() {
        match runs.last_mut() {
            Some((length, last)) if *last == flag => *length += 1,
            _ => runs.push((1, flag)),
        }
    }
    let mut payload = Vec::new();
    hash::unsigned(&mut payload, wide_count(runs.len()));
    for (length, flag) in runs {
        hash::unsigned(&mut payload, wide_count(length));
        hash::frame(&mut payload, &[u8::from(flag)]);
    }
    write_block(absent, block, Option::is_some, 3, payload)
}

/// Frame the indexed typed cells of one block without copying their logical values.
fn typed(absent: char, block: &[Option<Vec<u8>>]) -> Option<Vec<u8>> {
    let cells: Vec<&[u8]> = block.iter().flatten().map(Vec::as_slice).collect();
    write_block(absent, block, Option::is_some, 0, columns::indexed(&cells))
}

/// Add a key to a dictionary column, returning its first-use ordinal.
fn intern(ordinals: &mut HashMap<Box<[u8]>, u32>, key: &[u8]) -> Option<u32> {
    if let Some(ordinal) = ordinals.get(key) {
        return Some(*ordinal);
    }
    let ordinal = u32::try_from(ordinals.len())
        .ok()
        .filter(|ordinal| *ordinal != ABSENT)?;
    ordinals.insert(key.into(), ordinal);
    Some(ordinal)
}

/// The shared column dictionary of sorted distinct keys: each entry its longest common prefix with the previous key
/// and the rest, restarting with a complete key every sixteen keys.
fn dictionary(keys: &[(Box<[u8]>, u32)]) -> Vec<u8> {
    let mut chunks: Vec<Vec<u8>> = Vec::with_capacity(keys.len().div_ceil(16));
    for (index, (key, _)) in keys.iter().enumerate() {
        if index % 16 == 0 {
            chunks.push(Vec::new());
        }
        let prefix = if index % 16 == 0 {
            0
        } else {
            let before = &keys[index - 1].0;
            before
                .iter()
                .zip(key.iter())
                .take_while(|(left, right)| left == right)
                .count()
        };
        if let Some(chunk) = chunks.last_mut() {
            hash::unsigned(chunk, wide_count(prefix));
            hash::frame(chunk, &key[prefix..]);
        }
    }
    let mut output = Vec::new();
    hash::unsigned(&mut output, wide_count(keys.len()));
    hash::frame(&mut output, &columns::indexed(&chunks));
    output
}

/// One block: its presence bitmap under a `none` absence policy, then its encoding, or the empty indexed encoding
/// the profile requires when the block stores no value.
fn write_block<T>(
    absent: char,
    block: &[T],
    present: impl Fn(&T) -> bool,
    encoding: u8,
    payload: Vec<u8>,
) -> Option<Vec<u8>> {
    let mut output = Vec::new();
    let mut stored = 0usize;
    if absent == 'r' {
        if !block.iter().all(&present) {
            return None;
        }
        stored = block.len();
    } else {
        let mut bitmap = vec![0u8; block.len().div_ceil(8)];
        for (index, row) in block.iter().enumerate() {
            if present(row) {
                bitmap[index / 8] |= 1 << (index % 8);
                stored += 1;
            }
        }
        output.extend(bitmap);
    }
    if stored == 0 {
        output.extend([0, 1, 0]);
    } else {
        hash::unsigned(&mut output, u128::from(encoding));
        output.extend(payload);
    }
    Some(output)
}

/// Pack values low bit first at exactly `width` bits each, with zero final padding.
fn pack(width: usize, values: impl Iterator<Item = u64>) -> Option<Vec<u8>> {
    let mut output = Vec::new();
    let (mut buffer, mut bits) = (0u128, 0usize);
    for value in values {
        if bit_length_u64(value) > width {
            return None;
        }
        buffer |= u128::from(value) << bits;
        bits += width;
        while bits >= 8 {
            output.push(buffer.to_le_bytes()[0]);
            buffer >>= 8;
            bits -= 8;
        }
    }
    if bits > 0 {
        output.push(buffer.to_le_bytes()[0]);
    }
    Some(output)
}

/// The exact bit length of a dictionary's largest code.
fn bit_length(value: usize) -> usize {
    bit_length_u64(u64::try_from(value).unwrap_or(u64::MAX))
}

/// The exact bit length of an unsigned number; zero needs none.
fn bit_length_u64(value: u64) -> usize {
    usize::try_from(u64::BITS - value.leading_zeros()).unwrap_or(64)
}

/// Write one unsealed envelope with referenced or inline descriptions and the pinned block encodings.
///
/// `dictionary` must already be in selector order with distinct selectors. Each group names a dictionary slot and
/// carries one column per record field, in field-identity order, all with the same positive row count; adjacent
/// groups must not share a slot. Columns are encoded and released one at a time. A column that does not fit its
/// declared field type, or an absent value in a required field, refuses the whole write.
pub fn write_envelope(dictionary: &[Stored], groups: Vec<(usize, Vec<ColumnBuilder>)>) -> Option<Vec<u8>> {
    if dictionary
        .windows(2)
        .any(|pair| hash::hex_string(&pair[0].key) >= hash::hex_string(&pair[1].key))
        || groups.windows(2).any(|pair| pair[0].0 == pair[1].0)
    {
        return None;
    }
    let mut body = Vec::new();
    hash::unsigned(&mut body, wide_count(dictionary.len()));
    for entry in dictionary {
        body.extend(row_write::encode_entry(entry)?);
    }
    let rows: Vec<usize> = groups
        .iter()
        .map(|(_, columns)| columns.first().map_or(0, ColumnBuilder::len))
        .collect();
    let total = rows.iter().sum::<usize>();
    hash::unsigned(&mut body, wide_count(total));
    hash::unsigned(&mut body, wide_count(groups.len()));
    let width = columns::offset_width(total);
    body.push(u8::try_from(width).ok()?);
    body.extend_from_slice(&0u64.to_le_bytes()[..width]);
    let mut end = 0usize;
    for count in &rows {
        end += count;
        body.extend_from_slice(&recorded_length(end).to_le_bytes()[..width]);
    }
    let mut written = Vec::with_capacity(groups.len());
    for ((slot, columns), count) in groups.into_iter().zip(rows) {
        written.push(write_group(slot, columns, count, dictionary)?);
    }
    body.extend(columns::indexed(&written));
    drop(written);
    let mut output = b"CRMB\x02\x01\x00".to_vec();
    hash::frame(&mut output, &body);
    Some(output)
}

/// Write one group: its description slot, then its field columns behind their offset table.
fn write_group(slot: usize, builders: Vec<ColumnBuilder>, rows: usize, dictionary: &[Stored]) -> Option<Vec<u8>> {
    let entry = dictionary.get(slot).filter(|entry| entry.record)?;
    if rows == 0 || builders.len() != entry.fields.len() {
        return None;
    }
    let mut cells = Vec::with_capacity(builders.len());
    for (field, builder) in entry.fields.iter().zip(builders) {
        let node = blocks::from_node(&field.storage)?;
        let stored = blocks::stored_type(&node, field.absent)?;
        if builder.len() != rows {
            return None;
        }
        cells.push(builder.write(&stored, field.absent)?);
    }
    let mut output = Vec::new();
    hash::unsigned(&mut output, wide_count(slot));
    output.extend(columns::indexed(&cells));
    Some(output)
}

/// An opened envelope: its admitted descriptions and the checked directories of every group.
pub struct ColumnView {
    dictionary: Vec<Stored>,
    groups: Vec<GroupView>,
}

/// One group's description slot, row count and column directories.
pub struct GroupView {
    slot: usize,
    rows: usize,
    columns: Vec<ColumnRange>,
}

/// One column's type, its complete byte range, its dictionary restarts and its block directory.
struct ColumnRange {
    node: CellType,
    absent: char,
    whole: Range<usize>,
    keys: Option<KeyRestarts>,
    table: Range<usize>,
    width: usize,
    blocks: Range<usize>,
}

/// A column dictionary's key type and count, its restart table and its key entries.
struct KeyRestarts {
    key_type: KeyType,
    count: usize,
    table: Range<usize>,
    width: usize,
    entries: Range<usize>,
}

impl GroupView {
    /// The group's description slot in the envelope dictionary.
    pub fn slot(&self) -> usize {
        self.slot
    }

    /// The group's logical row count.
    pub fn rows(&self) -> usize {
        self.rows
    }
}

impl ColumnView {
    /// Admit the envelope occupying all of `data` and check every directory, without reading a cell.
    ///
    /// Inline and caller-`supplied` descriptions are admitted as the complete-envelope reader admits them. A sealed
    /// envelope is refused: a seal can only be verified by reading every value, which this reader does not do.
    pub fn open(data: &[u8], supplied: &[Meta], budget: &mut Budget) -> Result<Self, Refused> {
        let mut cursor = Cursor::new(data);
        if cursor.take(4, budget)? != b"CRMB" {
            return Err("bad_magic");
        }
        if (cursor.length(budget)?, cursor.length(budget)?) != (2, 1) {
            return Err("unsupported_profile");
        }
        match cursor.byte(budget)? {
            0 => {}
            1 => return Err("seal_required"),
            _ => return Err("reserved_flags"),
        }
        let payload = cursor.frame(budget)?;
        cursor.finished()?;
        let mut body = Cursor::new(payload);
        let dictionary = rows::read_dictionary(&mut body, supplied, budget)?;
        let rows = body.length(budget)?;
        let count = body.length(budget)?;
        budget.elements(rows)?;
        if (rows == 0) != (count == 0) || count > rows {
            return Err("invalid_offsets");
        }
        let prefixes = strict_table(&mut body, count, budget)?;
        let ends = strict_table(&mut body, count, budget)?;
        if prefixes[count] != rows {
            return Err("invalid_offsets");
        }
        let area = body.take(ends[count], budget)?;
        body.finished()?;
        let mut groups: Vec<GroupView> = Vec::with_capacity(count);
        for index in 0..count {
            let raw = area.get(ends[index]..ends[index + 1]).ok_or("invalid_offsets")?;
            let group = open_group(data, raw, prefixes[index + 1] - prefixes[index], &dictionary, budget)?;
            if groups.last().is_some_and(|previous| previous.slot == group.slot) {
                return Err("nonmaximal_group");
            }
            groups.push(group);
        }
        Ok(Self { dictionary, groups })
    }

    /// The admitted descriptions in selector order.
    pub fn dictionary(&self) -> &[Stored] {
        &self.dictionary
    }

    /// The groups in envelope order.
    pub fn groups(&self) -> &[GroupView] {
        &self.groups
    }

    /// Admit one selected block. Dictionary blocks validate all codes before any selected key is exposed.
    fn read_block(
        &self,
        data: &[u8],
        group: usize,
        column: usize,
        block: usize,
        budget: &mut Budget,
    ) -> Result<PointBlock, Refused> {
        let view = self.groups.get(group).ok_or("description_index")?;
        let range = view.columns.get(column).ok_or("description_index")?;
        let logical = view
            .rows
            .checked_sub(block * BLOCK_ROWS)
            .ok_or("invalid_offsets")?
            .min(BLOCK_ROWS);
        let raw = block_bytes(data, range, block, budget)?;
        let mut cursor = Cursor::new(raw);
        let presence = cursor.take(if range.absent == 'r' { 0 } else { logical.div_ceil(8) }, budget)?;
        let encoding = cursor.length(budget)?;
        if matches!(encoding, 4 | 5) {
            let keys = range.keys.as_ref().ok_or("missing_dictionary")?;
            return dictionary_codes(presence, logical, &mut cursor, keys.count, encoding, budget)
                .map(PointBlock::Codes);
        }
        let (_, values) = blocks::read_block(
            &range.node,
            range.absent,
            logical_rows(logical)?,
            raw,
            None,
            &self.dictionary,
            budget,
        )?
        .ok_or("__unsupported__")?;
        Ok(PointBlock::Values(values))
    }

    /// Admit one complete column, its dictionary membership and every block, returning every logical value in row
    /// order.
    pub fn column(&self, data: &[u8], group: usize, column: usize, budget: &mut Budget) -> Result<Vec<Value>, Refused> {
        let view = self.groups.get(group).ok_or("description_index")?;
        let range = view.columns.get(column).ok_or("description_index")?;
        let raw = data.get(range.whole.clone()).ok_or("invalid_offsets")?;
        let (_, values) = blocks::read_column(&range.node, range.absent, view.rows, raw, &self.dictionary, budget)?
            .ok_or("__unsupported__")?;
        Ok(values)
    }
}

/// Keep only admitted blocks and dictionary restarts encountered by one point request.
#[derive(Default)]
pub struct PointRead {
    blocks: HashMap<(usize, usize, usize), PointBlock>,
    keys: HashMap<(usize, usize, usize), Vec<Value>>,
}

/// A touched block as logical cells or codes whose keys can still be resolved on demand.
enum PointBlock {
    Values(Vec<Value>),
    Codes(Vec<Option<usize>>),
}

impl PointRead {
    /// Read the requested row, admitting its block and resolving its dictionary restart once per request.
    pub fn cell(
        &mut self,
        view: &ColumnView,
        data: &[u8],
        group: usize,
        column: usize,
        row: usize,
        budget: &mut Budget,
    ) -> Result<Value, Refused> {
        use std::collections::hash_map::Entry;
        let block = match self.blocks.entry((group, column, row / BLOCK_ROWS)) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(view.read_block(data, group, column, row / BLOCK_ROWS, budget)?),
        };
        let position = row % BLOCK_ROWS;
        match block {
            PointBlock::Values(values) => values.get(position).cloned().ok_or("invalid_offsets"),
            PointBlock::Codes(codes) => {
                let range = &view.groups[group].columns[column];
                let Some(code) = *codes.get(position).ok_or("invalid_offsets")? else {
                    return Ok(absent_value(range.absent));
                };
                let keys = range.keys.as_ref().ok_or("missing_dictionary")?;
                let restart = code / 16;
                let cached = match self.keys.entry((group, column, restart)) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => entry.insert(keys.restart(data, restart, budget)?),
                };
                let value = cached.get(code % 16).cloned().ok_or("dictionary_code")?;
                Ok(present_value(range.absent, value))
            }
        }
    }
}

/// Admit a dictionary block without constructing unrequested dictionary values.
fn dictionary_codes(
    presence: &[u8],
    rows: usize,
    cursor: &mut Cursor<'_>,
    count: usize,
    encoding: usize,
    budget: &mut Budget,
) -> Result<Vec<Option<usize>>, Refused> {
    if !presence.is_empty() && !rows.is_multiple_of(8) && presence[presence.len() - 1] >> (rows % 8) != 0 {
        return Err("nonzero_padding");
    }
    let present = |row| presence.is_empty() || blocks::bit(presence, row);
    let used = (0..rows).filter(|row| present(*row)).count();
    if used == 0 {
        return Err("empty_encoding");
    }
    if encoding == 4 {
        return packed_codes(presence, rows, cursor, count, used, budget);
    }
    budget.elements(rows)?;
    let mut codes = vec![None; rows];
    let mut present_slots = codes.iter_mut().enumerate().filter(|(row, _)| present(*row));
    blocks::visit_code_runs(used, cursor, count, budget, |code, length, _| {
        for (_, slot) in present_slots.by_ref().take(length) {
            *slot = Some(code);
        }
        Ok(())
    })?;
    Ok(codes)
}

/// Check the packed framing and admit every stored code within the dictionary's bounds.
fn packed_codes(
    presence: &[u8],
    rows: usize,
    cursor: &mut Cursor<'_>,
    count: usize,
    used: usize,
    budget: &mut Budget,
) -> Result<Vec<Option<usize>>, Refused> {
    let width = cursor.length(budget)?;
    if width != bit_length(count - 1) {
        return Err("nonminimal_bits");
    }
    let packed = cursor.take(cursor.remaining(), budget)?;
    blocks::validate_pack(packed, width, used, budget)?;
    budget.elements(rows)?;
    let mut rank = 0;
    (0..rows)
        .map(|row| {
            if !presence.is_empty() && !blocks::bit(presence, row) {
                return Ok(None);
            }
            let code = blocks::packed_value(packed, width, rank)
                .and_then(|code| usize::try_from(code).ok())
                .filter(|code| *code < count)
                .ok_or("dictionary_code")?;
            rank += 1;
            Ok(Some(code))
        })
        .collect()
}

/// The value a cleared presence bit stands for under the declared absence policy.
fn absent_value(absent: char) -> Value {
    if absent == 'e' {
        Value::List(Vec::new())
    } else {
        Value::Absent
    }
}

/// Restore the optional wrapper that a `none` absence policy removed from a stored value.
fn present_value(absent: char, value: Value) -> Value {
    if absent == 'n' {
        Value::Some(Box::new(value))
    } else {
        value
    }
}

/// A block's logical row count in the signed form the shared block reader takes.
fn logical_rows(rows: usize) -> Result<i64, Refused> {
    i64::try_from(rows).map_err(|_| "block_count")
}

/// The bytes of one block, located through the column's checked block directory.
fn block_bytes<'a>(
    data: &'a [u8],
    range: &ColumnRange,
    block: usize,
    budget: &mut Budget,
) -> Result<&'a [u8], Refused> {
    let table = data.get(range.table.clone()).ok_or("invalid_offsets")?;
    let blocks = data.get(range.blocks.clone()).ok_or("invalid_offsets")?;
    let left = columns::offset_at(table, block, range.width, budget)?;
    let right = columns::offset_at(table, block + 1, range.width, budget)?;
    blocks.get(left..right).ok_or("invalid_offsets")
}

impl KeyRestarts {
    /// Admit the complete restart frame for at most sixteen dictionary keys.
    fn restart(&self, data: &[u8], restart: usize, budget: &mut Budget) -> Result<Vec<Value>, Refused> {
        let table = data.get(self.table.clone()).ok_or("invalid_offsets")?;
        let entries = data.get(self.entries.clone()).ok_or("invalid_offsets")?;
        let first = restart * 16;
        let start = columns::offset_at(table, restart, self.width, budget)?;
        let end = columns::offset_at(table, restart + 1, self.width, budget)?;
        let mut cursor = Cursor::new(entries.get(start..end).ok_or("invalid_offsets")?);
        let mut keys = Vec::new();
        for index in first..(first + 16).min(self.count) {
            keys.push(columns::next_key(
                self.key_type,
                index,
                keys.last(),
                &mut cursor,
                budget,
            )?);
        }
        cursor.finished()?;
        Ok(keys)
    }
}

/// Read a strictly increasing offset table of `count + 1` entries at its minimal width, as the profile's row-prefix
/// and group tables require.
fn strict_table(cursor: &mut Cursor, count: usize, budget: &mut Budget) -> Result<Vec<usize>, Refused> {
    let width = usize::from(cursor.byte(budget)?);
    if !matches!(width, 1 | 2 | 4 | 8) {
        return Err("invalid_offset_width");
    }
    let size = count
        .checked_add(1)
        .and_then(|entries| entries.checked_mul(width))
        .ok_or("limit_exceeded")?;
    budget.elements(count)?;
    let table = cursor.take(size, budget)?;
    let mut offsets: Vec<usize> = Vec::with_capacity(count + 1);
    for index in 0..=count {
        let current = columns::offset_at(table, index, width, budget)?;
        if offsets.last().map_or(current != 0, |previous| current <= *previous) {
            return Err("invalid_offsets");
        }
        offsets.push(current);
    }
    if width != columns::offset_width(offsets[count]) {
        return Err("nonminimal_offset_width");
    }
    Ok(offsets)
}

/// Check one group's description slot, column table, and each column's dictionary restarts and block directory.
fn open_group(
    data: &[u8],
    raw: &[u8],
    rows: usize,
    dictionary: &[Stored],
    budget: &mut Budget,
) -> Result<GroupView, Refused> {
    let mut cursor = Cursor::new(raw);
    let slot = cursor.length(budget)?;
    let entry = dictionary.get(slot).ok_or("description_index")?;
    if !entry.record {
        return Err("__unsupported__");
    }
    let count = entry.fields.len();
    let (table, width, columns_data) = columns::read_index(&mut cursor, count, budget)?;
    let mut ranges = Vec::with_capacity(count);
    for (position, field) in entry.fields.iter().enumerate() {
        let left = columns::offset_at(table, position, width, budget)?;
        let right = columns::offset_at(table, position + 1, width, budget)?;
        let column = columns_data.get(left..right).ok_or("invalid_offsets")?;
        let node = blocks::from_node(&field.storage).ok_or("__unsupported__")?;
        ranges.push(open_column(data, column, node, field.absent, rows, budget)?);
    }
    Ok(GroupView {
        slot,
        rows,
        columns: ranges,
    })
}

/// Check one column's dictionary mode, its restart directory and its block directory of `ceil(rows / 256)` blocks.
fn open_column(
    data: &[u8],
    column: &[u8],
    node: CellType,
    absent: char,
    rows: usize,
    budget: &mut Budget,
) -> Result<ColumnRange, Refused> {
    let mut cursor = Cursor::new(column);
    let keys = match cursor.byte(budget)? {
        0 => None,
        1 => {
            let stored = blocks::stored_type(&node, absent).ok_or("__unsupported__")?;
            let key_type = blocks::key_type_of(&stored).ok_or("encoding_type")?;
            let mut frame = Cursor::new(cursor.frame(budget)?);
            let count = frame.length(budget)?;
            if count == 0 {
                return Err("dictionary_membership");
            }
            let mut inner = Cursor::new(frame.frame(budget)?);
            frame.finished()?;
            let (table, width, entries) = columns::read_index(&mut inner, count.div_ceil(16), budget)?;
            Some(KeyRestarts {
                key_type,
                count,
                table: within(data, table)?,
                width,
                entries: within(data, entries)?,
            })
        }
        _ => return Err("unsupported_encoding"),
    };
    let (table, width, blocks_data) = columns::read_index(&mut cursor, rows.div_ceil(BLOCK_ROWS), budget)?;
    for block in 0..rows.div_ceil(BLOCK_ROWS) {
        if columns::offset_at(table, block, width, budget)? >= columns::offset_at(table, block + 1, width, budget)? {
            return Err("invalid_offsets");
        }
    }
    Ok(ColumnRange {
        node,
        absent,
        whole: within(data, column)?,
        keys,
        table: within(data, table)?,
        width,
        blocks: within(data, blocks_data)?,
    })
}

/// The range a subslice occupies inside the envelope it was cut from.
fn within(data: &[u8], part: &[u8]) -> Result<Range<usize>, Refused> {
    let start = part
        .as_ptr()
        .addr()
        .checked_sub(data.as_ptr().addr())
        .ok_or("invalid_offsets")?;
    let end = start
        .checked_add(part.len())
        .filter(|end| *end <= data.len())
        .ok_or("invalid_offsets")?;
    Ok(start..end)
}

#[cfg(test)]
mod tests {
    use super::{
        BLOCK_ROWS, Budget, ColumnView, Cursor, GroupView, PointRead, Value, blocks, columns, dictionary,
        dictionary_codes, hash, open_column,
    };

    /// A valid mixed-format column with two run blocks sharing one restart and packed blocks holding its other keys.
    #[test]
    fn run_coded_points_use_only_the_selected_restart() -> Result<(), String> {
        let keys: Vec<_> = (0..1024)
            .map(|code| (format!("key-{code:04}").into_bytes().into_boxed_slice(), code))
            .collect();
        let mut data = vec![1];
        hash::frame(&mut data, &dictionary(&keys));
        let mut runs = vec![5, 1];
        hash::unsigned(&mut runs, super::super::wide_count(BLOCK_ROWS));
        runs.push(0);
        let mut blocks = vec![runs.clone(), runs];
        for block in (0..keys.len()).step_by(BLOCK_ROWS) {
            let mut packed = vec![4, 10];
            packed.extend(
                super::pack(
                    10,
                    u64::try_from(block).map_err(|_| "fixture code out of range")?
                        ..u64::try_from(block + BLOCK_ROWS).map_err(|_| "fixture code out of range")?,
                )
                .ok_or("could not pack the fixture codes")?,
            );
            blocks.push(packed);
        }
        let rows = blocks.len() * BLOCK_ROWS;
        data.extend(columns::indexed(&blocks));
        let mut budget = Budget::new(1_048_576, 65536, 16);
        let range = open_column(&data, &data, blocks::CellType::Text, 'r', rows, &mut budget)?;
        let view = ColumnView {
            dictionary: Vec::new(),
            groups: vec![GroupView {
                slot: 0,
                rows,
                columns: vec![range],
            }],
        };
        let scan = view.column(&data, 0, 0, &mut budget)?;
        assert!(matches!(&scan[BLOCK_ROWS], Value::Text(key) if key == "key-0000"));
        let mut points = PointRead::default();
        let mut budget = Budget::new(4096, 1536, 16);
        assert!(matches!(points.cell(&view, &data, 0, 0, 0, &mut budget)?, Value::Text(key) if key == "key-0000"));
        assert!(matches!(
            points.cell(&view, &data, 0, 0, BLOCK_ROWS, &mut budget)?,
            Value::Text(key) if key == "key-0000"
        ));
        assert_eq!(points.keys.len(), 1);
        Ok(())
    }

    /// The point decoder must refuse malformed payloads even when the selected row itself is representable.
    #[test]
    fn point_and_scan_refuse_malformed_dictionary_blocks() {
        let keys = [Value::Text("first".into()), Value::Text("second".into())];
        let mut budget = Budget::new(4096, 4096, 16);
        let mut packed = Cursor::new(&[1, 0x80]);
        assert_eq!(
            dictionary_codes(&[], 1, &mut packed, keys.len(), 4, &mut budget).err(),
            Some("nonzero_padding")
        );
        assert_eq!(
            blocks::read_block(
                &blocks::CellType::Text,
                'r',
                1,
                &[4, 1, 0x80],
                Some(&keys),
                &[],
                &mut budget
            )
            .err(),
            Some("nonzero_padding")
        );
        let mut empty = Cursor::new(&[1]);
        assert_eq!(
            dictionary_codes(&[0], 1, &mut empty, keys.len(), 4, &mut budget).err(),
            Some("empty_encoding")
        );
        assert_eq!(
            blocks::read_block(
                &blocks::CellType::Option(Box::new(blocks::CellType::Text)),
                'n',
                1,
                &[0, 4, 1],
                Some(&keys),
                &[],
                &mut budget
            )
            .err(),
            Some("empty_encoding")
        );

        let optional_text = blocks::CellType::Option(Box::new(blocks::CellType::Text));
        let runs = [2, 1, 1, 1, 0];
        let codes = dictionary_codes(&[0b101], 3, &mut Cursor::new(&runs), keys.len(), 5, &mut budget);
        assert!(matches!(codes.as_deref(), Ok([Some(1), None, Some(0)])));

        for (runs, reason) in [
            ([2, 1, 1, 1, 1], "adjacent_runs"),
            ([2, 1, 1, 1, 2], "dictionary_code"),
            ([2, 1, 1, 0, 0], "run_length"),
        ] {
            let block = [0b101, 5, runs[0], runs[1], runs[2], runs[3], runs[4]];
            assert_eq!(
                dictionary_codes(&[0b101], 3, &mut Cursor::new(&runs), keys.len(), 5, &mut budget).err(),
                Some(reason),
            );
            assert_eq!(
                blocks::read_block(&optional_text, 'n', 3, &block, Some(&keys), &[], &mut budget).err(),
                Some(reason),
            );
        }
    }
}

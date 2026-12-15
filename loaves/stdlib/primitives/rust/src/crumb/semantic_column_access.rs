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

/// One column under construction, in the compact form its pinned encoding needs.
pub(super) enum ColumnBuilder {
    /// Strings or binaries: each distinct key once with its first-use ordinal, and each row's ordinal.
    Keys {
        text: bool,
        ordinals: HashMap<Box<[u8]>, u32>,
        rows: Vec<u32>,
    },
    /// Unsigned integers of one declared byte width.
    Numbers { width: usize, rows: Vec<Option<u64>> },
    /// Booleans.
    Flags { rows: Vec<Option<bool>> },
}

impl ColumnBuilder {
    /// An empty column for a stored type spelling (`string`, `binary`, `u8` to `u64` or `boolean`); `None` for a type
    /// this writer has no pinned encoding for.
    pub(super) fn new(storage: &str) -> Option<Self> {
        Some(match storage {
            "string" | "binary" => Self::Keys {
                text: storage == "string",
                ordinals: HashMap::new(),
                rows: Vec::new(),
            },
            "boolean" => Self::Flags { rows: Vec::new() },
            _ => match columns::key_type(storage)? {
                KeyType::Integer(false, width) if width <= 8 => Self::Numbers {
                    width,
                    rows: Vec::new(),
                },
                _ => return None,
            },
        })
    }

    /// The number of rows pushed so far.
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Keys { rows, .. } => rows.len(),
            Self::Numbers { rows, .. } => rows.len(),
            Self::Flags { rows } => rows.len(),
        }
    }

    /// The first-use ordinal of a key already in a dictionary column.
    pub(super) fn ordinal(&self, key: &[u8]) -> Option<u32> {
        match self {
            Self::Keys { ordinals, .. } => ordinals.get(key).copied(),
            _ => None,
        }
    }

    /// Append one row's logical value: `Absent`, `Some` of a stored value, or a stored value. `None` refuses a value
    /// of another type, invalid UTF-8 text or a number wider than the column.
    pub(super) fn push(&mut self, value: Value) -> Option<()> {
        let value = match value {
            Value::Absent => None,
            Value::Some(inner) => Some(*inner),
            value => Some(value),
        };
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
            (Self::Numbers { rows, .. }, None) => rows.push(None),
            (Self::Numbers { width, rows }, Some(Value::Integer(false, number))) => {
                let number = u64::try_from(number).ok()?;
                if *width < 8 && number >> (*width * 8) != 0 {
                    return None;
                }
                rows.push(Some(number));
            }
            (Self::Flags { rows }, None) => rows.push(None),
            (Self::Flags { rows }, Some(Value::Boolean(flag))) => rows.push(Some(flag)),
            _ => return None,
        }
        Some(())
    }

    /// Whether this column can be written under a field's stored type.
    fn fits(&self, node: &CellType) -> bool {
        match (self, node) {
            (Self::Keys { text: true, .. }, CellType::Text) | (Self::Keys { text: false, .. }, CellType::Binary) => {
                true
            }
            (Self::Numbers { width, .. }, CellType::Integer(false, declared)) => width == declared,
            (Self::Flags { .. }, CellType::Boolean) => true,
            _ => false,
        }
    }

    /// Write the complete column under a field's stored type and its `required` (`r`) or `none` (`n`) absence: its
    /// dictionary when it stores keys, then each 256-row block behind the block table. `None` when the column does
    /// not fit the type, a required field has an absent row, or the column is empty.
    pub(super) fn write(self, stored: &CellType, absent: char) -> Option<Vec<u8>> {
        if !self.fits(stored) || !matches!(absent, 'r' | 'n') {
            return None;
        }
        let rows = self.len();
        let mut output = Vec::new();
        let blocks: Vec<Vec<u8>> = match self {
            Self::Keys { ordinals, rows, .. } => {
                let mut keys: Vec<(Box<[u8]>, u32)> = ordinals.into_iter().collect();
                keys.sort_unstable();
                let mut codes = vec![0u64; keys.len()];
                for (code, (_, ordinal)) in keys.iter().enumerate() {
                    codes[usize::try_from(*ordinal).ok()?] = u64::try_from(code).ok()?;
                }
                if keys.is_empty() {
                    output.push(0);
                } else {
                    output.push(1);
                    hash::frame(&mut output, &dictionary(&keys));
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
                    .collect::<Option<_>>()?
            }
            Self::Numbers { width, rows } => {
                output.push(0);
                rows.chunks(BLOCK_ROWS)
                    .map(|block| {
                        let stored: Vec<u64> = block.iter().flatten().copied().collect();
                        let base = stored.iter().copied().min().unwrap_or(0);
                        let maximum = stored.iter().map(|value| value - base).max().unwrap_or(0);
                        let mut payload = Vec::new();
                        hash::frame(&mut payload, &base.to_le_bytes()[..width]);
                        hash::unsigned(&mut payload, wide_count(bit_length_u64(maximum)));
                        payload.extend(pack(bit_length_u64(maximum), stored.iter().map(|value| value - base))?);
                        write_block(absent, block, Option::is_some, 1, payload)
                    })
                    .collect::<Option<_>>()?
            }
            Self::Flags { rows } => {
                output.push(0);
                rows.chunks(BLOCK_ROWS)
                    .map(|block| {
                        let stored: Vec<bool> = block.iter().flatten().copied().collect();
                        let mut runs: Vec<(usize, bool)> = Vec::new();
                        for flag in stored {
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
                    })
                    .collect::<Option<_>>()?
            }
        };
        if rows == 0 {
            return None;
        }
        output.extend(columns::indexed(&blocks));
        Some(output)
    }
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
pub(super) fn write_envelope(dictionary: &[Stored], groups: Vec<(usize, Vec<ColumnBuilder>)>) -> Option<Vec<u8>> {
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
pub(super) struct ColumnView {
    dictionary: Vec<Stored>,
    groups: Vec<GroupView>,
}

/// One group's description slot, row count and column directories.
pub(super) struct GroupView {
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
    pub(super) fn slot(&self) -> usize {
        self.slot
    }

    /// The group's logical row count.
    pub(super) fn rows(&self) -> usize {
        self.rows
    }
}

impl ColumnView {
    /// Admit the envelope occupying all of `data` and check every directory, without reading a cell.
    ///
    /// Inline and caller-`supplied` descriptions are admitted as the complete-envelope reader admits them. A sealed
    /// envelope is refused: a seal can only be verified by reading every value, which this reader does not do.
    pub(super) fn open(data: &[u8], supplied: &[Meta], budget: &mut Budget) -> Result<Self, Refused> {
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
    pub(super) fn dictionary(&self) -> &[Stored] {
        &self.dictionary
    }

    /// The groups in envelope order.
    pub(super) fn groups(&self) -> &[GroupView] {
        &self.groups
    }

    /// Read the logical value of one field of one row, decoding only that row's block and, for a dictionary code,
    /// at most sixteen keys from its restart.
    pub(super) fn cell(
        &self,
        data: &[u8],
        group: usize,
        column: usize,
        row: usize,
        budget: &mut Budget,
    ) -> Result<Value, Refused> {
        let view = self.groups.get(group).ok_or("description_index")?;
        let range = view.columns.get(column).ok_or("description_index")?;
        if row >= view.rows {
            return Err("invalid_offsets");
        }
        let block = row / BLOCK_ROWS;
        let logical = (view.rows - block * BLOCK_ROWS).min(BLOCK_ROWS);
        let raw = block_bytes(data, range, block, budget)?;
        let position = row % BLOCK_ROWS;
        let bitmap = if range.absent == 'r' { 0 } else { logical.div_ceil(8) };
        let mut cursor = Cursor::new(raw);
        let presence = cursor.take(bitmap, budget)?;
        let encoding = cursor.length(budget)?;
        if encoding == 4
            && let Some(keys) = &range.keys
        {
            if bitmap > 0 && !blocks::bit(presence, position) {
                return Ok(absent_value(range.absent));
            }
            let rank = if bitmap == 0 {
                position
            } else {
                (0..position).filter(|index| blocks::bit(presence, *index)).count()
            };
            let width = cursor.length(budget)?;
            let packed = cursor.take(cursor.remaining(), budget)?;
            let code = blocks::packed_value(packed, width, rank).ok_or("dictionary_code")?;
            let key = keys.key(data, usize::try_from(code).map_err(|_| "dictionary_code")?, budget)?;
            return Ok(present_value(range.absent, key));
        }
        let decoded = if range.keys.is_some() && matches!(encoding, 4 | 5) {
            let keys = whole_keys(data, range, budget)?;
            blocks::read_block(
                &range.node,
                range.absent,
                logical_rows(logical)?,
                raw,
                Some(&keys),
                &self.dictionary,
                budget,
            )?
        } else {
            blocks::read_block(
                &range.node,
                range.absent,
                logical_rows(logical)?,
                raw,
                None,
                &self.dictionary,
                budget,
            )?
        };
        let (_, mut values) = decoded.ok_or("__unsupported__")?;
        if position >= values.len() {
            return Err("invalid_offsets");
        }
        Ok(values.swap_remove(position))
    }

    /// Admit one complete column, its dictionary membership and every block, returning every logical value in row
    /// order.
    pub(super) fn column(
        &self,
        data: &[u8],
        group: usize,
        column: usize,
        budget: &mut Budget,
    ) -> Result<Vec<Value>, Refused> {
        let view = self.groups.get(group).ok_or("description_index")?;
        let range = view.columns.get(column).ok_or("description_index")?;
        let raw = data.get(range.whole.clone()).ok_or("invalid_offsets")?;
        let (_, values) = blocks::read_column(&range.node, range.absent, view.rows, raw, &self.dictionary, budget)?
            .ok_or("__unsupported__")?;
        Ok(values)
    }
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

/// Read and validate a column's complete dictionary, for a run-coded block whose codes are not directly addressed.
fn whole_keys(data: &[u8], range: &ColumnRange, budget: &mut Budget) -> Result<Vec<Value>, Refused> {
    let keys = range.keys.as_ref().ok_or("missing_dictionary")?;
    let mut cursor = Cursor::new(data.get(range.whole.clone()).ok_or("invalid_offsets")?);
    cursor.byte(budget)?;
    columns::read_keys(Some(keys.key_type), cursor.frame(budget)?, budget)
}

impl KeyRestarts {
    /// Reconstruct the key with this code from its restart, reading at most sixteen entries.
    fn key(&self, data: &[u8], code: usize, budget: &mut Budget) -> Result<Value, Refused> {
        if code >= self.count {
            return Err("dictionary_code");
        }
        let table = data.get(self.table.clone()).ok_or("invalid_offsets")?;
        let entries = data.get(self.entries.clone()).ok_or("invalid_offsets")?;
        let restart = code / 16;
        let start = columns::offset_at(table, restart, self.width, budget)?;
        let end = columns::offset_at(table, restart + 1, self.width, budget)?;
        let mut cursor = Cursor::new(entries.get(start..end).ok_or("invalid_offsets")?);
        let mut key = None;
        for index in restart * 16..=code {
            key = Some(columns::next_key(
                self.key_type,
                index,
                key.as_ref(),
                &mut cursor,
                budget,
            )?);
        }
        key.ok_or("dictionary_code")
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

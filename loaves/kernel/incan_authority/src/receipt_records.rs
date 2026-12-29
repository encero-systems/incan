//! The typed Crumb records a launched program sends its launcher on its receipt pipe.
//!
//! The pipe carries frames. A frame is a four-byte little-endian length, then one Crumb envelope of that length. A
//! program's frame is one batch: a [`BatchHeader`], how many receipts the program has counted and how many it dropped,
//! followed by the [`OperationReceipt`] records buffered since its last batch. Every fact is its own field. The
//! descriptions are compiled into both ends, so an envelope names them by reference and none travels on the pipe.
//!
//! Which program a frame came from is the pipe the launcher read it from: a frame names no process.

use incan_crumb_codec::crumb::columns::Budget;
use incan_crumb_codec::crumb::hash::{Field, Value};
use incan_crumb_codec::crumb::row_write::write_rows;
use incan_crumb_codec::crumb::rows::{Meta, ReadInputs, Record, Rows, Stored, admit_written, read_rows};

use crate::receipts::{OperationReceipt, ReceiptFacts, ReceiptStatus, ScopeSensitivity, ScopeValue};
use crate::{AuthorityDenialReason, AuthorityMode};

/// The most bytes one batch frame may hold, checked against its length before it is read. A batch of
/// [`BATCH_RECEIPTS`] receipts is a few tens of kilobytes.
pub const BATCH_BYTES: usize = 1_048_576;
/// How many receipts a program buffers before it sends them as one batch.
pub const BATCH_RECEIPTS: usize = 128;
/// The most bytes a launcher keeps from one program's pipe; it reads and discards the rest.
pub const PROGRAM_RECEIPT_BYTES: usize = 4 * 1_048_576;
/// The most receipts a report keeps from one program.
pub const PROGRAM_RECEIPTS: usize = 16_384;
/// The most scope entries one receipt may hold, checked as it is read.
pub const RECEIPT_SCOPE_ENTRIES: usize = 16;
/// The most bytes one text of a receipt may hold, checked as it is read.
pub const RECEIPT_TEXT_BYTES: usize = 1_024;
/// The most memory one program's receipts may take: decoded, in the report's tree and in its printed text, as
/// [`decoded_cost`] accounts them.
pub const PROGRAM_DECODED_BYTES: usize = 160 * 1_048_576;
/// The most memory a whole run's receipts may take, accounted the same way.
pub const RUN_DECODED_BYTES: usize = 256 * 1_048_576;
/// The values decoding one batch frame may make; a full batch of receipts makes a few tens of thousands.
const BATCH_ELEMENTS: u64 = 131_072;
/// What one receipt takes beside its texts, at most, from the sizes of the structures that hold it. A JSON object of up
/// to 11 keys is one 640-byte tree node plus 16 bytes a key; a slot in a growing list counts three times, for its spare
/// room and the copy made as it grows. The decoded receipt (310), its two objects, their keys and small texts (1,600),
/// its slot and its id where it was refused (360), a refused group of its own (950), and 580 bytes of printed lines in
/// a buffer that grows by doubling (1,750).
const RECEIPT_SHARE: usize = 5_120;
/// What one scope entry takes beside its texts, counted the same way: the decoded value and its object (850), a
/// withheld group of its own (930), and 350 bytes of printed lines (1,050).
const SCOPE_SHARE: usize = 3_072;
/// How often a printed byte is counted, for the text buffer's spare room and the copy made as it grows.
const PRINTED_COPIES: usize = 3;

const BATCH_KEY: &[u8] = b"rcbtch\0";
const BATCH_MODEL: &str = "incan.runtime.receipt-batch/1";
const BATCH_FIELDS: [(&[u8], &str, &str); 3] = [
    (b"total_", "total", "u64"),
    (b"droppd", "dropped", "u64"),
    (b"final_", "final", "boolean"),
];

const RECEIPT_KEY: &[u8] = b"rcrcpt\0";
const RECEIPT_MODEL: &str = "incan.runtime.operation-receipt/1";
const RECEIPT_FIELDS: [(&[u8], &str, &str); 9] = [
    (b"seqnc_", "sequence", "u64"),
    (b"capab_", "capability", "string"),
    (b"operat", "operation", "string"),
    (b"mode__", "mode", "string"),
    (b"status", "status", "string"),
    (b"reason", "reason", "option<string>"),
    (b"span__", "span", "tuple<u64,u64>"),
    (b"ceilng", "ceiling", "boolean"),
    (b"scope_", "scope", "list<tuple<string,option<string>,string>>"),
];

/// How far one program's receipts have come, sent with each of its batches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatchHeader {
    /// The receipts the program has counted, this batch's included.
    pub total: u64,
    /// The receipts the program dropped, in whole batches, because its pipe was full.
    pub dropped: u64,
    /// Whether this is the program's last batch, sent as it exits.
    pub last: bool,
}

/// One program's pipe, read once: every receipt it delivered and what its last header said.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProgramReceipts {
    /// The delivered receipts, in the order they arrived, at most [`PROGRAM_RECEIPTS`].
    pub receipts: Vec<OperationReceipt>,
    /// What the last batch read said, with the totals of the programs that wrote to the pipe before its writer.
    pub header: Option<BatchHeader>,
    /// How many batches were read.
    pub batches: u64,
    /// How many bytes those batches held, their lengths included.
    pub bytes: u64,
    /// Why reading stopped before the end, when it did.
    pub refused: Option<String>,
    /// Whether the program delivered more receipts than a report keeps.
    pub over: bool,
    /// Why the reader cut the program's receipts at a fixed limit, when it did.
    pub cut: Option<String>,
    /// Whether several programs wrote to the pipe and one began, or went on, where another had not finished, so their
    /// counts cannot be told apart.
    pub mixed: bool,
}

/// The counts of every program that wrote to one pipe, as their batches arrive. A program that never takes up its pipe
/// leaves it to the programs it starts, so more than one runtime may write to it; each begins with an opening batch.
#[derive(Default)]
struct Writers {
    /// The totals of the writers before the current one.
    before: (u64, u64),
    current: Option<BatchHeader>,
    mixed: bool,
}

impl Writers {
    /// Take the next batch's header; `empty` says it held no receipts.
    fn follow(&mut self, header: BatchHeader, empty: bool) {
        let opening = empty && header.total == 0 && header.dropped == 0 && !header.last;
        if let Some(current) = self.current {
            // A new writer begins only after the final batch of the one before, and nobody writes after its own.
            self.mixed |= opening != current.last;
            if opening {
                self.before.0 = self.before.0.saturating_add(current.total);
                self.before.1 = self.before.1.saturating_add(current.dropped);
            }
        }
        self.current = Some(header);
    }

    /// What the pipe's last batch said, with every writer's totals.
    fn header(&self) -> Option<BatchHeader> {
        self.current.map(|current| BatchHeader {
            total: self.before.0.saturating_add(current.total),
            dropped: self.before.1.saturating_add(current.dropped),
            last: current.last,
        })
    }
}

/// Encode one batch as a frame: its header, then `receipts`, moved into their records.
pub fn encode_batch(header: BatchHeader, receipts: Vec<OperationReceipt>) -> Result<Vec<u8>, String> {
    let mut records = Vec::with_capacity(receipts.len() + 1);
    records.push((BATCH_KEY, batch_values(header)));
    for receipt in receipts {
        receipt.validate().map_err(|violation| violation.to_string())?;
        records.push((RECEIPT_KEY, receipt_values(receipt.into_facts())));
    }
    encode_frame(&batch_channel(), records, BATCH_BYTES)
}

/// Read every frame one program delivered, in order, under a run's [`ReadAllowance`] of its own. See
/// [`read_program_within`].
pub fn read_program(data: &[u8]) -> ProgramReceipts {
    read_program_within(data, &mut ReadAllowance::run())
}

/// Read every frame one program delivered, in order. Reading stops at the first frame that is longer than a batch may
/// be or that is not one this module writes, such as the cut-off tail of a program killed while writing; what came
/// before is kept. At most [`PROGRAM_RECEIPTS`] receipts are kept. A receipt over [`RECEIPT_SCOPE_ENTRIES`] scope
/// entries or [`RECEIPT_TEXT_BYTES`] in one text, or past [`PROGRAM_DECODED_BYTES`] or the run's `allowance`, cuts the
/// program's receipts there, with the reason in [`ProgramReceipts::cut`].
pub fn read_program_within(data: &[u8], allowance: &mut ReadAllowance) -> ProgramReceipts {
    let channel = batch_channel();
    let mut program = ProgramReceipts::default();
    let mut writers = Writers::default();
    let mut decoded = 0_usize;
    let mut frames = Frames::new(data, BATCH_BYTES);
    while let Some(frame) = frames.next_frame() {
        let read = frame
            .and_then(|envelope| decode_frame(&channel, envelope, BATCH_ELEMENTS))
            .and_then(batch);
        let (header, receipts) = match read {
            Ok(read) => read,
            Err(reason) => {
                program.refused = Some(format!("receipt frame at byte {}: {reason}", frames.position));
                break;
            }
        };
        program.batches += 1;
        program.bytes = u64::try_from(frames.consumed).unwrap_or(u64::MAX);
        writers.follow(header, receipts.is_empty());
        program.header = writers.header();
        program.mixed = writers.mixed;
        for receipt in receipts {
            if program.receipts.len() >= PROGRAM_RECEIPTS {
                program.over = true;
                break;
            }
            let cost = match decoded_cost(&receipt) {
                Ok(cost) => cost,
                Err(reason) => {
                    program.cut = Some(reason);
                    return program;
                }
            };
            if decoded.saturating_add(cost) > PROGRAM_DECODED_BYTES {
                program.cut = Some(format!(
                    "its receipts passed the {PROGRAM_DECODED_BYTES} bytes of memory the report allows one program"
                ));
                return program;
            }
            if !allowance.take(cost) {
                program.cut = Some(format!(
                    "the run's receipts passed the {RUN_DECODED_BYTES} bytes of memory the report allows them"
                ));
                return program;
            }
            decoded += cost;
            program.receipts.push(receipt);
        }
    }
    program
}

/// What one receipt costs the report in memory, at most: fixed shares for the receipt and each scope entry, and each
/// text as often as it is held and printed. A text is held in the decoded receipt, in the receipt's entry, and in the
/// group of a refused capability or withheld dimension, which repeats the capability for each scope entry. A receipt
/// over the per-receipt limits is refused with the reason.
fn decoded_cost(receipt: &OperationReceipt) -> Result<usize, String> {
    let scope = receipt.scope();
    if scope.len() > RECEIPT_SCOPE_ENTRIES {
        return Err(format!(
            "a receipt holds more than the {RECEIPT_SCOPE_ENTRIES} scope entries the report keeps"
        ));
    }
    let oversized = |text: &str| text.len() > RECEIPT_TEXT_BYTES;
    if oversized(receipt.capability())
        || oversized(receipt.operation())
        || scope
            .iter()
            .any(|value| oversized(value.dimension()) || value.value().is_some_and(oversized))
    {
        return Err(format!(
            "a receipt holds a text over the {RECEIPT_TEXT_BYTES} bytes the report keeps"
        ));
    }
    let entries = scope.len();
    let scopes = scope
        .iter()
        .map(|value| {
            SCOPE_SHARE + text_cost(value.dimension(), 3, 2) + value.value().map_or(0, |shown| text_cost(shown, 2, 1))
        })
        .sum::<usize>();
    Ok(RECEIPT_SHARE
        + text_cost(receipt.capability(), 3 + entries, 2 + entries)
        + text_cost(receipt.operation(), 2, 1)
        + scopes)
}

/// What `text` costs when it is held `held` times and printed `printed` times. JSON prints a control character as six
/// bytes, and a quote or backslash as two.
fn text_cost(text: &str, held: usize, printed: usize) -> usize {
    let escaped = text
        .bytes()
        .map(|byte| match byte {
            0..=0x1f => 6,
            b'"' | b'\\' => 2,
            _ => 1,
        })
        .sum::<usize>();
    held * text.len() + printed * PRINTED_COPIES * escaped
}

/// How much of a run's decoded receipts the reader may still hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadAllowance {
    left: usize,
}

impl ReadAllowance {
    /// An allowance of `left` bytes, for a test that reaches the run's limit.
    #[cfg(test)]
    pub(crate) const fn of(left: usize) -> Self {
        Self { left }
    }

    /// A whole run's allowance, [`RUN_DECODED_BYTES`].
    pub const fn run() -> Self {
        Self {
            left: RUN_DECODED_BYTES,
        }
    }

    /// Spend `cost`, or refuse it and spend nothing.
    fn take(&mut self, cost: usize) -> bool {
        match self.left.checked_sub(cost) {
            Some(left) => {
                self.left = left;
                true
            }
            None => false,
        }
    }
}

/// Split one batch's records into its header and its receipts.
fn batch(records: Vec<(usize, Vec<Field>)>) -> Result<(BatchHeader, Vec<OperationReceipt>), String> {
    let mut records = records.into_iter();
    let header = match records.next() {
        Some((0, fields)) => restore_batch(fields)?,
        _ => return Err("a batch starts with its header".to_owned()),
    };
    let receipts = records
        .map(|(described, fields)| match described {
            1 => restore_receipt(fields),
            _ => Err("a batch holds one header".to_owned()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((header, receipts))
}

/// The batch channel's two descriptions, header first.
fn batch_channel() -> Channel {
    Channel {
        descriptions: [
            (BATCH_KEY, description(BATCH_KEY, BATCH_MODEL, &BATCH_FIELDS)),
            (RECEIPT_KEY, description(RECEIPT_KEY, RECEIPT_MODEL, &RECEIPT_FIELDS)),
        ],
        fields: [&BATCH_FIELDS, &RECEIPT_FIELDS],
    }
}

/// The header's values in field order.
fn batch_values(header: BatchHeader) -> Vec<Value> {
    vec![
        unsigned(header.total),
        unsigned(header.dropped),
        Value::Boolean(header.last),
    ]
}

/// Restore a batch header from its fields, read by identity.
fn restore_batch(fields: Vec<Field>) -> Result<BatchHeader, String> {
    let mut fields = Fields::new(fields);
    Ok(BatchHeader {
        total: number(fields.take(b"total_")?)?,
        dropped: number(fields.take(b"droppd")?)?,
        last: boolean(fields.take(b"final_")?)?,
    })
}

/// The receipt's values in field order, moved out of its facts.
fn receipt_values(facts: ReceiptFacts) -> Vec<Value> {
    let scope = facts
        .scope
        .into_iter()
        .map(|value| {
            let sensitivity = value.sensitivity();
            let shown = value.value().map(str::to_owned);
            Value::Tuple(vec![
                Value::Text(value.dimension().to_owned()),
                optional(shown.map(Value::Text)),
                Value::Text(sensitivity.as_str().to_owned()),
            ])
        })
        .collect();
    vec![
        unsigned(facts.sequence),
        Value::Text(facts.capability),
        Value::Text(facts.operation),
        Value::Text(facts.mode.as_str().to_owned()),
        Value::Text(facts.status.as_str().to_owned()),
        optional(facts.reason.map(|reason| Value::Text(reason.as_str().to_owned()))),
        Value::Tuple(vec![unsigned(facts.span.0), unsigned(facts.span.1)]),
        Value::Boolean(facts.ceiling),
        Value::List(scope),
    ]
}

/// Restore a receipt from its fields, read by identity, and check its contract.
fn restore_receipt(fields: Vec<Field>) -> Result<OperationReceipt, String> {
    let mut fields = Fields::new(fields);
    let status = text(fields.take(b"status")?)?;
    let reason = option(fields.take(b"reason")?)?
        .map(|value| {
            let name = text(value)?;
            AuthorityDenialReason::from_name(&name).ok_or_else(|| format!("unknown denial reason `{name}`"))
        })
        .transpose()?;
    let span = match fields.take(b"span__")? {
        Value::Tuple(mut values) if values.len() == 2 => {
            let end = number(values.pop().unwrap_or(Value::Absent))?;
            (number(values.pop().unwrap_or(Value::Absent))?, end)
        }
        _ => return Err("expected a receipt span".to_owned()),
    };
    let facts = ReceiptFacts {
        sequence: number(fields.take(b"seqnc_")?)?,
        capability: text(fields.take(b"capab_")?)?,
        operation: text(fields.take(b"operat")?)?,
        mode: mode(fields.take(b"mode__")?)?,
        status: ReceiptStatus::from_name(&status).ok_or_else(|| format!("unknown receipt status `{status}`"))?,
        reason,
        span,
        ceiling: boolean(fields.take(b"ceilng")?)?,
        scope: list(fields.take(b"scope_")?)?
            .into_iter()
            .map(scope_value)
            .collect::<Result<_, _>>()?,
    };
    OperationReceipt::restore(facts).map_err(|violation| violation.to_string())
}

/// Restore one scope dimension, refusing a withheld one that holds a value.
fn scope_value(value: Value) -> Result<ScopeValue, String> {
    let Value::Tuple(values) = value else {
        return Err("expected a receipt scope entry".to_owned());
    };
    let [dimension, shown, sensitivity]: [Value; 3] = values
        .try_into()
        .map_err(|_| "expected a receipt scope entry".to_owned())?;
    let sensitivity = text(sensitivity)?;
    ScopeValue::restore(
        text(dimension)?,
        option(shown)?.map(text).transpose()?,
        ScopeSensitivity::from_name(&sensitivity).ok_or_else(|| format!("unknown sensitivity `{sensitivity}`"))?,
    )
    .map_err(|violation| violation.to_string())
}

/// The field identities, names and storage types of one record description.
pub(crate) type FieldList = &'static [(&'static [u8], &'static str, &'static str)];

/// The two record descriptions one stream carries, by their keys, and their fields in the same order.
pub(crate) struct Channel {
    pub(crate) descriptions: [(&'static [u8], Meta); 2],
    pub(crate) fields: [FieldList; 2],
}

/// Encode `records`, each named by its description's key, as one frame of at most `bound` bytes.
pub(crate) fn encode_frame(
    channel: &Channel,
    records: Vec<(&[u8], Vec<Value>)>,
    bound: usize,
) -> Result<Vec<u8>, String> {
    let mut budget = budget(bound);
    let dictionary = dictionary(channel, &mut budget)?;
    let records = records
        .into_iter()
        .map(|(key, values)| {
            let fields = channel
                .descriptions
                .iter()
                .zip(channel.fields)
                .find(|((described, _), _)| *described == key)
                .map(|(_, fields)| fields)
                .ok_or_else(|| "missing receipt record description".to_owned())?;
            Ok(record(slot(&dictionary, key)?, fields, values))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let envelope = write_rows(&Rows {
        dictionary: dictionary.into(),
        records,
        sealed: false,
        consumed: 0,
    })
    .ok_or_else(|| "cannot encode operation receipts".to_owned())?;
    let length = u32::try_from(envelope.len())
        .ok()
        .filter(|_| envelope.len() <= bound)
        .ok_or_else(|| {
            format!(
                "a receipt frame of {} bytes is over its bound of {bound}",
                envelope.len()
            )
        })?;
    let mut frame = Vec::with_capacity(envelope.len() + 4);
    frame.extend_from_slice(&length.to_le_bytes());
    frame.extend(envelope);
    Ok(frame)
}

/// Admit one frame's envelope under exactly the channel's two descriptions; each record comes back with its
/// description's position in the channel and its fields.
pub(crate) fn decode_frame(
    channel: &Channel,
    envelope: &[u8],
    elements: u64,
) -> Result<Vec<(usize, Vec<Field>)>, String> {
    // A work allowance: the frame's length was checked against its bound before it was read, and `elements` bounds
    // the values decoding it may make.
    let mut budget = Budget::new(
        u64::try_from(envelope.len().saturating_mul(4).max(DECODE_BYTES)).unwrap_or(u64::MAX),
        elements,
        32,
    );
    let expected = dictionary(channel, &mut budget)?;
    let supplied = channel
        .descriptions
        .iter()
        .map(|(_, description)| description.clone())
        .collect::<Vec<_>>();
    let rows = read_rows(
        envelope,
        &ReadInputs {
            supplied: &supplied,
            encoded_descriptions: None,
            kinds: &[],
            require_sealed: false,
            exact: true,
        },
        None,
        &mut budget,
    )
    .map_err(|error| format!("{} at byte {}", error.category, error.offset))?;
    let same = rows.dictionary.len() == expected.len()
        && rows
            .dictionary
            .iter()
            .zip(&expected)
            .all(|(found, wanted)| found.key == wanted.key && found.digest == wanted.digest);
    if !same {
        return Err("not a receipt frame".to_owned());
    }
    rows.records
        .into_iter()
        .map(|record| {
            let key = expected.get(record.slot).map(|stored| stored.key.as_slice());
            let described = channel
                .descriptions
                .iter()
                .position(|(described, _)| Some(*described) == key);
            match (described, record.value) {
                (Some(described), Value::Record(fields)) => Ok((described, fields)),
                _ => Err("not a receipt record".to_owned()),
            }
        })
        .collect()
}

/// The frames of one stream, each checked against `bound` from its length before anything of it is read.
pub(crate) struct Frames<'a> {
    data: &'a [u8],
    bound: usize,
    /// Where the frame last returned starts.
    pub(crate) position: usize,
    /// How many bytes the frames returned so far hold, their lengths included.
    pub(crate) consumed: usize,
}

impl<'a> Frames<'a> {
    /// The frames of `data`, none longer than `bound`.
    pub(crate) fn new(data: &'a [u8], bound: usize) -> Self {
        Self {
            data,
            bound,
            position: 0,
            consumed: 0,
        }
    }

    /// The next frame's envelope, an error for a length over the bound or past the end, or `None` at the end.
    pub(crate) fn next_frame(&mut self) -> Option<Result<&'a [u8], String>> {
        let rest = self.data.get(self.consumed..).unwrap_or_default();
        if rest.is_empty() {
            return None;
        }
        self.position = self.consumed;
        let Some((length, body)) = rest.split_first_chunk::<4>() else {
            return Some(Err("a cut-off frame length".to_owned()));
        };
        let length = usize::try_from(u32::from_le_bytes(*length)).unwrap_or(usize::MAX);
        if length > self.bound {
            return Some(Err(format!(
                "a frame of {length} bytes is over its bound of {}",
                self.bound
            )));
        }
        let Some(envelope) = body.get(..length) else {
            return Some(Err("a cut-off frame".to_owned()));
        };
        self.consumed += length + 4;
        Some(Ok(envelope))
    }
}

/// The least work allowance for decoding one frame: admitting the two descriptions, the records and their digests
/// costs more than the frame's own bytes.
const DECODE_BYTES: usize = 16 * 1_048_576;

/// One frame's budget: a fixed allowance, independent of how many frames the stream holds.
fn budget(bound: usize) -> Budget {
    Budget::new(u64::try_from(bound).unwrap_or(u64::MAX), 1_048_576, 32)
}

/// The channel's descriptions, admitted as references, in the dictionary order an envelope stores them in.
fn dictionary(channel: &Channel, budget: &mut Budget) -> Result<Vec<Stored>, String> {
    admit_written(
        channel
            .descriptions
            .iter()
            .map(|(_, description)| (description.clone(), false))
            .collect(),
        &[],
        budget,
    )
    .map_err(|refused| format!("invalid receipt record description: {refused}"))
}

/// The dictionary slot of the description `key` selects.
fn slot(dictionary: &[Stored], key: &[u8]) -> Result<usize, String> {
    dictionary
        .iter()
        .position(|stored| stored.key == key)
        .ok_or_else(|| "missing receipt record description".to_owned())
}

/// Declare a record's field identities and storage types; a record holds neither names nor metadata.
pub(crate) fn description(key: &[u8], model: &str, fields: &[(&[u8], &str, &str)]) -> Meta {
    let text = |value: &str| Meta::Text(value.to_owned());
    let fields = fields
        .iter()
        .map(|(identity, name, storage)| {
            Meta::Map(vec![
                ("id".into(), Meta::Binary(identity.to_vec())),
                ("name".into(), text(name)),
                ("type".into(), text(storage)),
                ("canonical".into(), Meta::Boolean(true)),
                ("absent".into(), text("required")),
                ("properties".into(), Meta::Map(Vec::new())),
            ])
        })
        .collect();
    Meta::Map(vec![
        ("kind".into(), text("Record")),
        ("nominal".into(), Meta::Binary(key.to_vec())),
        ("path".into(), text(model)),
        ("properties".into(), Meta::Map(Vec::new())),
        ("fields".into(), Meta::List(fields)),
    ])
}

/// One record of the description at `slot`, its values in the description's field order.
fn record(slot: usize, fields: &[(&[u8], &str, &str)], values: Vec<Value>) -> Record {
    let fields = fields
        .iter()
        .zip(values)
        .map(|((identity, ..), value)| Field {
            identity: identity.to_vec(),
            canonical: true,
            absent: 'r',
            value,
        })
        .collect();
    Record {
        slot,
        value: Value::Record(fields),
        read_allowance: None,
        origin: 0,
        length: 0,
    }
}

/// A record's fields by identity, each taken once.
pub(crate) struct Fields(Vec<Field>);

impl Fields {
    /// Hold the decoded fields of one record.
    pub(crate) fn new(fields: Vec<Field>) -> Self {
        Self(fields)
    }

    /// Move out the value of the field `identity` names.
    pub(crate) fn take(&mut self, identity: &[u8]) -> Result<Value, String> {
        let position = self
            .0
            .iter()
            .position(|field| field.identity == identity)
            .ok_or_else(|| format!("missing receipt field {}", String::from_utf8_lossy(identity)))?;
        Ok(self.0.swap_remove(position).value)
    }
}

/// A list of texts as stored.
pub(crate) fn texts(values: &[String]) -> Value {
    Value::List(values.iter().cloned().map(Value::Text).collect())
}

/// An option as stored.
pub(crate) fn optional(value: Option<Value>) -> Value {
    value.map_or(Value::Absent, |value| Value::Some(Box::new(value)))
}

/// An unsigned count as stored.
pub(crate) fn unsigned(value: u64) -> Value {
    Value::Integer(false, u128::from(value))
}

/// Read stored text.
pub(crate) fn text(value: Value) -> Result<String, String> {
    match value {
        Value::Text(text) => Ok(text),
        _ => Err("expected receipt text".to_owned()),
    }
}

/// Read a stored unsigned count.
pub(crate) fn number(value: Value) -> Result<u64, String> {
    match value {
        Value::Integer(false, magnitude) => u64::try_from(magnitude).map_err(|_| "receipt count overflow".to_owned()),
        _ => Err("expected a receipt count".to_owned()),
    }
}

/// Read a stored flag.
pub(crate) fn boolean(value: Value) -> Result<bool, String> {
    match value {
        Value::Boolean(flag) => Ok(flag),
        _ => Err("expected a receipt flag".to_owned()),
    }
}

/// Read a stored option.
pub(crate) fn option(value: Value) -> Result<Option<Value>, String> {
    match value {
        Value::Absent => Ok(None),
        Value::Some(value) => Ok(Some(*value)),
        _ => Err("expected a receipt option".to_owned()),
    }
}

/// Read a stored list.
pub(crate) fn list(value: Value) -> Result<Vec<Value>, String> {
    match value {
        Value::List(values) => Ok(values),
        _ => Err("expected a receipt list".to_owned()),
    }
}

/// Read a stored list of texts.
pub(crate) fn text_list(value: Value) -> Result<Vec<String>, String> {
    list(value)?.into_iter().map(text).collect()
}

/// Read a stored authority mode.
pub(crate) fn mode(value: Value) -> Result<AuthorityMode, String> {
    let name = text(value)?;
    AuthorityMode::from_name(&name).ok_or_else(|| format!("unknown authority mode `{name}`"))
}

#[cfg(test)]
#[path = "receipt_records/tests.rs"]
pub(crate) mod tests;

//! What the Oven that runs a reported command sends the Oven that writes its report.
//!
//! For each program it launched, one frame: the launcher's own record of the grant it issued ([`LaunchRecord`]) and the
//! bytes it kept from that program's receipt pipe, with whether it stopped keeping them. When it ends, one last frame
//! with how many programs it launched. The frames and their records are those of [`crate::receipt_records`]; a reader
//! that finds no last frame knows the launcher's evidence is missing.

use incan_crumb_codec::crumb::hash::{Field, Value};

use crate::AuthorityMode;
use crate::authority::InvocationAuthority;
use crate::receipt_records::{
    Channel, Fields, Frames, PROGRAM_RECEIPT_BYTES, boolean, decode_frame, description, encode_frame, list, mode,
    number, option, optional, text, text_list, texts, unsigned,
};
use crate::receipts::{PlanValues, grant_text};

/// The most bytes one program's frame may hold: its kept receipt bytes and its grant lists.
pub const PROGRAM_FRAME_BYTES: usize = PROGRAM_RECEIPT_BYTES + 1_048_576;
/// The most bytes the report keeps of a whole run's evidence; it reads and discards the rest.
pub const RUN_EVIDENCE_BYTES: usize = 64 * 1_048_576;
/// The values decoding one evidence frame may make: its lists and named values; its kept bytes are one value.
const EVIDENCE_ELEMENTS: u64 = 1_048_576;

const PROGRAM_KEY: &[u8] = b"rcprog\0";
const PROGRAM_MODEL: &str = "incan.runtime.program-evidence/1";
const PROGRAM_FIELDS: [(&[u8], &str, &str); 10] = [
    (b"place_", "place", "u64"),
    (b"mode__", "mode", "string"),
    (b"reqstd", "requested", "list<string>"),
    (b"ceilng", "ceiling", "option<list<string>>"),
    (b"grantd", "granted", "list<string>"),
    (b"named_", "named", "list<tuple<string,string,string>>"),
    (b"rcpts_", "receipts", "binary"),
    (b"over__", "over", "boolean"),
    (b"fault_", "fault", "option<string>"),
    (b"silent", "silent", "option<string>"),
];

const RUN_KEY: &[u8] = b"rcrund\0";
const RUN_MODEL: &str = "incan.runtime.run-evidence/1";
const RUN_FIELDS: [(&[u8], &str, &str); 1] = [(b"lnchd_", "launched", "u64")];

/// The launcher's record of the grant it issued to one program, as the report shows it: every grant rendered by the
/// receipts' redaction rule, so a path, host or executable shows its dimension alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchRecord {
    /// The mode the program decides under.
    pub mode: AuthorityMode,
    /// The grants the launch requested.
    pub requested: Vec<String>,
    /// The host ceiling's grants, when a ceiling applies.
    pub ceiling: Option<Vec<String>>,
    /// The effective grants: the requested grants within the ceiling.
    pub granted: Vec<String>,
    /// The public values the effective grants name exactly: the only scope values the report shows.
    pub named: PlanValues,
}

impl LaunchRecord {
    /// The record of the policy the launcher hands a program; a program it selects none for decides under
    /// [`InvocationAuthority::standalone`].
    pub fn of(invocation: &InvocationAuthority) -> Self {
        let effective = invocation
            .clone()
            .into_source(None)
            .effective_scoped_grants()
            .collect::<Vec<_>>();
        let granted = effective.iter().map(grant_text).collect();
        Self {
            mode: invocation.mode,
            requested: invocation.grants.iter().map(grant_text).collect(),
            ceiling: invocation
                .ceiling
                .as_ref()
                .map(|ceiling| ceiling.iter().map(grant_text).collect()),
            granted,
            named: PlanValues::of(&effective),
        }
    }
}

/// One launched program as its launcher saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveredProgram {
    /// Its place in launch order, from 1.
    pub place: u64,
    /// The grant the launcher issued.
    pub launch: LaunchRecord,
    /// The bytes the launcher kept from the program's receipt pipe, at most [`PROGRAM_RECEIPT_BYTES`].
    pub receipts: Vec<u8>,
    /// Whether the program sent more than that, so the launcher stopped keeping.
    pub over: bool,
    /// Why the launcher could not read the pipe to its end, when it could not.
    pub fault: Option<String>,
    /// Why the launcher lists the program as not recording, when its pipe ended without one byte.
    pub silent: Option<String>,
}

/// A run's evidence as the report reads it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RunEvidence {
    /// Every program the launcher reported, in launch order, whatever order their frames came in.
    pub programs: Vec<DeliveredProgram>,
    /// How many programs the launcher says it launched, when its last frame arrived.
    pub launched: Option<u64>,
    /// Why reading stopped before the end, when it did.
    pub refused: Option<String>,
    /// Whether the run's evidence was over [`RUN_EVIDENCE_BYTES`], so the report stopped keeping it.
    pub over: bool,
}

/// Encode one launched program's frame, moving its kept bytes into it.
pub fn encode_program(program: DeliveredProgram) -> Result<Vec<u8>, String> {
    let launch = &program.launch;
    let named = launch
        .named
        .entries()
        .iter()
        .map(|(capability, dimension, value)| {
            Value::Tuple(vec![
                Value::Text(capability.clone()),
                Value::Text(dimension.clone()),
                Value::Text(value.clone()),
            ])
        })
        .collect();
    let values = vec![
        unsigned(program.place),
        Value::Text(launch.mode.as_str().to_owned()),
        texts(&launch.requested),
        optional(launch.ceiling.as_deref().map(texts)),
        texts(&launch.granted),
        Value::List(named),
        Value::Binary(program.receipts.into()),
        Value::Boolean(program.over),
        optional(program.fault.map(Value::Text)),
        optional(program.silent.map(Value::Text)),
    ];
    encode_frame(&evidence_channel(), vec![(PROGRAM_KEY, values)], PROGRAM_FRAME_BYTES)
}

/// Encode the launcher's last frame: how many programs it launched.
pub fn encode_run_end(launched: u64) -> Result<Vec<u8>, String> {
    encode_frame(
        &evidence_channel(),
        vec![(RUN_KEY, vec![unsigned(launched)])],
        PROGRAM_FRAME_BYTES,
    )
}

/// Read a run's evidence once. `over` says the report stopped keeping the stream at [`RUN_EVIDENCE_BYTES`]. Reading
/// stops at the first frame that is not one the launcher writes; what came before is kept.
pub fn read_run_evidence(data: &[u8], over: bool) -> RunEvidence {
    let channel = evidence_channel();
    let mut evidence = RunEvidence {
        over,
        ..RunEvidence::default()
    };
    let mut frames = Frames::new(data, PROGRAM_FRAME_BYTES);
    while let Some(frame) = frames.next_frame() {
        let read = frame.and_then(|envelope| decode_frame(&channel, envelope, EVIDENCE_ELEMENTS));
        let mut records = match read {
            Ok(records) => records.into_iter(),
            Err(reason) => {
                evidence.refused = Some(format!("evidence frame at byte {}: {reason}", frames.position));
                break;
            }
        };
        let added = match (records.next(), records.next()) {
            (Some((0, fields)), None) => restore_program(fields).map(|program| evidence.programs.push(program)),
            (Some((1, fields)), None) => restore_run_end(fields).map(|launched| evidence.launched = Some(launched)),
            _ => Err("an evidence frame holds one record".to_owned()),
        };
        if let Err(reason) = added {
            evidence.refused = Some(format!("evidence frame at byte {}: {reason}", frames.position));
            break;
        }
    }
    evidence.programs.sort_by_key(|program| program.place);
    evidence
}

/// The evidence channel's two descriptions, a program's first.
fn evidence_channel() -> Channel {
    Channel {
        descriptions: [
            (PROGRAM_KEY, description(PROGRAM_KEY, PROGRAM_MODEL, &PROGRAM_FIELDS)),
            (RUN_KEY, description(RUN_KEY, RUN_MODEL, &RUN_FIELDS)),
        ],
        fields: [&PROGRAM_FIELDS, &RUN_FIELDS],
    }
}

/// Restore one program's frame from its fields, read by identity.
fn restore_program(fields: Vec<Field>) -> Result<DeliveredProgram, String> {
    let mut fields = Fields::new(fields);
    let place = number(fields.take(b"place_")?)?;
    let launch = LaunchRecord {
        mode: mode(fields.take(b"mode__")?)?,
        requested: text_list(fields.take(b"reqstd")?)?,
        ceiling: option(fields.take(b"ceilng")?)?.map(text_list).transpose()?,
        granted: text_list(fields.take(b"grantd")?)?,
        named: PlanValues::from_entries(
            list(fields.take(b"named_")?)?
                .into_iter()
                .map(named_value)
                .collect::<Result<_, _>>()?,
        ),
    };
    let receipts = match fields.take(b"rcpts_")? {
        Value::Binary(bytes) => bytes.as_ref().to_vec(),
        _ => return Err("expected a program's receipt bytes".to_owned()),
    };
    Ok(DeliveredProgram {
        place,
        launch,
        receipts,
        over: boolean(fields.take(b"over__")?)?,
        fault: option(fields.take(b"fault_")?)?.map(text).transpose()?,
        silent: option(fields.take(b"silent")?)?.map(text).transpose()?,
    })
}

/// Restore one named value, `(capability, dimension, value)`.
fn named_value(value: Value) -> Result<(String, String, String), String> {
    match value {
        Value::Tuple(values) => match <[Value; 3]>::try_from(values) {
            Ok([capability, dimension, value]) => Ok((text(capability)?, text(dimension)?, text(value)?)),
            Err(_) => Err("expected a named value".to_owned()),
        },
        _ => Err("expected a named value".to_owned()),
    }
}

/// Restore the launcher's last frame.
fn restore_run_end(fields: Vec<Field>) -> Result<u64, String> {
    number(Fields::new(fields).take(b"lnchd_")?)
}

#[cfg(test)]
#[path = "run_evidence/tests.rs"]
pub(crate) mod tests;

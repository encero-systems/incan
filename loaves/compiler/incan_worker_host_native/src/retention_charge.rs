//! Typed, rank-ordered idle accounting within one compiler launcher generation.

use std::{
    borrow::Cow,
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Read},
    path::Path,
    time::{Duration, Instant},
};

use incan_std_primitives::held_files::replace_file_when_free;
use incan_worker_host_bindings::FileStatus;
use internal_models_bindings::{Description, IntegerValue, Value, ValueField};
use internal_models_native::{
    crumb_rows::{ModelField, model_description, required_value},
    plan_wire_rows::{read_wire, write_wire},
};

const LEDGER: &str = "charges.crumb";
const SELECTOR: &[u8] = b"poolch\0";
const CHARGE: &[u8] = b"idlech\0";
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const RECHECK_OWNER_LOCKS: Duration = Duration::from_millis(100);

/// A worker's idle charge. The owner inode independently establishes whether the registration is live.
pub(super) struct IdleCharge<'a> {
    pub(super) worker: Cow<'a, str>,
    pub(super) rank: u64,
    pub(super) bytes: u64,
    pub(super) pid: u32,
    pub(super) slot: Cow<'a, str>,
    pub(super) socket: Cow<'a, str>,
}

/// The current immutable ledger generation. Holding its descriptor prevents reuse of the observed inode.
pub(super) struct PoolRevision(Option<File>);

impl PoolRevision {
    /// Wait for a ledger replacement, with a bounded check for process death or lock release without a writer.
    pub(super) fn wait_for_change(&self, root: &Path) {
        let Some(old) = self.0.as_ref().and_then(|file| FileStatus::of_file(file).ok()) else {
            return;
        };
        let start = Instant::now();
        while start.elapsed() < RECHECK_OWNER_LOCKS {
            std::thread::sleep(Duration::from_millis(2));
            if !FileStatus::of_path(&root.join(LEDGER), true).is_ok_and(|new| old.same_file(&new)) {
                break;
            }
        }
    }
}

/// Rank order and the monotonic next rank live under the same atomic publication.
#[derive(Default)]
pub(super) struct Ledger {
    pub(super) charges: Vec<IdleCharge<'static>>,
    next: u64,
}

impl Ledger {
    /// Open the exact ledger selected under the generation's pool lock.
    pub(super) fn read(root: &Path) -> io::Result<(Self, PoolRevision)> {
        let mut file = match File::open(root.join(LEDGER)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((Self::default(), PoolRevision(None))),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        (&mut file).take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if u64::try_from(bytes.len()).map_or(true, |length| length > MAX_BYTES) {
            return Err(io::Error::other("compiler worker charge ledger is oversized"));
        }
        let value = read_wire(&bytes, SELECTOR, &descriptions()).map_err(io::Error::other)?;
        let [charges, next] = record(value, [b"charge", b"next__"])?;
        let Value::List(charges) = charges else {
            return Err(io::Error::other("invalid ordered worker charges"));
        };
        let charges = charges
            .into_iter()
            .map(IdleCharge::decode)
            .collect::<io::Result<Vec<_>>>()?;
        let next = decode_unsigned(next)?;
        let mut seen = BTreeSet::new();
        if charges.windows(2).any(|pair| pair[0].rank >= pair[1].rank)
            || charges
                .iter()
                .any(|charge| charge.rank >= next || !seen.insert(charge.worker.as_ref()))
        {
            return Err(io::Error::other("compiler worker charge ledger has invalid age order"));
        }
        Ok((Self { charges, next }, PoolRevision(Some(file))))
    }

    /// Install a charge without reassigning the age of an ordinary retained-footprint refresh.
    pub(super) fn charge(&mut self, mut charge: IdleCharge<'static>, rank: Option<u64>) -> io::Result<u64> {
        self.remove(&charge.worker);
        let rank = if let Some(rank) = rank {
            rank
        } else {
            let rank = self.next;
            self.next = rank
                .checked_add(1)
                .ok_or_else(|| io::Error::other("compiler worker age overflow"))?;
            rank
        };
        charge.rank = rank;
        let position = self.charges.partition_point(|entry| entry.rank < rank);
        if self.charges.get(position).is_some_and(|entry| entry.rank == rank) {
            return Err(io::Error::other("compiler worker age is already charged"));
        }
        self.charges.insert(position, charge);
        Ok(rank)
    }

    /// Return the exact worker's charge and preserve every other worker's relative order.
    pub(super) fn remove(&mut self, worker: &str) -> bool {
        let Some(position) = self.charges.iter().position(|charge| charge.worker == worker) else {
            return false;
        };
        self.charges.remove(position);
        true
    }

    /// Commit the live charge ledger as one atomic replacement. A partial write leaves the previous ledger current. On
    /// Windows a program that holds the ledger for a moment is waited for.
    pub(super) fn publish(&self, root: &Path) -> io::Result<()> {
        let value = Value::Record(vec![
            required_value(
                b"charge",
                Value::List(self.charges.iter().map(IdleCharge::value).collect()),
            ),
            required_value(b"next__", unsigned(self.next)),
        ]);
        let bytes = write_wire(SELECTOR, &descriptions(), value).map_err(io::Error::other)?;
        if u64::try_from(bytes.len()).map_or(true, |length| length > MAX_BYTES) {
            return Err(io::Error::other("compiler worker charge ledger is oversized"));
        }
        let pending = root.join("charges.pending");
        fs::write(&pending, bytes)
            .and_then(|()| replace_file_when_free(&pending, &root.join(LEDGER)))
            .inspect_err(|_| {
                let _ = fs::remove_file(pending);
            })
    }
}

impl IdleCharge<'_> {
    /// Project the independently typed charge fields in selector order.
    fn value(&self) -> Value {
        Value::Record(vec![
            required_value(b"bytes_", unsigned(self.bytes)),
            required_value(b"pid___", unsigned(u64::from(self.pid))),
            required_value(b"rank__", unsigned(self.rank)),
            required_value(b"slot__", Value::Text(self.slot.to_string())),
            required_value(b"socket", Value::Text(self.socket.to_string())),
            required_value(b"worker", Value::Text(self.worker.to_string())),
        ])
    }

    /// Recover the named charge fields without treating a record as proof that its owner is alive.
    fn decode(value: Value) -> io::Result<IdleCharge<'static>> {
        let [bytes, pid, rank, slot, socket, worker] = record(
            value,
            [b"bytes_", b"pid___", b"rank__", b"slot__", b"socket", b"worker"],
        )?;
        let (Value::Text(slot), Value::Text(socket), Value::Text(worker)) = (slot, socket, worker) else {
            return Err(io::Error::other("invalid idle worker channel"));
        };
        if !worker.starts_with("worker-")
            || Path::new(&worker)
                .file_name()
                .is_none_or(|name| name != worker.as_str())
        {
            return Err(io::Error::other("invalid idle worker registration"));
        }
        Ok(IdleCharge {
            worker: worker.into(),
            bytes: decode_unsigned(bytes)?,
            pid: u32::try_from(decode_unsigned(pid)?).map_err(io::Error::other)?,
            rank: decode_unsigned(rank)?,
            slot: slot.into(),
            socket: socket.into(),
        })
    }
}

/// Bind every selected field to its declared nominal identity.
fn record<const N: usize>(value: Value, ids: [&[u8; 6]; N]) -> io::Result<[Value; N]> {
    let Value::Record(fields) = value else {
        return Err(io::Error::other("invalid idle accounting record"));
    };
    let fields =
        <[ValueField; N]>::try_from(fields).map_err(|_| io::Error::other("incomplete idle accounting record"))?;
    if fields
        .iter()
        .zip(ids)
        .any(|(field, identity)| field.identity != identity)
    {
        return Err(io::Error::other("unknown idle accounting field"));
    }
    Ok(fields.map(|field| field.value))
}

/// Preserve the full charge width in the unsigned Crumb value domain.
fn unsigned(value: u64) -> Value {
    Value::Integer(IntegerValue::Unsigned(u128::from(value)))
}

/// Refuse a charge whose selected field is outside the unsigned counter width.
fn decode_unsigned(value: Value) -> io::Result<u64> {
    let Value::Integer(IntegerValue::Unsigned(value)) = value else {
        return Err(io::Error::other("invalid idle worker counter"));
    };
    u64::try_from(value).map_err(io::Error::other)
}

/// Describe the ledger and its named charge rows in their only supported generation.
fn descriptions() -> Vec<Description> {
    vec![
        model_description(
            SELECTOR,
            "compiler.worker.charge-ledger/1",
            &[
                ModelField::new(b"charge", "charges", "list<record@69646c656368>"),
                ModelField::new(b"next__", "next_rank", "u64"),
            ],
        ),
        model_description(
            CHARGE,
            "compiler.worker.idle-charge/1",
            &[
                ModelField::new(b"bytes_", "bytes", "u64"),
                ModelField::new(b"pid___", "pid", "u64"),
                ModelField::new(b"rank__", "rank", "u64"),
                ModelField::new(b"slot__", "caller_slot", "string"),
                ModelField::new(b"socket", "wake_socket", "string"),
                ModelField::new(b"worker", "registration", "string"),
            ],
        ),
    ]
}

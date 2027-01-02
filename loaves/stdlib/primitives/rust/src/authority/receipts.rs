//! The program's side of its receipt pipe (RFC 104).
//!
//! A launcher that was asked for a run report hands each program it launches the write end of a pipe of its own,
//! named by [`RECEIPT_DESCRIPTOR_CHANNEL`]. The program adopts it once, when its invocation is bound: it checks that
//! the descriptor is that pipe, open for writing, makes it close on exec so no program it starts inherits it, and makes
//! its writes non-blocking, and sends an opening batch with nothing in it, so its launcher knows the program records
//! even when it is killed before its first receipts go out. From then on every decision a reporting mode returns
//! becomes one typed receipt in a buffer, sent as one batch frame per [`BATCH_RECEIPTS`] receipts and once more, with
//! the final count, as the program exits.
//!
//! The program never waits on its launcher: when the pipe is full, the batch is dropped and counted in the final
//! batch, and the report says the program's evidence is incomplete.
//!
//! Cost, with no report asked for: no descriptor, no sink; each decision pays one load of an initialized `OnceLock`,
//! and `permissive` returns no decision, so it stops before even that. With a report: each decision in a reporting
//! mode takes the sink's lock once and moves its decision into a receipt; each batch is one encode and one `write`;
//! at exit, one more encode and `write`. No description or grant list is sent: both ends know the descriptions, and
//! the launcher keeps its own record of the grant.

use std::sync::{Mutex, OnceLock};

use incan_authority::authority::{OperationAuthority, RECEIPT_DESCRIPTOR_CHANNEL, ReceiptDescriptor, StaticAuthority};
use incan_authority::receipt_records::{BATCH_RECEIPTS, BatchHeader, encode_batch};
use incan_authority::receipts::{OperationReceipt, PlanValues};
use incan_authority::{AuthorityDecision, AuthorityDenialReason};

static SINK: OnceLock<Option<Mutex<Sink>>> = OnceLock::new();

/// How long a batch whose first bytes went out may wait for room for the rest before the pipe is given up.
const FINISH_BATCH: std::time::Duration = std::time::Duration::from_secs(1);

/// The adopted pipe, the values the launcher's plan names, the counts so far and the receipts not yet sent.
struct Sink {
    pipe: std::fs::File,
    plan: PlanValues,
    total: u64,
    dropped: u64,
    pending: Vec<OperationReceipt>,
    /// Set once a batch went out only in part: later receipts are counted but not sent, and the report shows the gap.
    broken: bool,
}

/// Adopt the launcher's receipt pipe, if it handed one, for the policy this program decides under. Called once, as
/// the invocation is bound, before authored code runs.
pub(super) fn adopt(source: &StaticAuthority) {
    SINK.get_or_init(|| {
        let pipe = std::env::var(RECEIPT_DESCRIPTOR_CHANNEL)
            .ok()
            .and_then(|value| ReceiptDescriptor::parse(&value))
            .and_then(inherited_pipe)?;
        let grants = source.effective_scoped_grants().collect::<Vec<_>>();
        register_exit_flush();
        Some(Mutex::new(Sink::opened(pipe, PlanValues::of(&grants))))
    });
}

/// Settle one operation's authority: its decision, allowed or refused, becomes the next receipt when a report was
/// asked for, and is dropped here otherwise. Returns the refusal reason, if any, for the operation's caller.
pub(super) fn settle(outcome: OperationAuthority) -> Option<AuthorityDenialReason> {
    let (reason, decision) = match outcome {
        OperationAuthority::Allowed(decision) => (None, decision),
        OperationAuthority::Denied { reason, decision } => (Some(reason), decision),
    };
    // `permissive` returns no decision, so it stops here without looking for a sink.
    let Some(decision) = decision else {
        return reason;
    };
    if let Some(Some(sink)) = SINK.get() {
        let mut sink = match sink.lock() {
            Ok(sink) => sink,
            Err(poisoned) => poisoned.into_inner(),
        };
        sink.record(decision);
    }
    reason
}

impl Sink {
    /// A sink over an adopted `pipe` that has sent its opening batch: a count of 0, no receipts, not final. No later
    /// batch has that shape, so it also marks where a program begins on a pipe that several write to in turn.
    fn opened(pipe: std::fs::File, plan: PlanValues) -> Self {
        let mut sink = Self::new(pipe, plan);
        sink.flush(false);
        sink
    }

    /// A sink over `pipe` for a program whose launcher's plan names `plan`, with nothing recorded yet.
    fn new(pipe: std::fs::File, plan: PlanValues) -> Self {
        Self {
            pipe,
            plan,
            total: 0,
            dropped: 0,
            pending: Vec::with_capacity(BATCH_RECEIPTS),
            broken: false,
        }
    }

    /// Buffer `decision` as the next receipt, sending the buffer once it is full. The receipt is counted even when it
    /// cannot be made, so the report shows the gap rather than a complete record without it.
    fn record(&mut self, decision: AuthorityDecision) {
        self.total += 1;
        if let Ok(receipt) = OperationReceipt::from_decision(self.total, decision, &self.plan) {
            self.pending.push(receipt);
            if self.pending.len() >= BATCH_RECEIPTS {
                self.flush(false);
            }
        }
    }

    /// Send the buffered receipts as one batch; `last` marks the program's final batch. A batch the pipe has no room
    /// for is dropped whole and counted; one that went out in part is finished within [`FINISH_BATCH`], or the pipe is
    /// given up.
    fn flush(&mut self, last: bool) {
        let receipts = std::mem::take(&mut self.pending);
        if self.broken {
            return;
        }
        let count = u64::try_from(receipts.len()).unwrap_or(u64::MAX);
        let header = BatchHeader {
            total: self.total,
            dropped: self.dropped,
            last,
        };
        let Ok(frame) = encode_batch(header, receipts) else {
            self.broken = true;
            return;
        };
        match send(&self.pipe, &frame) {
            Sent::Whole => {}
            Sent::Nothing => self.dropped += count,
            Sent::Part => self.broken = true,
        }
    }
}

/// How much of a frame went out.
enum Sent {
    Whole,
    Nothing,
    Part,
}

/// Write `frame` without waiting for room: nothing when the pipe is full, otherwise all of it, waiting at most
/// [`FINISH_BATCH`] for the rest once its first bytes went out.
fn send(mut pipe: &std::fs::File, frame: &[u8]) -> Sent {
    use std::io::{ErrorKind, Write};
    let mut written = 0;
    let started = std::time::Instant::now();
    while written < frame.len() {
        match pipe.write(frame.get(written..).unwrap_or_default()) {
            Ok(0) => return if written == 0 { Sent::Nothing } else { Sent::Part },
            Ok(count) => written += count,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock && written == 0 => return Sent::Nothing,
            Err(error) if error.kind() == ErrorKind::WouldBlock && started.elapsed() < FINISH_BATCH => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(_) => return if written == 0 { Sent::Nothing } else { Sent::Part },
        }
    }
    Sent::Whole
}

/// Send what is left, and the program's final count, as the program exits.
#[cfg_attr(not(unix), allow(dead_code))]
extern "C" fn flush_at_exit() {
    let Some(Some(sink)) = SINK.get() else {
        return;
    };
    let mut sink = match sink.lock() {
        Ok(sink) => sink,
        Err(poisoned) => poisoned.into_inner(),
    };
    sink.flush(true);
}

#[cfg(unix)]
unsafe extern "C" {
    /// The C library's exit hook: `exit`, and a return from `main`, run it before the process ends.
    fn atexit(callback: extern "C" fn()) -> std::ffi::c_int;
}

/// Have the C library send the final batch at exit. A process killed by a signal never sends it, and its report says
/// that its receipts are incomplete.
#[cfg(unix)]
fn register_exit_flush() {
    // SAFETY: `flush_at_exit` is a plain function that takes no arguments and lives for the whole process.
    unsafe {
        atexit(flush_at_exit);
    }
}

/// Skip the Unix exit callback on hosts without the receipt pipe.
#[cfg(not(unix))]
fn register_exit_flush() {}

/// Take ownership of the launcher's descriptor when it is open for writing on the pipe it names; make it close on exec,
/// so no program this one starts inherits it, and make its writes non-blocking.
#[cfg(unix)]
fn inherited_pipe(descriptor: ReceiptDescriptor) -> Option<std::fs::File> {
    use std::os::fd::{BorrowedFd, FromRawFd};
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    use rustix::fs::OFlags;
    // SAFETY: the launcher keeps this descriptor open across exec for this process alone; it is only inspected here.
    let borrowed = unsafe { BorrowedFd::borrow_raw(descriptor.descriptor) };
    let flags = rustix::fs::fcntl_getfl(borrowed).ok()?;
    if flags & OFlags::RWMODE != OFlags::WRONLY {
        return None;
    }
    // SAFETY: the descriptor is open; the file is not dropped here unless it is the pipe, so a descriptor that names
    // anything else is left as it was.
    let pipe = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(descriptor.descriptor) });
    let metadata = pipe.metadata().ok()?;
    let same =
        metadata.file_type().is_fifo() && metadata.dev() == descriptor.device && metadata.ino() == descriptor.inode;
    if !same {
        return None;
    }
    rustix::io::fcntl_setfd(borrowed, rustix::io::FdFlags::CLOEXEC).ok()?;
    rustix::fs::fcntl_setfl(borrowed, flags | OFlags::NONBLOCK).ok()?;
    Some(std::mem::ManuallyDrop::into_inner(pipe))
}

/// Windows hands no descriptor yet: a reported run there has no receipts from its programs, and its report says so.
#[cfg(not(unix))]
fn inherited_pipe(_descriptor: ReceiptDescriptor) -> Option<std::fs::File> {
    None
}

#[cfg(all(test, unix))]
#[path = "receipts/tests.rs"]
mod tests;

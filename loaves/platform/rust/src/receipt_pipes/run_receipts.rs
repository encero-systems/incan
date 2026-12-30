//! The programs of one reported run, as the Oven that launches them drains and forwards their receipts.

use std::fs::File;
use std::io::{self, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use incan_authority::receipt_records::PROGRAM_RECEIPT_BYTES;
pub(super) use incan_authority::run_evidence::RUN_EVIDENCE_BYTES;
use incan_authority::run_evidence::{
    DeliveredProgram, LaunchRecord, encode_member_end, encode_member_start, encode_program, encode_run_end,
    encode_selection,
};

use crate::stream_drain::{Drain, Drained, Limit, Stop};

/// The most receipt pipes a launcher drains at once; a program launched while this many are open gets none.
pub(super) const OPEN_PIPES: usize = 64;
/// What the launcher found of a program whose pipe ended without one byte. A runtime that takes its pipe up sends an
/// opening batch at once, so no Incan code that could have made a checked operation ran in it with the pipe.
pub(super) const NOT_RECORDING: &str =
    "it ended without taking up its receipt channel, as a program that runs no Incan code does";
/// What the launcher found of a program that sent nothing while something it started still held its pipe at the stop.
const STILL_HELD: &str = "a program it started still held its receipt channel when the run ended";

/// The programs of one reported run. Each program's pipe is drained on its own thread, which sends that program's
/// evidence to `out` as soon as the pipe ends and lets its bytes go; what the drains keep at once comes from one
/// allowance of [`RUN_EVIDENCE_BYTES`].
pub(crate) struct RunReceipts<W: Write + Send + 'static> {
    stop: Arc<Stop>,
    out: Arc<Mutex<W>>,
    allowance: Arc<AtomicUsize>,
    open: Arc<AtomicUsize>,
    drains: Vec<Drain<()>>,
    launched: u64,
}

impl<W: Write + Send + 'static> RunReceipts<W> {
    /// A run with no program yet, sending its evidence to `out`.
    pub(crate) fn new(out: W) -> io::Result<Self> {
        Ok(Self {
            stop: Stop::new()?,
            out: Arc::new(Mutex::new(out)),
            allowance: Arc::new(AtomicUsize::new(RUN_EVIDENCE_BYTES)),
            open: Arc::new(AtomicUsize::new(0)),
            drains: Vec::new(),
            launched: 0,
        })
    }

    /// Make the next program's pipe and start draining it; the write end is the program's. While [`OPEN_PIPES`] are
    /// open the program gets none, and its evidence says so.
    pub(crate) fn open(&mut self, launch: LaunchRecord) -> Option<File> {
        self.drains.retain(|drain| !drain.is_finished());
        if self.open.load(Ordering::Acquire) >= OPEN_PIPES {
            let place = self.place();
            let fault = format!("more than {OPEN_PIPES} programs held a receipt pipe at once");
            send(&self.out, program(place, launch, Err(io::Error::other(fault))));
            return None;
        }
        let place = self.place();
        // A pipe that cannot be made leaves the program without one; the launch goes ahead and its evidence says why.
        let (reader, writer) = match incan_std_primitives::file::pipe_files() {
            Ok(pipe) => pipe,
            Err(error) => {
                send(&self.out, program(place, launch, Err(error)));
                return None;
            }
        };
        self.open.fetch_add(1, Ordering::AcqRel);
        let (out, allowance, open) = (self.out.clone(), self.allowance.clone(), self.open.clone());
        let limit = Limit {
            own: PROGRAM_RECEIPT_BYTES,
            shared: Some(allowance.clone()),
        };
        let forwarded = Arc::new(Mutex::new(Some(launch)));
        let record = forwarded.clone();
        let started = Drain::start_then(reader, Some(limit), Some(self.stop.clone()), move |drained| {
            let kept = drained.as_ref().map_or(0, |drained| drained.bytes.len());
            if let Some(launch) = lock(&record).take() {
                send(&out, program(place, launch, drained));
            }
            allowance.fetch_add(kept, Ordering::AcqRel);
            open.fetch_sub(1, Ordering::AcqRel);
        });
        match started {
            Ok(drain) => self.drains.push(drain),
            Err(error) => {
                self.open.fetch_sub(1, Ordering::AcqRel);
                if let Some(launch) = lock(&forwarded).take() {
                    send(&self.out, program(place, launch, Err(error)));
                }
            }
        }
        Some(writer)
    }

    /// Stop the drains still open, each once it has read what is already in its pipe, then send how many programs
    /// were launched, and hand back `out`.
    pub(crate) fn finish(self) -> io::Result<W> {
        self.stop.raise()?;
        for drain in self.drains {
            drain.join()?;
        }
        {
            let mut out = lock(&self.out);
            out.write_all(&encode_run_end(self.launched).map_err(io::Error::other)?)?;
            out.flush()?;
        }
        Arc::try_unwrap(self.out)
            .map_err(|_| io::Error::other("a drain still holds the run's evidence"))?
            .into_inner()
            .map_err(|_| io::Error::other("a drain panicked while sending evidence"))
    }

    /// Say which workspace members this Oven selected, in the order it runs them, before it starts any.
    pub(crate) fn members_selected(&self, names: Vec<String>) -> io::Result<()> {
        lock(&self.out).write_all(&encode_selection(names).map_err(io::Error::other)?)
    }

    /// Say that the Oven of the selected member `name` starts next and writes until [`Self::member_ended`].
    pub(crate) fn member_begins(&self, name: &str) -> io::Result<()> {
        lock(&self.out).write_all(&encode_member_start(name.to_owned()).map_err(io::Error::other)?)
    }

    /// Say that the Oven of the selected member `name` has ended, after everything it sent. A frame that cannot be
    /// written leaves the run without its last count too, so its report is incomplete.
    pub(crate) fn member_ended(&self, name: &str) {
        if let Ok(frame) = encode_member_end(name.to_owned()) {
            let _ = lock(&self.out).write_all(&frame);
        }
    }

    /// The next program's place in launch order, from 1.
    fn place(&mut self) -> u64 {
        self.launched += 1;
        self.launched
    }
}

impl RunReceipts<File> {
    /// A handle of the pipe this run's evidence goes to, for another Oven to write while this one waits for it.
    pub(crate) fn evidence_pipe(&self) -> io::Result<File> {
        lock(&self.out).try_clone()
    }
}

/// One program's evidence from what its drain read. Not recording is found here, from the pipe alone: it ended and
/// carried nothing. A pipe that carried any byte, or was still held at the stop, is a program that may have recorded.
fn program(place: u64, launch: LaunchRecord, drained: io::Result<Drained>) -> DeliveredProgram {
    let mut silent = None;
    let (receipts, over, fault) = match drained {
        Ok(drained) if drained.bytes.is_empty() && !drained.over && drained.ended => {
            silent = Some(NOT_RECORDING.to_owned());
            (Vec::new(), false, None)
        }
        Ok(drained) if drained.bytes.is_empty() && !drained.over => (Vec::new(), false, Some(STILL_HELD.to_owned())),
        Ok(drained) => (drained.bytes, drained.over, None),
        Err(error) => (Vec::new(), false, Some(error.to_string())),
    };
    DeliveredProgram {
        place,
        launch,
        receipts,
        over,
        fault,
        silent,
    }
}

/// Send one program's evidence, one frame at a time. A frame that cannot be written is missing from the report, which
/// then says the launcher reported fewer programs than it launched.
fn send<W: Write>(out: &Mutex<W>, program: DeliveredProgram) {
    let mut out = lock(out);
    if let Ok(frame) = encode_program(program) {
        let _ = out.write_all(&frame);
    }
}

/// Lock `value`, whatever a panicking holder left: it is only ever appended to or taken.
fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match value.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

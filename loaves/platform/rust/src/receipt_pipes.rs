//! Receipt pipes for a reported run (RFC 104).
//!
//! `run` and `test` with `--report` run the command as a second Oven and hand it the write end of an evidence pipe,
//! named by `INCAN_RUN_EVIDENCE`. That Oven gives each program it launches a pipe of its own: it keeps the read end and
//! hands the write end to the program, kept open across exec as the one descriptor the program keeps besides its
//! streams, and named by `INCAN_PROGRAM_RECEIPTS` with the pipe's device and inode. A drain per pipe reads it while
//! the program runs, so the program never waits on it, and as soon as the pipe ends sends that program's evidence (the
//! launcher's own record of the grant it issued and the bytes it kept) and lets the bytes go. When that Oven ends it
//! stops the drains still open and sends how many programs it launched; the first Oven builds the report from that.
//!
//! `run` and `test` with a workspace selection run each member as an Oven of its own, one after another. The selecting
//! Oven names the selection, hands its evidence pipe to each in turn, says which member starts and which ended, and
//! launches no program itself.
//!
//! Fixed ceilings in the launching Oven, however many programs it launches: at most 64 pipes drained at once, each
//! on its own thread with a 64 KiB read buffer; at most 4 MiB kept of one program and 64 MiB of all the pipes open at
//! once; one program's evidence frame encoded at a time. A program launched while 64 pipes are open gets no pipe and
//! is reported as such. A program whose pipe ends without one byte never took it up, as native code without Incan code
//! does not: the launcher lists it as not recording. The first thing a runtime sends is an opening batch, so a program
//! that did take its pipe up is never mistaken for one.
//!
//! Nothing goes to a file: the pipes are anonymous, and a program can neither seek nor truncate one. Without
//! `--report` there is no evidence pipe, so no program pipe is made and every program's receipt channel is removed.
//!
//! Launches are made from one thread: `run` starts its program on the command's thread, and `test` starts every test
//! process from its job loop's thread. Each program's pipe is made on that thread just before its launch.

use std::fs::File;
use std::io;
use std::process::{Command, ExitStatus};

use incan_authority::authority::{InvocationAuthority, LaunchAuthority};
use incan_authority::run_evidence::LaunchRecord;
use incan_authority::run_report::{ReportEnvelope, RunReport, run_report};
use incan_std_primitives::authority::{RECEIPT_DESCRIPTOR_CHANNEL, RUN_EVIDENCE_CHANNEL};

#[cfg(unix)]
use run_receipts::RUN_EVIDENCE_BYTES;
#[cfg(unix)]
pub(crate) use run_receipts::RunReceipts;

#[cfg(unix)]
#[path = "receipt_pipes/run_receipts.rs"]
mod run_receipts;

/// Give `command` its program's receipt pipe, or, without one, remove the receipt channel it would otherwise inherit.
/// The run's evidence channel never reaches a program.
pub fn bind_receipt_pipe(command: &mut Command, pipe: Option<File>) -> io::Result<()> {
    command.env_remove(RUN_EVIDENCE_CHANNEL);
    let bound = match pipe {
        Some(pipe) if cfg!(unix) => Some(descriptor_channel(pipe)?),
        _ => None,
    };
    match bound {
        Some((value, pipe)) => {
            command.env(RECEIPT_DESCRIPTOR_CHANNEL, value);
            keep_descriptor(command, pipe);
        }
        None => {
            command.env_remove(RECEIPT_DESCRIPTOR_CHANNEL);
        }
    }
    Ok(())
}

/// The receipt pipe for a program launched under `launch`, when this Oven runs a reported command.
pub fn launch_receipts(launch: &LaunchAuthority) -> io::Result<Option<File>> {
    open_program(|| LaunchRecord::of(&launch.invocation))
}

/// The receipt pipe for a program launched with no policy selected, which decides as a standalone program does, when
/// this Oven runs a reported command.
pub fn standalone_receipts() -> io::Result<Option<File>> {
    open_program(|| LaunchRecord::of(&InvocationAuthority::standalone()))
}

/// Whether this Oven runs a reported command, so it waits for each program it launches instead of becoming it.
pub fn reporting_receipts() -> bool {
    collecting()
}

/// Take up the evidence pipe the reporting Oven handed this one, if any. Called once as Oven starts, so no program it
/// starts before its first launch inherits the pipe.
pub fn adopt_receipt_run() {
    let _ = collecting();
}

/// Stop the drains still open, send their programs' evidence, then how many programs this Oven launched, once, as it
/// ends.
pub fn finish_receipt_run() {
    #[cfg(unix)]
    if let Some(run) = run() {
        let receipts = lock(run).take();
        if let Some(receipts) = receipts {
            // A reporting Oven that cannot be written to has ended; its report says the evidence is missing.
            let _ = receipts.finish();
        }
    }
}

/// Say which workspace members this Oven selected, in the order it runs them, when it runs a reported command. A member
/// named here that never starts makes the report incomplete.
pub fn select_receipt_members(names: Vec<String>) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(run) = run()
        && let Some(receipts) = lock(run).as_ref()
    {
        return receipts.members_selected(names);
    }
    drop(names);
    Ok(())
}

/// Hand this Oven's evidence pipe to `command`, the Oven that runs the member `name` of a workspace selection, when
/// this Oven runs a reported command. That Oven sends its programs' evidence itself, so this one must wait for it
/// before it hands the pipe to another or writes to it: one Oven writes at a time. Every other program started here
/// still gets none.
pub fn hand_on_receipt_run(command: &mut Command, name: &str) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(run) = run()
        && let Some(receipts) = lock(run).as_ref()
    {
        hand_on(receipts, command, name)?;
    }
    let _ = (command, name);
    Ok(())
}

/// Give `command` the evidence pipe of `receipts`, and say that it runs the member `name`.
#[cfg(unix)]
fn hand_on(receipts: &RunReceipts<File>, command: &mut Command, name: &str) -> io::Result<()> {
    let (value, pipe) = descriptor_channel(receipts.evidence_pipe()?)?;
    receipts.member_begins(name)?;
    command.env(RUN_EVIDENCE_CHANNEL, value);
    keep_descriptor(command, pipe);
    Ok(())
}

/// Say that the Oven of the selected member `name`, which this Oven's pipe was handed to, has ended.
pub fn finish_member_receipts(name: &str) {
    #[cfg(unix)]
    if let Some(run) = run()
        && let Some(receipts) = lock(run).as_ref()
    {
        receipts.member_ended(name);
    }
    let _ = name;
}

/// What a reported command's Oven delivered: its exit status and the evidence it sent.
pub struct ReportedRun {
    status: ExitStatus,
    evidence: Vec<u8>,
    over: bool,
}

impl ReportedRun {
    /// The command's exit status.
    pub fn status(&self) -> ExitStatus {
        self.status
    }

    /// The run's report, one JSON document its caller takes a few lines at a time. The evidence is let go once read.
    pub fn report(
        self,
        command: &str,
        entrypoint: &str,
        toolchain_version: &str,
        exit_code: i32,
    ) -> Result<RunReport, String> {
        let envelope = ReportEnvelope {
            command,
            entrypoint,
            toolchain_version,
            exit_code,
        };
        run_report(&self.evidence, self.over, &envelope)
    }
}

/// Run `command`, an Oven running the reported command, with an evidence pipe, and keep at most
/// [`RUN_EVIDENCE_BYTES`] of what it sends.
#[cfg(unix)]
pub fn run_reported(command: &mut Command) -> io::Result<ReportedRun> {
    use crate::stream_drain::{Drain, Limit, Stop};

    let (reader, writer) = incan_std_primitives::file::pipe_files()?;
    let (value, writer) = descriptor_channel(writer)?;
    command.env_remove(RECEIPT_DESCRIPTOR_CHANNEL);
    command.env(RUN_EVIDENCE_CHANNEL, value);
    keep_descriptor(command, writer);
    let stop = Stop::new()?;
    let drain = Drain::start(reader, Some(Limit::of(RUN_EVIDENCE_BYTES)), Some(stop.clone()))?;
    let status = command.status();
    stop.raise()?;
    let drained = drain.finish();
    let status = status?;
    // Evidence that could not be read is evidence that is missing, and the report says so.
    let (evidence, over) = drained.map_or((Vec::new(), false), |drained| (drained.bytes, drained.over));
    Ok(ReportedRun { status, evidence, over })
}

/// Windows hands no descriptor yet: the command runs, and its report says the launcher's evidence is missing.
#[cfg(not(unix))]
pub fn run_reported(command: &mut Command) -> io::Result<ReportedRun> {
    command.env_remove(RECEIPT_DESCRIPTOR_CHANNEL);
    command.env_remove(RUN_EVIDENCE_CHANNEL);
    Ok(ReportedRun {
        status: command.status()?,
        evidence: Vec::new(),
        over: false,
    })
}

/// This Oven's run, while it runs a reported command and has not ended.
#[cfg(unix)]
static RUN: std::sync::OnceLock<Option<std::sync::Mutex<Option<RunReceipts<File>>>>> = std::sync::OnceLock::new();

/// This Oven's run when it runs a reported command, taking up the evidence pipe the first time it is asked.
#[cfg(unix)]
fn run() -> Option<&'static std::sync::Mutex<Option<RunReceipts<File>>>> {
    RUN.get_or_init(|| {
        let value = std::env::var(RUN_EVIDENCE_CHANNEL).ok()?;
        let named = incan_std_primitives::authority::ReceiptDescriptor::parse(&value)?;
        let evidence = inherited_pipe(named)?;
        let receipts = RunReceipts::new(evidence).ok()?;
        Some(std::sync::Mutex::new(Some(receipts)))
    })
    .as_ref()
}

/// Whether this Oven runs a reported command.
fn collecting() -> bool {
    #[cfg(unix)]
    let collecting = run().is_some();
    #[cfg(not(unix))]
    let collecting = false;
    collecting
}

/// Lock `run`, whatever a panicking holder left: the run's state is only appended to.
#[cfg(unix)]
fn lock<T>(run: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match run.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Open the next program's pipe, recording the grant `launch` names, when this Oven runs a reported command.
fn open_program(launch: impl FnOnce() -> LaunchRecord) -> io::Result<Option<File>> {
    #[cfg(unix)]
    if let Some(run) = run() {
        return match lock(run).as_mut() {
            Some(receipts) => Ok(receipts.open(launch())),
            None => Ok(None),
        };
    }
    let _ = launch;
    Ok(None)
}

/// The channel's value for `pipe`, and the pipe, which must stay open until the program has started. Anything but a
/// pipe is refused.
#[cfg(unix)]
pub(crate) fn descriptor_channel(pipe: File) -> io::Result<(String, File)> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    let metadata = pipe.metadata()?;
    if !metadata.file_type().is_fifo() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a receipt channel must be a pipe",
        ));
    }
    let value = incan_std_primitives::authority::ReceiptDescriptor {
        descriptor: pipe.as_raw_fd(),
        device: metadata.dev(),
        inode: metadata.ino(),
    }
    .spelling();
    Ok((value, pipe))
}

/// Windows hands no descriptor yet: the launch goes ahead without receipts, and the run's report says so.
#[cfg(not(unix))]
pub(crate) fn descriptor_channel(_pipe: File) -> io::Result<(String, File)> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "receipt pipes are not handed to programs on this host",
    ))
}

/// Keep `pipe` open across this command's exec, after every earlier pre-exec step, including a containment sweep
/// that marks every other descriptor close-on-exec. The command owns the pipe until it is dropped.
#[cfg(unix)]
pub(crate) fn keep_descriptor(command: &mut Command, pipe: File) {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;

    let descriptor = pipe.as_raw_fd();
    // SAFETY: the callback runs in the forked child before exec and only calls async-signal-safe fcntl on a descriptor
    // the captured pipe keeps open in the parent, so the child holds it too.
    unsafe {
        command.pre_exec(move || {
            let _owned = &pipe;
            if libc::fcntl(descriptor, libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// Release the unused pipe on hosts without Unix descriptor inheritance.
#[cfg(not(unix))]
pub(crate) fn keep_descriptor(_command: &mut Command, _pipe: File) {}

/// Take up the reporting Oven's evidence pipe when the descriptor is open for writing on the pipe it names, and close
/// it on exec, so nothing this Oven starts inherits it.
#[cfg(unix)]
fn inherited_pipe(named: incan_std_primitives::authority::ReceiptDescriptor) -> Option<File> {
    use std::os::fd::{BorrowedFd, FromRawFd};
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    // SAFETY: the reporting Oven keeps this descriptor open across exec for this process; it is only inspected here.
    let borrowed = unsafe { BorrowedFd::borrow_raw(named.descriptor) };
    let flags = rustix::fs::fcntl_getfl(borrowed).ok()?;
    if flags & rustix::fs::OFlags::RWMODE != rustix::fs::OFlags::WRONLY {
        return None;
    }
    // SAFETY: the descriptor is open; the file is not dropped here unless it is the pipe, so a descriptor that names
    // anything else is left as it was.
    let pipe = std::mem::ManuallyDrop::new(unsafe { File::from_raw_fd(named.descriptor) });
    let metadata = pipe.metadata().ok()?;
    if !metadata.file_type().is_fifo() || metadata.dev() != named.device || metadata.ino() != named.inode {
        return None;
    }
    rustix::io::fcntl_setfd(borrowed, rustix::io::FdFlags::CLOEXEC).ok()?;
    Some(std::mem::ManuallyDrop::into_inner(pipe))
}

#[cfg(all(test, unix))]
#[path = "receipt_pipes/tests.rs"]
mod tests;

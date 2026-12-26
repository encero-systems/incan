//! Bound one served Oven's request, pipe, and child lifetime to the editor session.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::Value;

const REPLY_BYTES: u64 = 64 * 1024 * 1024;
const REQUEST_TIME: Duration = Duration::from_secs(120);
const EXIT_GRACE: Duration = Duration::from_secs(2);

/// A session serializes transactions but can stop the child independently of a blocked exchange.
#[derive(Default)]
pub(super) struct OverlayTransport {
    slot: Mutex<PipeSlot>,
    settled: Condvar,
    process: Mutex<Process>,
}

#[derive(Default)]
struct PipeSlot {
    busy: bool,
    closing: bool,
    worker: Option<PipeWorker>,
}

impl OverlayTransport {
    /// Begin a serialized request. Its transaction can retain the active buffer until the answer settles.
    pub(super) fn transaction(&self) -> Result<Transaction<'_>, String> {
        let deadline = Instant::now() + REQUEST_TIME;
        let slot = self.slot.lock().map_err(|_| "overlay pipe state is poisoned")?;
        let (mut slot, _) = self
            .settled
            .wait_timeout_while(slot, REQUEST_TIME, |slot| slot.busy && !slot.closing)
            .map_err(|_| "overlay pipe state is poisoned")?;
        if slot.closing {
            return Err("the editor overlay session is closed".into());
        }
        if slot.busy || Instant::now() >= deadline {
            if !slot.busy {
                self.settled.notify_one();
            }
            return Err("the editor overlay did not admit the request before its deadline".into());
        }
        slot.busy = true;
        Ok(Transaction {
            owner: self,
            pipe: slot.worker.take(),
            deadline,
        })
    }

    /// Interrupt a pending exchange, reap the child, and wait for its pipe worker to release the request.
    pub(super) fn shutdown(&self) -> Result<(), String> {
        let idle = {
            let mut slot = self.slot.lock().map_err(|_| "overlay pipe state is poisoned")?;
            slot.closing = true;
            if slot.busy { None } else { slot.worker.take() }
        };
        self.settled.notify_all();
        if let Some(worker) = idle {
            worker.finish()?;
            let mut process = self.process.lock().map_err(|_| "overlay child state is poisoned")?;
            process.closed = true;
            return process.finish();
        }
        {
            let mut process = self.process.lock().map_err(|_| "overlay child state is poisoned")?;
            process.closed = true;
            process.stop()?;
        }
        let slot = self.slot.lock().map_err(|_| "overlay pipe state is poisoned")?;
        let mut slot = self
            .settled
            .wait_while(slot, |slot| slot.busy)
            .map_err(|_| "overlay pipe state is poisoned")?;
        if let Some(worker) = slot.worker.take() {
            worker.finish()?;
        }
        Ok(())
    }
}

impl Drop for OverlayTransport {
    /// Settle the child when the stdio connection ends without a shutdown request.
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

/// The request slot, held across buffer publication, serialization, and the reply.
pub(super) struct Transaction<'a> {
    owner: &'a OverlayTransport,
    pipe: Option<PipeWorker>,
    deadline: Instant,
}

impl Transaction<'_> {
    /// Exchange once, restarting a lost pipe once. A deadline abandons the request and its process.
    pub(super) fn answer(&mut self, profile: &str, request: String) -> Result<Value, String> {
        let request = Arc::new(request);
        for retry in [false, true] {
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("the editor overlay request expired".into());
            }
            let worker = match self.pipe.as_ref() {
                Some(worker) => worker,
                None => self.start(profile)?,
            };
            let answer = worker.exchange(Arc::clone(&request), remaining);
            match answer {
                Ok(answer) => return Ok(answer),
                Err(error) => {
                    self.reset()?;
                    if retry || error.timed_out {
                        return Err(error.message);
                    }
                }
            }
        }
        Err("the overlay did not settle its request".into())
    }

    /// Start one child and bind its process handle before a shutdown can try to stop it.
    fn start(&mut self, profile: &str) -> Result<&PipeWorker, String> {
        let mut process = self
            .owner
            .process
            .lock()
            .map_err(|_| "overlay child state is poisoned")?;
        if process.closed {
            return Err("the editor overlay session is closed".into());
        }
        let oven = oven()?;
        let mut command = Command::new(&oven);
        command
            .args(["check", "--overlay-serve", "--profile", profile])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let child = process
            .spawn(&mut command)
            .map_err(|error| format!("cannot start the overlay server `{}`: {error}", oven.display()))?;
        let child = process.child.insert(child);
        let worker = PipeWorker::start(child);
        match worker {
            Ok(worker) => Ok(self.pipe.insert(worker)),
            Err(error) => {
                process.stop()?;
                Err(error)
            }
        }
    }

    /// Dispose of a failed pipe before allowing any continuation to start a new child.
    fn reset(&mut self) -> Result<(), String> {
        self.owner
            .process
            .lock()
            .map_err(|_| "overlay child state is poisoned")?
            .stop()?;
        if let Some(worker) = self.pipe.take() {
            worker.finish()?;
        }
        Ok(())
    }
}

impl Drop for Transaction<'_> {
    /// Return the settled pipe to the session before admitting another transaction or completing shutdown.
    fn drop(&mut self) {
        if let Ok(mut slot) = self.owner.slot.lock() {
            slot.worker = self.pipe.take();
            slot.busy = false;
            if slot.closing {
                self.owner.settled.notify_all();
            } else {
                self.owner.settled.notify_one();
            }
        }
    }
}

/// The child handle stays accessible while the pipe worker is blocked.
#[derive(Default)]
struct Process {
    child: Option<Child>,
    /// On Windows, the job that holds the child and every process it starts, so that stopping the child stops them
    /// too. Unix stops the child alone, which ends its compiles through their closed pipes.
    #[cfg(windows)]
    group: Option<incan_platform_clock::ProcessGroup>,
    closed: bool,
}

impl Process {
    /// Start `command`: on Windows inside a job of its own and without a console window, elsewhere as a plain child.
    fn spawn(&mut self, command: &mut Command) -> std::io::Result<Child> {
        #[cfg(windows)]
        {
            let (child, group) = incan_platform_clock::ProcessGroup::spawn_without_window(command)?;
            self.group = Some(group);
            Ok(child)
        }
        #[cfg(not(windows))]
        {
            command.spawn()
        }
    }

    /// End what the child left running on Windows: every process still in its job. Elsewhere there is nothing to end.
    fn end_group(&mut self) -> Result<(), String> {
        #[cfg(windows)]
        if let Some(group) = self.group.take() {
            group
                .kill()
                .map_err(|error| format!("cannot stop the overlay child's processes: {error}"))?;
        }
        Ok(())
    }

    /// Let an idle Oven observe EOF and release its editor view before forcing termination.
    fn finish(&mut self) -> Result<(), String> {
        let deadline = Instant::now() + EXIT_GRACE;
        while let Some(child) = self.child.as_mut() {
            if child
                .try_wait()
                .map_err(|error| format!("cannot inspect the overlay child: {error}"))?
                .is_some()
            {
                self.child = None;
                return self.end_group();
            }
            if Instant::now() >= deadline {
                return self.stop();
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    /// Kill a running child and reap it, and on Windows every process it started. Keep the handle if the operating
    /// system refuses the operation.
    fn stop(&mut self) -> Result<(), String> {
        if let Some(child) = self.child.as_mut() {
            if child
                .try_wait()
                .map_err(|error| format!("cannot inspect the overlay child: {error}"))?
                .is_none()
            {
                #[cfg(windows)]
                let killed = self.group.as_ref().map(incan_platform_clock::ProcessGroup::kill);
                #[cfg(not(windows))]
                let killed = None;
                killed
                    .unwrap_or_else(|| child.kill())
                    .map_err(|error| format!("cannot stop the overlay child: {error}"))?;
            }
            child
                .wait()
                .map_err(|error| format!("cannot reap the overlay child: {error}"))?;
            self.child = None;
        }
        self.end_group()
    }
}

impl Drop for Process {
    /// Also release the process when the client disappears without requesting shutdown.
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

struct Job {
    message: Arc<String>,
    answer: mpsc::Sender<Result<Value, String>>,
}

struct ExchangeFault {
    message: String,
    timed_out: bool,
}

/// A persistent worker owns the pipes. At most one job can enter from the serialized transaction.
struct PipeWorker {
    requests: mpsc::Sender<Job>,
    task: JoinHandle<()>,
}

impl PipeWorker {
    /// Move the child's pipes to a single worker without transferring its reap authority.
    fn start(child: &mut Child) -> Result<Self, String> {
        let mut input = child.stdin.take().ok_or("the overlay server has no request pipe")?;
        let mut output = BufReader::new(child.stdout.take().ok_or("the overlay server has no answer pipe")?);
        let (requests, jobs) = mpsc::channel::<Job>();
        let task = thread::Builder::new()
            .name("incan-overlay-pipes".into())
            .spawn(move || {
                for job in jobs {
                    let result = exchange(&mut input, &mut output, &job.message);
                    let _ = job.answer.send(result);
                }
            })
            .map_err(|error| format!("cannot start the overlay pipe worker: {error}"))?;
        Ok(Self { requests, task })
    }

    /// Submit the active job and wait at most the allotted time for writing and reading combined.
    fn exchange(&self, message: Arc<String>, timeout: Duration) -> Result<Value, ExchangeFault> {
        let (answer, replies) = mpsc::channel();
        self.requests.send(Job { message, answer }).map_err(|_| ExchangeFault {
            message: "the overlay pipe worker stopped".into(),
            timed_out: false,
        })?;
        match replies.recv_timeout(timeout) {
            Ok(answer) => answer.map_err(|message| ExchangeFault {
                message,
                timed_out: false,
            }),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(ExchangeFault {
                message: "the overlay pipe worker stopped".into(),
                timed_out: false,
            }),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(ExchangeFault {
                message: "the overlay did not answer before the request deadline".into(),
                timed_out: true,
            }),
        }
    }

    /// Close the work queue and join the worker after the child has been stopped.
    fn finish(self) -> Result<(), String> {
        drop(self.requests);
        self.task.join().map_err(|_| "the overlay pipe worker failed".into())
    }
}

/// Write one request, flush it, and decode its bounded reply.
fn exchange(input: &mut ChildStdin, output: &mut BufReader<ChildStdout>, request: &str) -> Result<Value, String> {
    writeln!(input, "{request}")
        .and_then(|()| input.flush())
        .map_err(|error| format!("overlay server request failed: {error}"))?;
    read_reply(output, REPLY_BYTES)
}

/// Keep one complete frame and refuse an exhausted limit or a truncated response.
fn read_reply(output: &mut impl BufRead, limit: u64) -> Result<Value, String> {
    let mut line = Vec::new();
    let bytes = output
        .take(limit.saturating_add(1))
        .read_until(b'\n', &mut line)
        .map_err(|error| format!("overlay server answer failed: {error}"))?;
    if u64::try_from(bytes).map_or(true, |length| length > limit) {
        return Err("the overlay answer exceeds its byte limit".into());
    }
    if line.last() != Some(&b'\n') {
        return Err("the overlay server stopped before sending a complete answer".into());
    }
    serde_json::from_slice(&line).map_err(|error| format!("overlay server answered no document ({error})"))
}

/// Locate the Oven installed beside this language server.
fn oven() -> Result<PathBuf, String> {
    let server = std::env::current_exe().map_err(|error| format!("cannot locate the language server: {error}"))?;
    let directory = server.parent().ok_or("the language server has no directory")?;
    Ok(directory.join("incan"))
}

#[cfg(test)]
mod tests {
    use super::read_reply;

    /// A frame must finish within its own limit even when additional wire bytes are available.
    #[test]
    fn reads_complete_replies_without_consuming_the_next_frame() -> Result<(), String> {
        let mut wire = b"{}\n{\"ok\":true}\n".as_slice();
        assert!(read_reply(&mut wire, 3)?.is_object());
        assert_eq!(
            read_reply(&mut wire, 4),
            Err("the overlay answer exceeds its byte limit".to_owned())
        );
        assert!(read_reply(&mut b"{}".as_slice(), 5).is_err());
        Ok(())
    }

    /// Ending the overlay child also ends what it started, both when it is stopped while it runs and when it has
    /// already ended by itself. A process that lives on keeps the answer pipe open, so the pipe ends only with the
    /// last.
    #[cfg(windows)]
    #[test]
    fn what_the_overlay_child_started_ends_with_it() -> Result<(), Box<dyn std::error::Error>> {
        use std::io::{BufRead, Read};
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        const PING: &str = "ping -n 60 127.0.0.1";

        for (line, stopped) in [(format!("{PING} & rem"), true), (format!("start /b {PING}"), false)] {
            let mut process = super::Process::default();
            let mut command = Command::new("cmd");
            command.args(["/d", "/c", &line]).stdin(Stdio::null());
            command.stdout(Stdio::piped()).stderr(Stdio::null());
            let mut child = process.spawn(&mut command)?;
            let mut output = std::io::BufReader::new(child.stdout.take().ok_or("the child has no output")?);
            process.child = Some(child);
            // The second process runs once its first text arrives.
            let mut text = String::new();
            while text.trim().is_empty() {
                assert_ne!(output.read_line(&mut text)?, 0, "`{line}` started nothing");
            }
            let started = Instant::now();
            if stopped {
                process.stop()?;
            } else {
                process.finish()?;
            }
            output.read_to_end(&mut Vec::new())?;
            assert!(started.elapsed() < Duration::from_secs(20), "`{line}` left a process");
        }
        Ok(())
    }

    /// An overlay session whose child is `line`, run by the Windows command processor.
    #[cfg(windows)]
    fn session(line: &str) -> Result<super::OverlayTransport, Box<dyn std::error::Error>> {
        use std::process::{Command, Stdio};

        let session = super::OverlayTransport::default();
        {
            let mut process = session.process.lock().map_err(|_| "the process is poisoned")?;
            let mut command = Command::new("cmd");
            command.args(["/d", "/c", line]).stdin(Stdio::piped());
            command.stdout(Stdio::piped()).stderr(Stdio::null());
            let mut child = process.spawn(&mut command)?;
            let worker = super::PipeWorker::start(&mut child)?;
            process.child = Some(child);
            session.slot.lock().map_err(|_| "the slot is poisoned")?.worker = Some(worker);
        }
        Ok(session)
    }

    /// Closing the session interrupts a request that the child never answers, also when a process the child started
    /// holds the answer pipe, and no new child is started for the request.
    #[cfg(windows)]
    #[test]
    fn closing_the_session_interrupts_a_pending_request() -> Result<(), Box<dyn std::error::Error>> {
        use std::time::{Duration, Instant};

        let session = session("ping -n 60 127.0.0.1 >nul & rem")?;
        std::thread::scope(|scope| -> Result<(), Box<dyn std::error::Error>> {
            let request = scope.spawn(|| session.transaction()?.answer("debug", "{}".to_owned()));
            let until = Instant::now() + Duration::from_secs(10);
            while !session.slot.lock().map_err(|_| "the slot is poisoned")?.busy && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(100));
            let started = Instant::now();
            session.shutdown()?;
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the request kept the session open"
            );
            assert_eq!(
                request.join().map_err(|_| "the request panicked")?,
                Err("the editor overlay session is closed".to_owned())
            );
            Ok(())
        })?;
        assert!(
            session
                .process
                .lock()
                .map_err(|_| "the process is poisoned")?
                .child
                .is_none()
        );
        assert!(session.transaction().is_err());
        Ok(())
    }

    /// An idle child is given the end of its requests and ends by itself: what it does last still happens.
    #[cfg(windows)]
    #[test]
    fn an_idle_child_ends_by_itself_when_the_session_closes() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let last = folder.path().join("last");
        let session = session(&format!("sort >nul & echo done>{}", last.display()))?;
        session.shutdown()?;
        assert_eq!(std::fs::read_to_string(&last)?.trim(), "done");
        assert!(
            session
                .process
                .lock()
                .map_err(|_| "the process is poisoned")?
                .child
                .is_none()
        );
        Ok(())
    }
}

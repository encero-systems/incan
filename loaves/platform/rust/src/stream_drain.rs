//! Drain a stream a child writes on a thread of its own, so the child never blocks on a full pipe.
//!
//! This is the one drain for a launched program's output: the compiler capture reads its compiler's standard error
//! with it, unbounded and to the end, and a reported run reads each program's receipt pipe with it, bounded and until
//! the launcher stops it. A bounded drain keeps at most its bound and reads and discards the rest, so the writer is
//! never held up by the bound.

use std::io::{self, Read};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;

/// The most a stopped drain reads of what is already in its pipe before it ends: more than any pipe buffers, so
/// nothing written before the stop is lost, and a writer that keeps writing cannot keep the drain alive.
const AFTER_STOP_BYTES: usize = 1_048_576;

/// What a drain read: the bytes it kept, and whether there were more than its bound.
pub(crate) struct Drained {
    /// The bytes kept, in the order they arrived.
    pub(crate) bytes: Vec<u8>,
    /// Whether the stream held more than was kept: more than the bound, or, after a stop, more than
    /// [`AFTER_STOP_BYTES`], so what was kept may be cut anywhere.
    pub(crate) over: bool,
    /// Whether the stream ended, its last writer gone, rather than the drain being stopped with a writer left.
    pub(crate) ended: bool,
}

/// How much a drain keeps: at most `own` bytes, and, with `shared`, only while bytes are left in an allowance it
/// shares with other drains. What it takes from the allowance is its caller's to give back.
pub(crate) struct Limit {
    pub(crate) own: usize,
    pub(crate) shared: Option<Arc<AtomicUsize>>,
}

impl Limit {
    /// Keep at most `own` bytes.
    pub(crate) const fn of(own: usize) -> Self {
        Self { own, shared: None }
    }

    /// How many of `count` more bytes may be kept after `kept`, taken from the shared allowance.
    fn room(&self, kept: usize, count: usize) -> usize {
        let wanted = self.own.saturating_sub(kept).min(count);
        let Some(shared) = &self.shared else {
            return wanted;
        };
        let mut taken = 0;
        let _ = shared.fetch_update(Ordering::AcqRel, Ordering::Acquire, |left| {
            taken = left.min(wanted);
            Some(left - taken)
        });
        taken
    }
}

/// A drain running on its own thread, ending with what `then` made of what it read.
pub(crate) struct Drain<T = io::Result<Drained>>(JoinHandle<T>);

impl Drain {
    /// Start draining `stream`, keeping what `limit` allows (`None` keeps everything). Without `stop` the drain reads
    /// to the end of the stream. With it, the drain also ends once `stop` is raised: it then reads what is already in
    /// the pipe, at most [`AFTER_STOP_BYTES`], and ends, so a stream whose writer stays open or keeps writing, such as
    /// one a program's descendant inherited, never holds it.
    ///
    /// A drain that cannot start drops its stream, so the writer sees a closed pipe instead of a full one.
    pub(crate) fn start<R>(stream: R, limit: Option<Limit>, stop: Option<Arc<Stop>>) -> io::Result<Self>
    where
        R: Read + AsFd + Send + 'static,
    {
        Self::start_then(stream, limit, stop, |drained| drained)
    }

    /// Wait for the drain to end and take what it read.
    pub(crate) fn finish(self) -> io::Result<Drained> {
        self.join()?
    }
}

impl<T: Send + 'static> Drain<T> {
    /// Start a drain as [`Drain::start`] does that hands what it read to `then` on its own thread as it ends.
    pub(crate) fn start_then<R, F>(
        stream: R,
        limit: Option<Limit>,
        stop: Option<Arc<Stop>>,
        then: F,
    ) -> io::Result<Self>
    where
        R: Read + AsFd + Send + 'static,
        F: FnOnce(io::Result<Drained>) -> T + Send + 'static,
    {
        std::thread::Builder::new()
            .spawn(move || then(drain(stream, limit.as_ref(), stop.as_deref())))
            .map(Self)
    }

    /// Whether the drain has ended.
    pub(crate) fn is_finished(&self) -> bool {
        self.0.is_finished()
    }

    /// Wait for the drain to end and take what `then` made.
    pub(crate) fn join(self) -> io::Result<T> {
        self.0.join().map_err(|_| io::Error::other("a stream drain panicked"))
    }
}

/// A signal many drains wait on together: once raised it stays raised, and every drain that waits on it sees it.
pub(crate) struct Stop {
    raised: OwnedFd,
    raise: OwnedFd,
}

impl Stop {
    /// A signal not yet raised.
    pub(crate) fn new() -> io::Result<Arc<Self>> {
        let (raised, raise) = io::pipe()?;
        Ok(Arc::new(Self {
            raised: raised.into(),
            raise: raise.into(),
        }))
    }

    /// Raise the signal. Its one byte is never read, so it stays readable for every drain.
    pub(crate) fn raise(&self) -> io::Result<()> {
        use std::io::Write;
        let mut raise = std::fs::File::from(self.raise.try_clone()?);
        raise.write_all(&[1])
    }
}

/// Read `stream` until its end, or until `stop` is raised and what was already in it has been read.
fn drain<R: Read + AsFd>(mut stream: R, limit: Option<&Limit>, stop: Option<&Stop>) -> io::Result<Drained> {
    let mut drained = Drained {
        bytes: Vec::new(),
        over: false,
        ended: false,
    };
    let mut chunk = vec![0; 64 * 1024];
    // After the stop: how much more may be read of what is already in the pipe.
    let mut after_stop: Option<usize> = None;
    loop {
        if let Some(stop) = stop {
            match after_stop {
                None => {
                    if wait(&stream, stop)? == Ready::Stop {
                        after_stop = Some(AFTER_STOP_BYTES);
                        continue;
                    }
                }
                Some(0) => {
                    drained.over = true;
                    return Ok(drained);
                }
                Some(_) => {
                    if !ready_now(&stream)? {
                        return Ok(drained);
                    }
                }
            }
        }
        let count = match stream.read(&mut chunk) {
            Ok(0) => {
                drained.ended = true;
                return Ok(drained);
            }
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if let Some(left) = after_stop.as_mut() {
            *left = left.saturating_sub(count);
        }
        let read = chunk.get(..count).unwrap_or_default();
        let room = limit.map_or(count, |limit| limit.room(drained.bytes.len(), count));
        drained.bytes.extend_from_slice(read.get(..room).unwrap_or_default());
        drained.over |= room < count;
    }
}

/// What woke a waiting drain.
#[derive(PartialEq, Eq)]
enum Ready {
    /// The stream has something to read, or its writer closed.
    Stream,
    /// The stop was raised; it wins over a stream that is also ready, so a busy writer cannot hide it.
    Stop,
}

/// Wait until `stream` has something to read or its writer closed, or `stop` is raised.
fn wait(stream: &impl AsFd, stop: &Stop) -> io::Result<Ready> {
    let [stream, stop] = poll([stream.as_fd().as_raw_fd(), stop.raised.as_raw_fd()], -1)?;
    if stop {
        return Ok(Ready::Stop);
    }
    if stream {
        return Ok(Ready::Stream);
    }
    Err(io::Error::other("a drain woke with nothing ready"))
}

/// Whether `stream` has something to read, or its writer closed, without waiting.
fn ready_now(stream: &impl AsFd) -> io::Result<bool> {
    let [ready] = poll([stream.as_fd().as_raw_fd()], 0)?;
    Ok(ready)
}

/// Poll `descriptors` for reading for at most `timeout` milliseconds (`-1` waits); which ones are ready.
fn poll<const N: usize>(descriptors: [i32; N], timeout: i32) -> io::Result<[bool; N]> {
    let mut polled = descriptors.map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    let count = libc::nfds_t::try_from(N).map_err(|_| io::Error::other("too many descriptors to poll"))?;
    loop {
        // SAFETY: `polled` holds `count` initialized records that live for the call; poll writes only `revents`.
        let ready = unsafe { libc::poll(polled.as_mut_ptr(), count, timeout) };
        if ready >= 0 {
            return Ok(polled.map(|record| record.revents != 0));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::{Drain, Stop};
    use incan_std_primitives::file::pipe_files;

    /// An unbounded drain without a stop reads everything to the end, in order, as reading to the end does.
    #[test]
    fn an_unbounded_drain_reads_to_the_end() -> std::io::Result<()> {
        let (reader, mut writer) = pipe_files()?;
        let drain = Drain::start(reader, None, None)?;
        let written = (0..200_000_u32).flat_map(u32::to_le_bytes).collect::<Vec<_>>();
        writer.write_all(&written)?;
        drop(writer);
        let drained = drain.finish()?;
        assert_eq!(drained.bytes, written);
        assert!(drained.ended && !drained.over);
        Ok(())
    }

    /// A bounded drain keeps its bound and goes on reading, so the writer never blocks on it.
    #[test]
    fn a_bounded_drain_keeps_its_bound_and_reads_the_rest() -> std::io::Result<()> {
        let (reader, mut writer) = pipe_files()?;
        let drain = Drain::start(reader, Some(super::Limit::of(1000)), None)?;
        writer.write_all(&[7; 1_000_000])?;
        drop(writer);
        let drained = drain.finish()?;
        assert_eq!(drained.bytes, [7; 1000]);
        assert!(drained.over);
        Ok(())
    }

    /// A stopped drain keeps what was written before the stop and ends although its writer is still open.
    #[test]
    fn a_stopped_drain_ends_with_its_writer_open() -> std::io::Result<()> {
        let (reader, mut writer) = pipe_files()?;
        let stop = Stop::new()?;
        let drain = Drain::start(reader, Some(super::Limit::of(1000)), Some(stop.clone()))?;
        writer.write_all(b"written before the stop")?;
        stop.raise()?;
        let drained = drain.finish()?;
        assert_eq!(drained.bytes, b"written before the stop");
        assert!(!drained.ended && !drained.over);
        drop(writer);
        Ok(())
    }

    /// A drain that reads its whole allowance after the stop is over its bound even when it kept every byte it read, so
    /// a stream cut there never looks whole.
    #[test]
    fn a_drain_that_runs_out_after_the_stop_is_over() -> std::io::Result<()> {
        let (reader, mut writer) = pipe_files()?;
        let stop = Stop::new()?;
        stop.raise()?;
        let busy = std::thread::spawn(move || while writer.write_all(&[7; 4096]).is_ok() {});
        while !super::ready_now(&reader)? {
            std::thread::yield_now();
        }
        let endless = Endless(reader);
        let drained = Drain::start(endless, None, Some(stop))?.finish()?;
        assert_eq!(drained.bytes.len(), super::AFTER_STOP_BYTES);
        assert!(drained.over && !drained.ended);
        busy.join().map_err(|_| std::io::Error::other("the writer panicked"))
    }

    /// A pipe that always has bytes ready and hands out a full buffer each time, however slowly its writer fills it.
    struct Endless(std::fs::File);

    impl std::io::Read for Endless {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            buffer.fill(7);
            Ok(buffer.len())
        }
    }

    impl std::os::fd::AsFd for Endless {
        fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
            self.0.as_fd()
        }
    }

    /// A writer that keeps writing cannot keep a stopped drain alive: the drain reads what is in the pipe once and
    /// ends, and the writer then finds the pipe closed.
    #[test]
    fn a_writer_that_keeps_writing_does_not_hold_a_stopped_drain() -> std::io::Result<()> {
        let (reader, mut writer) = pipe_files()?;
        let stop = Stop::new()?;
        let drain = Drain::start(reader, Some(super::Limit::of(1000)), Some(stop.clone()))?;
        let busy = std::thread::spawn(move || {
            loop {
                if let Err(error) = writer.write_all(&[7; 4096]) {
                    return error.kind();
                }
            }
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        stop.raise()?;
        let drained = drain.finish()?;
        assert_eq!(drained.bytes.len(), 1000);
        assert!(drained.over);
        let ended = busy.join().map_err(|_| std::io::Error::other("the writer panicked"))?;
        assert_eq!(ended, std::io::ErrorKind::BrokenPipe);
        Ok(())
    }
}

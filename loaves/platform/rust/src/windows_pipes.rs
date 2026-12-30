//! Windows pipe transfers whose owner can cancel them from another thread.
//!
//! The Unix backend in `process_boundary` waits on each pipe beside a wake pipe. Windows has no such wait for the
//! synchronous transfers of an anonymous pipe, so cancellation marks the shared state and then cancels each transfer
//! the kernel still holds, until none is left.

use std::ffi::c_void;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, OwnedHandle, RawHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Cancel every pending I/O request of this process on `handle`; a null `overlapped` selects all of them.
    fn CancelIoEx(handle: RawHandle, overlapped: *mut c_void) -> i32;
}

/// Pipe ends whose blocked transfers their owner can end from another thread.
///
/// [`PipeCancellation::cancel`] ends every pending and later transfer through the attached pipe ends. It returns once
/// no attached end has a transfer in the kernel. It creates nothing beyond the shared state of its attached ends. It
/// does not keep an end open: dropping a [`CancellablePipe`] closes its pipe end at once, as on Unix, so the other end
/// sees end of input or a closed reader.
pub struct PipeCancellation {
    /// Set before any pending transfer is cancelled, so a transfer that starts later stops before it waits.
    cancelled: Arc<AtomicBool>,
    /// Every attached end, upgraded while it is cancelled so its handle cannot be closed and reused meanwhile; an end
    /// that was dropped is closed already and is skipped.
    attached: Vec<Weak<AttachedPipe>>,
}

/// One pipe end and whether a transfer through it may be waiting in the kernel.
struct AttachedPipe {
    /// The owned pipe end.
    file: File,
    /// Set from just before a transfer reads the cancellation state until the transfer returns.
    busy: AtomicBool,
}

/// One attached pipe end. A cancelled transfer returns an error rather than waiting for the other end.
pub struct CancellablePipe {
    /// The end shared with its cancellation.
    pipe: Arc<AttachedPipe>,
    /// The shared cancellation state.
    cancelled: Arc<AtomicBool>,
}

impl PipeCancellation {
    /// Create the shared cancellation state.
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            cancelled: Arc::default(),
            attached: Vec::new(),
        })
    }

    /// Take ownership of a child's pipe end and make its transfers cancellable.
    pub fn attach(&mut self, end: impl Into<OwnedHandle>) -> io::Result<CancellablePipe> {
        let pipe = Arc::new(AttachedPipe {
            file: File::from(end.into()),
            busy: AtomicBool::new(false),
        });
        self.attached.push(Arc::downgrade(&pipe));
        Ok(CancellablePipe {
            pipe,
            cancelled: Arc::clone(&self.cancelled),
        })
    }

    /// End every pending and later transfer through the attached pipe ends. A transfer marks itself busy before it
    /// reads the cancellation state, so it either sees cancellation and stops, or is still busy here and is cancelled
    /// again until it returns. Repeated calls change nothing.
    pub fn cancel(&mut self) {
        self.cancelled.store(true, Ordering::SeqCst);
        for pipe in self.attached.iter().filter_map(Weak::upgrade) {
            while pipe.busy.load(Ordering::SeqCst) {
                // SAFETY: the upgraded `pipe` keeps the handle open for this call; a null overlapped pointer selects
                // every request.
                unsafe { CancelIoEx(pipe.file.as_raw_handle(), std::ptr::null_mut()) };
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

impl CancellablePipe {
    /// Run one transfer unless the owner cancelled, marking it busy for as long as the kernel may hold it.
    fn transfer(&self, operation: impl FnOnce(&File) -> io::Result<usize>) -> io::Result<usize> {
        self.pipe.busy.store(true, Ordering::SeqCst);
        let result = if self.cancelled.load(Ordering::SeqCst) {
            Err(io::Error::other("the owner cancelled this pipe transfer"))
        } else {
            operation(&self.pipe.file)
        };
        self.pipe.busy.store(false, Ordering::SeqCst);
        match result {
            Err(_) if self.cancelled.load(Ordering::SeqCst) => {
                Err(io::Error::other("the owner cancelled this pipe transfer"))
            }
            result => result,
        }
    }
}

impl Read for CancellablePipe {
    /// Read what the pipe has, waiting for input, end of file or cancellation.
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.transfer(|mut file| file.read(buffer))
    }
}

impl Write for CancellablePipe {
    /// Write what the pipe accepts, waiting for room, a closed reader or cancellation.
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.transfer(|mut file| file.write(buffer))
    }

    /// A pipe end holds no buffered bytes.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};

    use super::PipeCancellation;

    /// Cancellation ends a read and a write that wait on pipes whose other ends stay open and idle.
    #[test]
    fn cancellation_ends_waiting_pipe_transfers() -> Result<(), Box<dyn std::error::Error>> {
        let (input, _held_writer) = std::io::pipe()?;
        let (_held_reader, output) = std::io::pipe()?;
        let mut cancellation = PipeCancellation::new()?;
        let mut reader = cancellation.attach(input)?;
        let mut writer = cancellation.attach(output)?;
        let read = std::thread::spawn(move || reader.read(&mut [0; 16]).is_err());
        let write = std::thread::spawn(move || writer.write_all(&vec![0; 1 << 20]).is_err());
        std::thread::sleep(Duration::from_millis(50));
        let started = Instant::now();
        cancellation.cancel();
        let ended = [read.join(), write.join()];
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(matches!(ended, [Ok(true), Ok(true)]));
        Ok(())
    }

    /// Dropping an attached writer closes its pipe at once: the reader reaches end of input while the cancellation
    /// still lives, and a later cancellation skips the dropped end.
    #[test]
    fn a_dropped_writer_ends_the_readers_input() -> Result<(), Box<dyn std::error::Error>> {
        let (input, output) = std::io::pipe()?;
        let mut cancellation = PipeCancellation::new()?;
        let mut reader = cancellation.attach(input)?;
        let mut writer = cancellation.attach(output)?;
        writer.write_all(b"last")?;
        drop(writer);
        let (sent, received) = std::sync::mpsc::channel();
        let read = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = sent.send(
                reader
                    .read_to_end(&mut bytes)
                    .map(|_| bytes)
                    .is_ok_and(|bytes| bytes == b"last"),
            );
        });
        let ended = received.recv_timeout(Duration::from_secs(5));
        cancellation.cancel();
        assert_eq!(ended, Ok(true));
        read.join().map_err(|_| "the reader panicked")?;
        Ok(())
    }

    /// Attached ends carry bytes until the owner cancels; after that every transfer is refused, and a second
    /// cancellation changes nothing.
    #[test]
    fn attached_pipes_transfer_until_cancelled() -> Result<(), Box<dyn std::error::Error>> {
        let (input, output) = std::io::pipe()?;
        let mut cancellation = PipeCancellation::new()?;
        let mut reader = cancellation.attach(input)?;
        let mut writer = cancellation.attach(output)?;
        writer.write_all(b"ping")?;
        writer.flush()?;
        let mut received = [0; 4];
        reader.read_exact(&mut received)?;
        assert_eq!(&received, b"ping");
        cancellation.cancel();
        cancellation.cancel();
        assert!(writer.write(b"late").is_err());
        assert!(reader.read(&mut received).is_err());
        Ok(())
    }
}

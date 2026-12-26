//! Closing a connection after its last answer so that the peer reads the answer on every host.
//!
//! Windows discards an answer already sent and resets the peer (`WSAECONNRESET`, 10054) when a connection is closed
//! while input the closing end never read is waiting. Unix delivers the answer either way. So a closing end first ends
//! its writing, then reads out what the peer still sends until the peer ends its stream, within a bound, and only then
//! closes.

use std::io::{self, Read};
use std::net::Shutdown;
use std::time::{Duration, Instant};

use crate::{LocalStream, wait_socket};

/// The most unread input a closing end reads out: the longest frame of a connection with its header, since a request
/// can be refused before any of it is read. A peer that sends more is closed on anyway.
pub const FINISH_BYTES: u64 = (16 << 20) + 8;

/// End this end's writing, then read out and drop what the peer still sends until it ends its stream, for at most
/// `bound` and at most [`FINISH_BYTES`]. The peer reads everything written before as an answer followed by the end of
/// the stream. A peer that is gone or resets ends the wait at once; only failing to end the writing is an error. The
/// caller closes the stream afterwards.
///
/// The wait asks the system whether the stream is ready and then reads without blocking. A blocking read would wait out
/// the whole bound now and then, because Windows does not always wake one for a peer that closes as the read starts.
pub fn finish_stream(stream: &LocalStream, bound: Duration) -> io::Result<()> {
    stream.shutdown(Shutdown::Write)?;
    stream.set_nonblocking(true)?;
    let deadline = Instant::now() + bound;
    let mut buffer = [0_u8; 8192];
    let mut drained: u64 = 0;
    let mut reader = stream;
    while drained < FINISH_BYTES {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        // One more millisecond, so that a rest of less than one still waits.
        let milliseconds = i64::try_from(left.as_millis()).unwrap_or(i64::MAX).saturating_add(1);
        if !wait_socket(stream, false, milliseconds)? {
            continue;
        }
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => drained += u64::try_from(count).unwrap_or(u64::MAX),
            Err(error) if matches!(error.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) => {}
            // The peer is gone: nothing more can be done for the answer.
            Err(_) => break,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::finish_stream;
    use crate::LocalStream;
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};

    /// How long a peer below leaves its answer waiting. An answer that a reset discards is still read by a peer that
    /// already waits for it, so only a later read shows whether it survived.
    const BUSY: Duration = Duration::from_millis(50);

    /// A peer that wrote input the closing end never read still reads the closing end's answer and then the end of
    /// the stream: the input is read out before the close, so no host resets the connection over it.
    #[test]
    fn an_answer_survives_a_close_with_unread_input() -> Result<(), Box<dyn std::error::Error>> {
        let (closing, mut peer) = LocalStream::pair()?;
        peer.write_all(&[7_u8; 4096])?;
        (&closing).write_all(b"refused")?;
        let finishing = std::thread::spawn(move || -> std::io::Result<()> {
            finish_stream(&closing, Duration::from_secs(5))?;
            drop(closing);
            Ok(())
        });
        std::thread::sleep(BUSY);
        peer.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut answer = Vec::new();
        peer.read_to_end(&mut answer)?;
        drop(peer);
        finishing.join().map_err(|_| "the closing thread panicked")??;
        assert_eq!(answer, b"refused");
        Ok(())
    }

    /// A peer whose whole frame, the longest one there is, is refused after its header still sends it and reads the
    /// answer.
    #[test]
    fn an_answer_survives_a_close_with_the_longest_frame_unread() -> Result<(), Box<dyn std::error::Error>> {
        let (closing, mut peer) = LocalStream::pair()?;
        let finishing = std::thread::spawn(move || -> std::io::Result<()> {
            (&closing).read_exact(&mut [0; 8])?;
            (&closing).write_all(b"refused")?;
            finish_stream(&closing, Duration::from_secs(10))
        });
        peer.write_all(&vec![7_u8; 8 + (16 << 20)])?;
        std::thread::sleep(BUSY);
        peer.set_read_timeout(Some(Duration::from_secs(10)))?;
        let mut answer = Vec::new();
        peer.read_to_end(&mut answer)?;
        drop(peer);
        finishing.join().map_err(|_| "the closing thread panicked")??;
        assert_eq!(answer, b"refused");
        Ok(())
    }

    /// A peer that neither sends nor closes holds a closing end no longer than its bound.
    #[test]
    fn a_silent_peer_holds_a_close_only_for_its_bound() -> Result<(), Box<dyn std::error::Error>> {
        let (closing, _peer) = LocalStream::pair()?;
        let started = Instant::now();
        finish_stream(&closing, Duration::from_millis(200))?;
        let held = started.elapsed();
        assert!(
            held >= Duration::from_millis(150),
            "the close did not wait for the peer: {held:?}"
        );
        assert!(held < Duration::from_secs(3), "the close outlasted its bound: {held:?}");
        Ok(())
    }
}

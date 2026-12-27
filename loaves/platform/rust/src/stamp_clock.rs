//! The clock a host stamps file times from, and the one rule by which a file's last change counts as settled.
//!
//! A rewrite that lands in the same tick of the file-time clock as the change before it keeps every time, so only
//! the bytes tell the two apart. A reader may therefore trust a file's status as its identity only once this clock
//! has passed the file's last change: any later write then carries a newer time. Every settle check reads this clock.

/// The current time of the clock file times are stamped from, as seconds and nanoseconds since the Unix epoch, or
/// none when it cannot be read.
///
/// - Linux: the coarse realtime clock, which the kernel stamps file times from once per tick. Since Linux 6.13 a
///   filesystem with fine-grained times, such as ext4 or tmpfs, stamps a change from a finer clock once the file's
///   times were read since its last change. That time runs ahead of this clock, and the change settles at the next
///   tick, as one stamped from this clock does.
/// - macOS and other Unix hosts: the realtime clock.
/// - Windows: the system time as `GetSystemTimeAsFileTime` gives it, the coarse clock NTFS stamps file times from. The
///   precise clock behind `SystemTime::now()` runs ahead of the stamped times, so with it a change looks settled while
///   a rewrite can still keep the old time.
///
/// A limit on every host: a file on a network drive is stamped by the server's clock, which this clock does not
/// read, so there a change can look settled too early.
///
/// A limit on Windows: a write through a mapped view (`CreateFileMapping`, `MapViewOfFile`) need not update the
/// last-write time, as Microsoft documents, so a settled status there does not prove the bytes are unchanged when
/// another program may rewrite the file in place.
pub fn stamp_clock() -> Option<(i64, i64)> {
    host::now()
}

/// Whether a file whose newest change (the later of its modified and changed times) is `newest` has settled by
/// `now`, read from [`stamp_clock`] before the file's bytes: only once the clock has strictly passed that change. A
/// whole-second time, as a file system without finer times keeps, waits for its second to pass. An unread clock
/// settles nothing.
pub fn settled_change(newest: (i64, i64), now: Option<(i64, i64)>) -> bool {
    now.is_some_and(|now| if newest.1 == 0 { now.0 > newest.0 } else { now > newest })
}

#[cfg(unix)]
mod host {
    /// The clock Linux stamps file times from: its coarse realtime clock.
    #[cfg(target_os = "linux")]
    const STAMP_CLOCK: libc::clockid_t = libc::CLOCK_REALTIME_COARSE;
    /// The clock the kernel stamps file times from: the realtime clock.
    #[cfg(not(target_os = "linux"))]
    const STAMP_CLOCK: libc::clockid_t = libc::CLOCK_REALTIME;

    /// The stamp clock's time as seconds and nanoseconds, or none when the clock cannot be read.
    pub(super) fn now() -> Option<(i64, i64)> {
        let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: `now` is a valid, writable `timespec` for the whole call.
        (unsafe { libc::clock_gettime(STAMP_CLOCK, &mut now) } == 0).then_some((now.tv_sec, now.tv_nsec))
    }
}

#[cfg(windows)]
mod host {
    /// `FILETIME`: 100-nanosecond ticks since 1601, in two halves.
    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// Write the current system time, as file times are stamped from it, into `time`.
        fn GetSystemTimeAsFileTime(time: *mut FileTime);
    }

    /// The system time as `GetSystemTimeAsFileTime` gives it, in seconds and nanoseconds since the Unix epoch, or none
    /// when it does not fit.
    pub(super) fn now() -> Option<(i64, i64)> {
        let mut time = FileTime::default();
        // SAFETY: the call writes one structure of the declared type.
        unsafe { GetSystemTimeAsFileTime(&raw mut time) };
        let ticks = i64::try_from((u64::from(time.high) << 32) | u64::from(time.low)).ok()?;
        Some(super::unix_time(ticks))
    }
}

/// Seconds between 1601-01-01, the Windows epoch, and 1970-01-01, the Unix epoch.
#[cfg_attr(not(windows), allow(dead_code))]
const WINDOWS_EPOCH_OFFSET: i64 = 11_644_473_600;

/// Windows ticks are 100 nanoseconds.
#[cfg_attr(not(windows), allow(dead_code))]
const TICKS_PER_SECOND: i64 = 10_000_000;

/// Convert Windows ticks since 1601 into Unix seconds and nanoseconds, the nanoseconds always in `0..10^9`.
#[cfg_attr(not(windows), allow(dead_code))]
fn unix_time(ticks: i64) -> (i64, i64) {
    (
        ticks.div_euclid(TICKS_PER_SECOND) - WINDOWS_EPOCH_OFFSET,
        ticks.rem_euclid(TICKS_PER_SECOND) * 100,
    )
}

#[cfg(test)]
mod tests {
    use super::{settled_change, stamp_clock, unix_time};

    /// A change settles only once the clock is strictly past it, and a whole-second change once its second passes.
    #[test]
    fn a_change_settles_only_after_the_clock_passes_it() {
        assert!(!settled_change((10, 5), Some((10, 5))));
        assert!(settled_change((10, 5), Some((10, 6))));
        assert!(!settled_change((10, 0), Some((10, 999_999_999))));
        assert!(settled_change((10, 0), Some((11, 0))));
        assert!(!settled_change((10, 5), None));
    }

    /// The clock reads on this host and is past the Unix epoch.
    #[test]
    fn the_stamp_clock_reads() {
        let read = stamp_clock();
        assert!(read.is_some_and(|(seconds, nanos)| seconds > 1_700_000_000 && (0..1_000_000_000).contains(&nanos)));
    }

    /// Windows ticks convert to Unix seconds and nanoseconds on both sides of the Unix epoch.
    #[test]
    fn windows_ticks_become_unix_times() {
        assert_eq!(unix_time(116_444_736_000_000_000), (0, 0));
        assert_eq!(unix_time(116_444_736_000_000_001), (0, 100));
        assert_eq!(unix_time(116_444_735_999_999_999), (-1, 999_999_900));
    }

    /// A file is stamped from this clock: its time lies between a reading before the write and one after it. A clock
    /// that ran ahead of the stamps would call a file settled that can still change within its time.
    #[cfg(windows)]
    #[test]
    fn a_file_is_stamped_between_two_readings() -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().join(format!("incan-stamped-{}", std::process::id()));
        for round in 0..300 {
            let before = stamp_clock().ok_or("no clock")?;
            std::fs::write(&path, format!("{round}"))?;
            let stamp = std::fs::metadata(&path)?
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)?;
            let after = stamp_clock().ok_or("no clock")?;
            let stamp = (i64::try_from(stamp.as_secs())?, i64::from(stamp.subsec_nanos()));
            assert!(before <= stamp && stamp <= after, "{before:?} {stamp:?} {after:?}");
            assert!(!settled_change(stamp, Some(before)));
        }
        std::fs::remove_file(&path)?;
        Ok(())
    }
}

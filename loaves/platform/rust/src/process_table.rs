//! Every live process this user may read, from one walk of the host's process list, with its identity and readings.
//!
//! One record per process: its id, its parent's id, its process group, its start time, whether this user owns it,
//! its current and its largest footprint, its resident bytes, its processor time and its name. A caller confirms a
//! process by its id and start time together before it signals or ends it, since an id alone can name another process
//! by then. The command line is not part of the walk: it is read per process (`process_arguments`).

use std::fmt::Write as _;
use std::io;

#[cfg(target_os = "macos")]
#[path = "process_table/darwin.rs"]
mod host;
#[cfg(target_os = "linux")]
#[path = "process_table/linux.rs"]
mod host;
#[cfg(windows)]
#[path = "process_table/windows.rs"]
mod host;

/// One live process, as [`process_records`] reads it.
///
/// 0. Its id.
/// 1. Its parent's id; 0 when it has none that still runs, which Windows tells only by start times.
/// 2. The process group it belongs to; none on Windows, which has no numbered groups (a Job Object holds a tree there).
/// 3. Its start time, which never changes, in the host's own unit: microseconds since 1970 on macOS, clock ticks since
///    boot on Linux, 100 ns steps since 1601 on Windows. It compares only with another reading of this host.
/// 4. Whether this process's user owns it.
/// 5. Its current footprint in bytes: the physical footprint on macOS, the resident set on Linux, the private committed
///    bytes on Windows.
/// 6. The largest footprint it ever had, read the same way (the resident set's peak on Linux).
/// 7. Its resident bytes, shared pages included.
/// 8. Its processor time, user plus system, in nanoseconds.
/// 9. Its program's name as the kernel keeps it, a part that is not valid Unicode replaced.
///
/// A reading the host does not give for this process, such as the memory of another user's process on macOS or of a
/// kernel thread on Linux, is none.
pub type ProcessRecord = (
    i64,
    i64,
    Option<i64>,
    i64,
    bool,
    Option<u64>,
    Option<u64>,
    Option<u64>,
    Option<u64>,
    String,
);

/// Every live process this user may read, from one walk of the host's process list.
///
/// What a caller may rely on:
/// - The list is a snapshot in no order. A process that starts or ends during the walk can be in it or not; one that
///   cannot be read, or that has ended and waits to be reaped, is left out, and neither fails the walk.
/// - A process this user may not read at all, such as one of the system on Windows, is left out.
/// - The id and the start time together name one process for good.
///
/// A host without a process list answers `Unsupported`.
pub fn process_records() -> io::Result<Vec<ProcessRecord>> {
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    {
        host::process_records()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no process list on this host",
        ))
    }
}

/// Return one tab-separated row per live process that this user owns and whose memory the host reads: its id, its
/// parent's id, its current and its largest footprint, its resident bytes and its name, from [`process_records`].
///
/// This text is the older form of the list, kept for the scripts that the seed toolchain compiles against its own
/// Platform; everything else reads the records.
pub fn process_table_text() -> io::Result<String> {
    Ok(table_text(&process_records()?))
}

/// The rows of [`process_table_text`] for `records`.
fn table_text(records: &[ProcessRecord]) -> String {
    let mut table = String::new();
    for (id, parent, _, _, owned, footprint, peak, resident, _, name) in records {
        if let (true, Some(footprint), Some(peak), Some(resident)) = (owned, footprint, peak, resident) {
            let name = name.replace(['\t', '\n'], " ");
            // Writing to a String does not fail.
            let _ = writeln!(table, "{id}\t{parent}\t{footprint}\t{peak}\t{resident}\t{name}");
        }
    }
    table
}

/// One record from a process's `stat` line and `status` record: none for a process that has ended or a record that
/// cannot be read.
///
/// The `stat` fields are read after the last `)`, since the name between the parentheses may hold spaces,
/// parentheses and line breaks. The name is that text as it stands, since the `status` record escapes a line break and
/// a backslash in it. The footprint is the resident set (`VmRSS`), as `current_process_footprint` reads it here, and
/// the largest one its peak (`VmHWM`); a process without a user address space, such as a kernel thread, has neither.
#[cfg(any(target_os = "linux", test))]
fn linux_record(pid: i64, stat: &str, status: &str, user: u32, processor: Option<u64>) -> Option<ProcessRecord> {
    let (named, fields) = stat.rsplit_once(')')?;
    let (_, name) = named.split_once('(')?;
    let fields: Vec<&str> = fields.split_whitespace().collect();
    if linux_process_ended(&fields) {
        return None;
    }
    let parent = fields.get(1)?.parse().ok()?;
    let group = fields.get(2)?.parse().ok()?;
    // The same field as `ProcessProbe::stamp`, so the two compare.
    let started = fields.get(19)?.parse().ok()?;
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':').map(str::trim))
    };
    let owner: u32 = field("Uid")?.split_whitespace().next()?.parse().ok()?;
    let bytes = |name: &str| {
        field(name)
            .and_then(|value| value.split_whitespace().next()?.parse::<u64>().ok())
            .and_then(|kib| kib.checked_mul(1024))
    };
    let resident = bytes("VmRSS");
    Some((
        pid,
        parent,
        Some(group),
        started,
        owner == user,
        resident,
        bytes("VmHWM"),
        resident,
        processor,
        name.to_owned(),
    ))
}

/// Whether the fields of a Linux `stat` line after the name, from the state on, tell that the process has ended: it is
/// dead, or a zombie whose threads have all ended and that waits to be reaped.
///
/// The state is that of the process's first thread, so a process whose first thread has ended while another still
/// runs shows a zombie too; its thread count (the 18th of these fields), which still counts the first thread until the
/// process is reaped, tells the two apart.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn linux_process_ended(fields: &[&str]) -> bool {
    match fields.first() {
        Some(&("X" | "x")) => true,
        Some(&"Z") => fields
            .get(17)
            .and_then(|threads| threads.parse::<u64>().ok())
            .is_none_or(|threads| threads <= 1),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{ProcessRecord, linux_record, process_records, table_text};

    /// This process is listed once, as its own, with its parent, its group on Unix, its memory, its processor time and
    /// its name; a second walk gives the same start time.
    #[test]
    fn this_process_is_listed_with_its_identity_and_readings() -> Result<(), Box<dyn std::error::Error>> {
        let own = i64::from(std::process::id());
        let first = process_records()?;
        let mine: Vec<&ProcessRecord> = first.iter().filter(|record| record.0 == own).collect();
        let [record] = mine.as_slice() else {
            return Err(format!("this process has {} records", mine.len()).into());
        };
        assert!(record.4, "this process is not listed as this user's");
        #[cfg(unix)]
        {
            // SAFETY: neither call has preconditions.
            let (parent, group) = unsafe { (i64::from(libc::getppid()), i64::from(libc::getpgrp())) };
            assert_eq!((record.1, record.2), (parent, Some(group)));
        }
        #[cfg(windows)]
        assert_eq!(record.2, None);
        let (footprint, peak, resident) = (
            record.5.ok_or("no footprint")?,
            record.6.ok_or("no largest footprint")?,
            record.7.ok_or("no resident bytes")?,
        );
        assert!(
            footprint > 0 && peak >= footprint && resident > 0,
            "{footprint} {peak} {resident}"
        );
        assert!(record.8.ok_or("no processor time")? > 0);
        let program = std::env::current_exe()?;
        let stem = program.file_stem().and_then(|stem| stem.to_str()).ok_or("no name")?;
        // macOS and Linux keep at most 15 or 16 bytes of the name.
        assert!(
            stem.starts_with(record.9.trim_end_matches(".exe")),
            "{} for {stem}",
            record.9
        );
        let again = process_records()?;
        let later = again.iter().find(|record| record.0 == own).map(|record| record.3);
        assert_eq!(later, Some(record.3));
        Ok(())
    }

    /// A child that has ended is not listed, also while it waits to be reaped; while it runs it is listed under this
    /// process. On Linux the child's record has the start time its probe reads and its name as the kernel keeps it,
    /// although that name holds spaces, parentheses, a line break and a backslash and the kernel cuts its last
    /// character in half; and a child whose first thread has ended while another still runs is listed and probed as
    /// running.
    #[cfg(unix)]
    #[test]
    fn a_child_is_listed_while_it_runs_and_not_once_it_has_ended() -> Result<(), Box<dyn std::error::Error>> {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let folder = crate::test_folder::TestFolder::new("listed")?;
        let name: &[u8] = b" x) (y\nz\\w abc\xc3\xa9";
        let program = if cfg!(target_os = "linux") {
            let link = folder
                .path()
                .join(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(name));
            std::os::unix::fs::symlink("/bin/cat", &link)?;
            link
        } else {
            std::path::PathBuf::from("/bin/cat")
        };
        let mut child = Command::new(program).stdin(Stdio::piped()).spawn()?;
        let pid = i64::from(child.id());
        let own = i64::from(std::process::id());
        let running = process_records()?.into_iter().find(|record| record.0 == pid);
        let probed = crate::ProcessProbe::open(pid)?.stamp()?;
        let parent = running.as_ref().map(|record| record.1);
        child.stdin.take().ok_or("no input")?.write_all(b"")?;
        let mut listed = true;
        for _ in 0..200 {
            listed = process_records()?.iter().any(|record| record.0 == pid);
            if !listed {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let status = child.wait()?;
        if cfg!(target_os = "linux") {
            let record = running.as_ref().ok_or("the running child is not listed")?;
            assert_eq!(
                Some(record.3),
                probed,
                "the record and the probe read other start times"
            );
            // The kernel keeps 15 bytes of the name.
            assert_eq!(record.9, String::from_utf8_lossy(&name[..15]));
        }
        assert_eq!(parent, Some(own));
        assert!(!listed, "the ended child {pid} stayed listed");
        assert!(status.success());
        #[cfg(target_os = "linux")]
        a_child_whose_first_thread_ended_runs()?;
        Ok(())
    }

    /// A Linux child whose first thread has ended while a second one still runs is a running process: the walk lists
    /// it and its probe reads its start time, though its `stat` line shows the first thread's zombie state.
    #[cfg(target_os = "linux")]
    fn a_child_whose_first_thread_ended_runs() -> Result<(), Box<dyn std::error::Error>> {
        use std::process::{Command, Stdio};

        let mut child = Command::new(std::env::current_exe()?)
            .args([
                "process_table::tests::a_child_that_ends_its_first_thread",
                "--exact",
                "--ignored",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        let observed = observe_first_thread_ended(i64::from(child.id()));
        child.kill()?;
        child.wait()?;
        let (listed, probed) = observed?;
        assert!(listed, "a running child whose first thread ended is not listed");
        assert!(
            probed.is_some(),
            "a running child whose first thread ended is probed as ended"
        );
        Ok(())
    }

    /// Started by the test above on Linux: end this process's first thread, and run on in another until the input
    /// ends.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "started as a child process by a_child_is_listed_while_it_runs_and_not_once_it_has_ended"]
    fn a_child_that_ends_its_first_thread() -> Result<(), Box<dyn std::error::Error>> {
        /// End the thread that receives the signal, and only that thread.
        extern "C" fn end_this_thread(_: libc::c_int) {
            // SAFETY: the exit system call ends the calling thread alone and touches no memory.
            unsafe { libc::syscall(libc::SYS_exit, 0) };
        }

        std::thread::spawn(|| {
            use std::io::Read as _;
            let _ = std::io::stdin().read_to_end(&mut Vec::new());
            // SAFETY: ending the process at once runs no handler, which the ended first thread could block.
            unsafe { libc::_exit(0) };
        });
        // SAFETY: the action is a zeroed record with an empty mask and a handler that only makes a system call, and
        // the signal goes to this process's own first thread, whose id is the process id.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = (end_this_thread as *const ()).addr();
            if libc::sigaction(libc::SIGUSR1, &raw const action, std::ptr::null_mut()) != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            let process = libc::getpid();
            if libc::syscall(libc::SYS_tgkill, process, process, libc::SIGUSR1) != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        // The thread above ends the process.
        loop {
            std::thread::park();
        }
    }

    /// Wait until the first thread of the child `pid` has ended, then whether the walk lists the child and what its
    /// probe reads.
    #[cfg(target_os = "linux")]
    fn observe_first_thread_ended(pid: i64) -> Result<(bool, Option<i64>), Box<dyn std::error::Error>> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let stat = String::from_utf8_lossy(&std::fs::read(format!("/proc/{pid}/stat"))?).into_owned();
            let state = stat
                .rsplit_once(')')
                .and_then(|(_, fields)| fields.split_whitespace().next());
            if state == Some("Z") {
                break;
            }
            if std::time::Instant::now() > deadline {
                return Err(format!("the first thread of {pid} did not end: {stat}").into());
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let listed = process_records()?.iter().any(|record| record.0 == pid);
        Ok((listed, crate::ProcessProbe::open(pid)?.stamp()?))
    }

    /// Only this user's processes whose memory is read become rows, each of six columns, with a tab or line break in a
    /// name replaced.
    #[test]
    fn the_text_rows_hold_this_users_read_processes() {
        let record = |id, owned, footprint: Option<u64>, name: &str| -> ProcessRecord {
            (
                id,
                1,
                Some(1),
                5,
                owned,
                footprint,
                footprint,
                footprint,
                Some(9),
                name.to_owned(),
            )
        };
        let records = [
            record(10, true, Some(4096), "a\tb"),
            record(11, false, Some(4096), "other"),
            record(12, true, None, "unread"),
        ];
        assert_eq!(table_text(&records), "10\t1\t4096\t4096\t4096\ta b\n");
    }

    /// A Linux process's two records become one record in bytes, named as its `stat` line names it; an ended process
    /// and a broken line become none, a zombie with a second thread is a process whose first thread ended while
    /// another runs, and a kernel thread has no memory readings.
    #[test]
    fn a_linux_process_becomes_one_record() {
        let stat = "42 (incan (worker)) S 41 40 40 0 -1 4194560 1 0 0 0 0 0 0 0 20 0 1 0 98765 1 2";
        let status = "Name:\tincan (worker)\nPPid:\t41\nUid:\t501\t501\t501\t501\nVmHWM:\t    2048 kB\n\
                      VmRSS:\t    1024 kB\n";
        let expected = (
            42,
            41,
            Some(40),
            98765,
            true,
            Some(1 << 20),
            Some(2 << 20),
            Some(1 << 20),
            Some(7),
            "incan (worker)".to_owned(),
        );
        assert_eq!(linux_record(42, stat, status, 501, Some(7)), Some(expected));
        assert_eq!(
            linux_record(42, stat, status, 0, None).map(|record| record.4),
            Some(false)
        );
        let ended = stat.replacen(") S ", ") Z ", 1);
        assert_eq!(linux_record(42, &ended, status, 501, None), None);
        let first_ended = ended.replacen(" 20 0 1 0 98765", " 20 0 2 0 98765", 1);
        assert_eq!(
            linux_record(42, &first_ended, status, 501, None).map(|record| record.3),
            Some(98765)
        );
        assert_eq!(linux_record(42, "42 (cut) S 41", status, 501, None), None);
        let thread = linux_record(7, stat, "Name:\tkworker/0:1\nPPid:\t2\nUid:\t0\t0\t0\t0\n", 0, None);
        assert_eq!(
            thread.map(|record| (record.5, record.6, record.7)),
            Some((None, None, None))
        );
    }

    /// The text of this host has this process's row.
    #[test]
    fn the_text_has_this_processs_row() -> Result<(), Box<dyn std::error::Error>> {
        let own = std::process::id().to_string();
        let text = super::process_table_text()?;
        let row = text
            .lines()
            .find(|line| line.split('\t').next() == Some(own.as_str()))
            .ok_or("no row")?;
        assert_eq!(row.split('\t').count(), 6);
        Ok(())
    }
}

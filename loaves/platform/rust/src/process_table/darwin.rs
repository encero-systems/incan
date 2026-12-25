//! macOS: the kernel's list of process ids, then one BSD record and one usage record for each.

use std::ffi::CStr;
use std::io;
use std::mem::{size_of, zeroed};

use super::ProcessRecord;

/// Darwin's `SZOMB`: a process that has ended and waits to be reaped.
const ZOMBIE: u32 = 5;

/// List every process id once, then read each one; a process that ends or cannot be read meanwhile is left out.
pub(super) fn process_records() -> io::Result<Vec<ProcessRecord>> {
    // SAFETY: a null buffer asks only for the number of processes.
    let needed = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if needed <= 0 {
        return Err(io::Error::last_os_error());
    }
    // Room for processes that start between the two calls.
    let mut pids = vec![0 as libc::pid_t; usize::try_from(needed).map_err(io::Error::other)? + 256];
    let capacity = libc::c_int::try_from(pids.len() * size_of::<libc::pid_t>()).map_err(io::Error::other)?;
    // SAFETY: `pids` is writable for `capacity` bytes.
    let filled = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), capacity) };
    if filled < 0 {
        return Err(io::Error::last_os_error());
    }
    let count = usize::try_from(filled).map_err(io::Error::other)?.min(pids.len());
    // SAFETY: `getuid` has no preconditions.
    let user = unsafe { libc::getuid() };
    Ok(pids[..count].iter().filter_map(|&pid| record(pid, user)).collect())
}

/// One process's record, or none when it has ended, waits to be reaped or may not be read.
fn record(pid: libc::pid_t, user: libc::uid_t) -> Option<ProcessRecord> {
    if pid <= 0 {
        return None;
    }
    // SAFETY: `proc_bsdinfo` holds only integers and byte arrays, so the zeroed value is valid.
    let mut info: libc::proc_bsdinfo = unsafe { zeroed() };
    let size = libc::c_int::try_from(size_of::<libc::proc_bsdinfo>()).ok()?;
    // SAFETY: `info` is writable for `size` bytes, the record PROC_PIDTBSDINFO fills.
    let read = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    if read != size || info.pbi_status == ZOMBIE {
        return None;
    }
    // The same reading as `ProcessProbe::stamp`, so the two compare.
    let started = info
        .pbi_start_tvsec
        .checked_mul(1_000_000)?
        .checked_add(info.pbi_start_tvusec)?;
    // SAFETY: the kernel ends `pbi_name` with a NUL within its array; the zeroed buffer ends in NUL otherwise.
    let mut name = unsafe { CStr::from_ptr(info.pbi_name.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    if name.is_empty() {
        // SAFETY: as above, for the shorter command name.
        name = unsafe { CStr::from_ptr(info.pbi_comm.as_ptr()) }
            .to_string_lossy()
            .into_owned();
    }
    // Another user's usage may not be read: its readings are none.
    let usage = usage(pid);
    Some((
        i64::from(pid),
        i64::from(info.pbi_ppid),
        Some(i64::from(info.pbi_pgid)),
        i64::try_from(started).ok()?,
        info.pbi_uid == user,
        usage.map(|usage| usage.ri_phys_footprint),
        usage.map(|usage| usage.ri_lifetime_max_phys_footprint),
        usage.map(|usage| usage.ri_resident_size),
        usage.and_then(|usage| crate::mach_ticks_ns(usage.ri_user_time.checked_add(usage.ri_system_time)?).ok()),
        name,
    ))
}

/// The usage record of `pid`, or none when it may not be read.
fn usage(pid: libc::pid_t) -> Option<libc::rusage_info_v4> {
    // SAFETY: `rusage_info_v4` holds only integers, so the zeroed value is valid.
    let mut usage: libc::rusage_info_v4 = unsafe { zeroed() };
    // SAFETY: the buffer addresses a writable `rusage_info_v4`, the record the V4 flavor fills.
    let read = unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, (&raw mut usage).cast()) };
    (read == 0).then_some(usage)
}

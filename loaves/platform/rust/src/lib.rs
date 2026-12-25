//! The platform's only unsafe Rust: sanctioned host clock, resource-probe, storage-barrier and heap-release bindings
//! behind safe functions.
//!
//! RFC 005 refuses unsafe Rust calls from Incan. This facet contains only the OS calls needed to expose host-aligned
//! nanoseconds, host memory readings and process resource readings, the storage barrier a store publication orders its
//! graph with, the call that returns freed heap pages to the system and the signal that ends a started child's process
//! group, the Job Object that ends a child and its descendants on Windows, beside the threads that reap the children a
//! long-lived process starts and does not wait on, as they exit, the wait for one of a set of sockets to become
//! readable, the cancellation of a child's pending pipe transfers, the read and raise of the process's open-file limit,
//! and the filesystem attribute and scratch calls that supply a physical volume identity and stored entry names to
//! Oven; observation, process-tree policy, grant enforcement, publication, release policy and encoding stay in Incan.
//! Neither supported clock advances during suspend or follows wall-clock adjustments. Values compare across processes
//! on the same host boot.

#[cfg(target_os = "macos")]
use std::ffi::CStr;
#[cfg(target_os = "macos")]
use std::fmt::Write as _;
use std::io;
#[cfg(target_os = "macos")]
use std::sync::OnceLock;

pub use access_checks::access_checks_bypassed;
pub use endpoint_folder::endpoint_folder;
pub use filesystem_volume::{
    anonymous_input_clock, followed_volume, named_entry, opened_volume, timestamp_ns, volume_scratch,
};
pub use ownership::{
    EntropySource, create_private, only_owner_opens, only_owner_reaches, path_owner, peer_owner, refuse_writes,
    restrict_to_owner,
};
#[cfg(unix)]
pub use process_boundary::{
    CancellablePipe, LocalListener, LocalStream, PipeCancellation, ProcessProbe, dial_nonblocking, listener_descriptor,
    peer_pid, read_socket, spawn_unmasked, stream_descriptor, wait_socket, write_socket,
};
pub use process_group::{ProcessGroup, ended_by_kill, exit_code, exit_signal, kill_child, signal_name};
pub use process_leases::{hold_lease, open_free_lease};
pub use programs::{find_program, is_program};
pub use request_jobs::RequestJobs;
pub use search_path::{join_search_path, split_search_path};
pub use stamp_clock::{settled_change, stamp_clock};
#[cfg(windows)]
pub use windows_host::{NOFILE_UNLIMITED, kill_process_group, read_nofile, set_nofile, spawn_unmasked, wait_readable};
#[cfg(windows)]
pub use windows_job_pool::{JobPool, TakenJobs};
#[cfg(windows)]
pub use windows_measurements::{
    barrier_sync, current_process_footprint, raw_uptime_ns, windows_boot_session, windows_physical_memory,
};
#[cfg(windows)]
pub use windows_pipes::{CancellablePipe, PipeCancellation};
#[cfg(windows)]
pub use windows_sockets::{
    LocalListener, LocalStream, ProcessProbe, dial_nonblocking, listener_descriptor, peer_pid, read_socket,
    stream_descriptor, wait_socket, write_socket,
};

pub use compiler_containment::{
    CompilerPipe, ProgramContainment, contained_compiler, contained_compiler_with_jobs, contained_program,
    open_job_pool, refuse_writable_executable_grants,
};

mod access_checks;
mod compiler_containment;
mod endpoint_folder;
mod filesystem_volume;
#[cfg(test)]
mod local_sockets_tests;
mod ownership;
#[cfg(unix)]
mod process_boundary;
mod process_group;
mod process_leases;
mod programs;
mod request_jobs;
mod search_path;
mod stamp_clock;
#[cfg(windows)]
mod windows_build_tools;
#[cfg(windows)]
mod windows_host;
#[cfg(windows)]
mod windows_job_pool;
#[cfg(windows)]
mod windows_measurements;
#[cfg(windows)]
mod windows_ownership;
#[cfg(windows)]
mod windows_pipes;
#[cfg(windows)]
mod windows_sockets;

#[cfg(target_os = "macos")]
type MemoryReader = Option<
    unsafe extern "C" fn(
        libc::task_t,
        libc::vm_address_t,
        libc::vm_size_t,
        *mut *mut libc::c_void,
    ) -> libc::kern_return_t,
>;

#[cfg(target_os = "macos")]
unsafe extern "C" {
    /// libmalloc: write the address and length of an allocator-owned array of `task`'s malloc zones; `reader` reads a
    /// remote task's memory and is none for the current task.
    fn malloc_get_all_zones(
        task: libc::task_t,
        reader: MemoryReader,
        addresses: *mut *mut libc::vm_address_t,
        count: *mut libc::c_uint,
    ) -> libc::kern_return_t;

    /// libmalloc: return free pages of `zone` (every zone when null) to the system, up to `goal` bytes (all when zero).
    fn malloc_zone_pressure_relief(zone: *mut libc::c_void, goal: libc::size_t) -> libc::size_t;
}

/// Ask the system allocator to return its free heap pages, leaving live allocations untouched.
///
/// The system allocator keeps the pages of freed allocations, and the kernel charges them to the process footprint
/// until the allocator gives them back. macOS asks every malloc zone for pressure relief, which a zone may answer by
/// returning nothing; Linux with glibc trims the heap. When to release is the caller's policy.
#[cfg(target_os = "macos")]
pub fn release_free_heap() {
    // SAFETY: a null zone and a zero goal ask libmalloc to release every free page; no live memory is touched.
    unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
}

/// Ask the system allocator to return its free heap pages, leaving live allocations untouched.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn release_free_heap() {
    // SAFETY: malloc_trim only returns free heap pages to the system.
    unsafe { libc::malloc_trim(0) };
}

/// Other systems have no heap release; the call returns nothing to the system.
#[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
pub fn release_free_heap() {}

/// The value [`read_nofile`] reports for an unlimited count.
#[cfg(unix)]
pub const NOFILE_UNLIMITED: u64 = libc::RLIM_INFINITY;

/// Read both descriptor limits in one call. Incan interprets the returned limits and the kernel's infinity sentinel.
#[cfg(unix)]
pub fn read_nofile() -> io::Result<(u64, u64)> {
    let mut limits = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: limits is an exclusively borrowed, writable record with the layout required by getrlimit.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limits) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((limits.rlim_cur, limits.rlim_max))
}

/// Ask the kernel to set the descriptor soft limit while carrying the observed hard limit through unchanged.
#[cfg(unix)]
pub fn set_nofile(soft: u64, hard: u64) -> io::Result<()> {
    let limits = libc::rlimit {
        rlim_cur: soft,
        rlim_max: hard,
    };
    // SAFETY: limits is an initialized record of the layout setrlimit reads for RLIMIT_NOFILE.
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limits) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Read the shared raw monotonic host clock in nanoseconds, excluding time suspended.
///
/// macOS scales `mach_absolute_time` using its timebase; Linux selects `CLOCK_MONOTONIC_RAW`.
/// OS failures, invalid timebases and nanosecond overflow are errors, never fabricated timestamps.
#[cfg(target_os = "macos")]
pub fn raw_uptime_ns() -> io::Result<u64> {
    // SAFETY: This argument-free OS read has no pointer or caller-state preconditions.
    let ticks = unsafe { libc::mach_absolute_time() };
    mach_ticks_ns(ticks)
}

/// Scale mach absolute-time ticks to nanoseconds with the host's timebase, read once per process.
///
/// The clock and the kernel's per-process CPU times (`ri_user_time`, `ri_system_time`) count in these ticks; Intel
/// Macs have a one-to-one timebase and Apple silicon does not. An unreadable timebase or an overflow is an error.
#[cfg(target_os = "macos")]
fn mach_ticks_ns(ticks: u64) -> io::Result<u64> {
    static TIMEBASE: OnceLock<Result<(u32, u32), i32>> = OnceLock::new();
    let &(numer, denom) = TIMEBASE
        .get_or_init(|| {
            let mut timebase = libc::mach_timebase_info_data_t { numer: 0, denom: 0 };
            // SAFETY: The OS receives a valid, exclusively borrowed output structure of the declared layout.
            let status = unsafe { libc::mach_timebase_info(&mut timebase) };
            if status != libc::KERN_SUCCESS || timebase.numer == 0 || timebase.denom == 0 {
                return Err(status);
            }
            Ok((timebase.numer, timebase.denom))
        })
        .as_ref()
        .map_err(|status| io::Error::other(format!("mach timebase unavailable ({status})")))?;
    let nanos = u128::from(ticks) * u128::from(numer) / u128::from(denom);
    u64::try_from(nanos).map_err(|_| io::Error::other("mach ticks exceed u64 nanoseconds"))
}

/// Read this process's current physical footprint in bytes.
///
/// macOS returns the kernel's memory-pressure charge: dirty private pages plus compressed memory. Linux retains the
/// worker lifecycle's existing resident-page approximation until Linux footprint parity is implemented.
#[cfg(target_os = "macos")]
pub fn current_process_footprint() -> io::Result<u64> {
    let pid = libc::c_int::try_from(std::process::id()).map_err(io::Error::other)?;
    // SAFETY: `rusage_info_v4` holds only integers, so the zeroed value is valid.
    let mut usage: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer addresses a writable `rusage_info_v4`, the record the V4 flavor fills.
    if unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, (&raw mut usage).cast()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(usage.ri_phys_footprint)
}

/// Read bytes that every macOS malloc zone currently attributes to live allocations.
///
/// This intentionally differs from [`current_process_footprint`]: released allocations stop contributing here even
/// when malloc retains their pages and the kernel continues charging them to the process footprint.
#[cfg(target_os = "macos")]
pub fn current_process_live_allocated() -> io::Result<u64> {
    let mut addresses = std::ptr::null_mut();
    let mut count = 0;
    // SAFETY: the current task needs no remote-memory reader. malloc returns an internally owned array valid for this
    // process, and writes its address and element count into the exclusive output pointers.
    let status = unsafe { malloc_get_all_zones(libc::mach_task_self(), None, &raw mut addresses, &raw mut count) };
    if status != libc::KERN_SUCCESS {
        return Err(io::Error::other(format!("malloc zone enumeration failed ({status})")));
    }
    let count = usize::try_from(count).map_err(io::Error::other)?;
    if addresses.is_null() && count != 0 {
        return Err(io::Error::other("malloc zone enumeration returned no addresses"));
    }
    // SAFETY: successful enumeration returned exactly `count` zone addresses, valid in this current process.
    let zones = unsafe { std::slice::from_raw_parts(addresses, count) };
    let mut live = 0_u64;
    for address in zones {
        let mut statistics = libc::malloc_statistics_t {
            blocks_in_use: 0,
            size_in_use: 0,
            max_size_in_use: 0,
            size_allocated: 0,
        };
        // SAFETY: each enumerated address is a live malloc zone and `statistics` is an exclusive output. The
        // allocator owns synchronization for this read-only snapshot.
        unsafe { libc::malloc_zone_statistics(*address as *mut libc::malloc_zone_t, &raw mut statistics) };
        live = live
            .checked_add(u64::try_from(statistics.size_in_use).map_err(io::Error::other)?)
            .ok_or_else(|| io::Error::other("live allocated bytes exceed u64"))?;
    }
    Ok(live)
}

/// Refuse live-allocation observation where the platform has no malloc-zone implementation.
#[cfg(not(target_os = "macos"))]
pub fn current_process_live_allocated() -> io::Result<u64> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "live allocated bytes unavailable",
    ))
}

/// Read this process's current resident memory from `/proc/self/statm`.
#[cfg(target_os = "linux")]
pub fn current_process_footprint() -> io::Result<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm")?;
    let pages: u64 = statm
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| io::Error::other("/proc/self/statm has no resident field"))?
        .parse()
        .map_err(io::Error::other)?;
    // SAFETY: `sysconf` reads a configuration value and has no preconditions.
    let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).map_err(io::Error::other)?;
    Ok(pages.saturating_mul(page))
}

/// Refuse a footprint reading on a target without an implemented resource probe.
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn current_process_footprint() -> io::Result<u64> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "physical footprint unavailable",
    ))
}

/// Return one tab-separated row per live process owned by the current macOS user.
///
/// Each row is `pid`, parent pid, current physical footprint, lifetime maximum physical footprint, resident bytes and
/// the kernel process name. A process that exits between enumeration and either record read is omitted.
#[cfg(target_os = "macos")]
pub fn process_table_text() -> io::Result<String> {
    // SAFETY: a null buffer asks only for the number of processes.
    let needed = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if needed <= 0 {
        return Err(io::Error::last_os_error());
    }
    let mut pids = vec![0 as libc::pid_t; usize::try_from(needed).map_err(io::Error::other)? + 256];
    let capacity = libc::c_int::try_from(pids.len() * std::mem::size_of::<libc::pid_t>()).map_err(io::Error::other)?;
    // SAFETY: `pids` is writable for `capacity` bytes.
    let filled = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), capacity) };
    if filled < 0 {
        return Err(io::Error::last_os_error());
    }
    let count = usize::try_from(filled).map_err(io::Error::other)?.min(pids.len());
    // SAFETY: `getuid` has no preconditions.
    let uid = unsafe { libc::getuid() };
    let mut table = String::new();
    for &pid in &pids[..count] {
        if pid <= 0 {
            continue;
        }
        // SAFETY: `proc_bsdinfo` holds only integers and byte arrays, so the zeroed value is valid.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = libc::c_int::try_from(std::mem::size_of::<libc::proc_bsdinfo>()).map_err(io::Error::other)?;
        // SAFETY: `info` is writable for `size` bytes, the record PROC_PIDTBSDINFO fills.
        let read = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
        if read != size || info.pbi_uid != uid {
            continue;
        }
        // SAFETY: `rusage_info_v4` holds only integers, so the zeroed value is valid.
        let mut usage: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
        // SAFETY: the buffer addresses a writable `rusage_info_v4`, the record the V4 flavor fills.
        if unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, (&raw mut usage).cast()) } != 0 {
            continue;
        }
        // SAFETY: the kernel NUL-terminates `pbi_name` within its array; the zeroed buffer ends in NUL otherwise.
        let mut name = unsafe { CStr::from_ptr(info.pbi_name.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        if name.is_empty() {
            // SAFETY: as above, for the shorter command name.
            name = unsafe { CStr::from_ptr(info.pbi_comm.as_ptr()) }
                .to_string_lossy()
                .into_owned();
        }
        writeln!(
            table,
            "{}\t{}\t{}\t{}\t{}\t{}",
            pid,
            info.pbi_ppid,
            usage.ri_phys_footprint,
            usage.ri_lifetime_max_phys_footprint,
            usage.ri_resident_size,
            name.replace(['\t', '\n'], " ")
        )
        .map_err(io::Error::other)?;
    }
    Ok(table)
}

/// Return one tab-separated row per live process owned by the current Linux user, read from `/proc`.
///
/// The columns are the macOS adapter's. Linux reports no physical footprint, so the current footprint is `VmRSS`, as
/// [`current_process_footprint`] reads it, the lifetime maximum is `VmHWM`, the process's peak resident set, and the
/// resident bytes are `VmRSS`. A process that exits while it is read is omitted.
#[cfg(target_os = "linux")]
pub fn process_table_text() -> io::Result<String> {
    // SAFETY: `getuid` has no preconditions.
    let uid = unsafe { libc::getuid() };
    let mut table = String::new();
    for entry in std::fs::read_dir("/proc")? {
        let Ok(entry) = entry else { continue };
        let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok()) else {
            continue;
        };
        let Ok(status) = std::fs::read_to_string(entry.path().join("status")) else {
            continue;
        };
        if let Some(row) = linux_process_row(pid, &status, uid) {
            table.push_str(&row);
        }
    }
    Ok(table)
}

/// One process-table row from a `/proc/<pid>/status` record: nothing when another user owns the process, the record
/// lacks its owner or parent, or the process has exited: a zombie that no parent has reaped yet holds no memory and no
/// signal reaches it, so it is not live. A process without a user address space, such as a kernel thread, reports zero
/// bytes.
#[cfg(any(target_os = "linux", test))]
fn linux_process_row(pid: u32, status: &str, uid: u32) -> Option<String> {
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':').map(str::trim))
    };
    let owner: u32 = field("Uid")?.split_whitespace().next()?.parse().ok()?;
    if owner != uid || field("State").is_some_and(|state| state.starts_with('Z') || state.starts_with('X')) {
        return None;
    }
    let parent: u32 = field("PPid")?.parse().ok()?;
    let bytes = |name: &str| {
        field(name)
            .and_then(|value| value.split_whitespace().next()?.parse::<u64>().ok())
            .unwrap_or(0)
            .saturating_mul(1024)
    };
    let resident = bytes("VmRSS");
    let peak = bytes("VmHWM");
    let name = field("Name").unwrap_or("").replace(['\t', '\n'], " ");
    Some(format!("{pid}\t{parent}\t{resident}\t{peak}\t{resident}\t{name}\n"))
}

/// Refuse process-table observation where the platform has no process-table implementation.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn process_table_text() -> io::Result<String> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "process resource table unavailable",
    ))
}

/// The CPU time, user plus system, that the Linux process `pid` and all of its threads have used, in nanoseconds, or
/// none once it has ended.
///
/// This is the process's scheduler clock, which counts in nanoseconds. The user and system times of
/// `/proc/<pid>/stat` count in clock ticks, usually 100 a second, so they cannot tell a process that used 10 ms apart
/// from one that used a few microseconds.
#[cfg(target_os = "linux")]
pub fn linux_cpu_time(pid: i64) -> Option<u128> {
    let pid = libc::pid_t::try_from(pid).ok()?;
    let mut clock: libc::clockid_t = 0;
    // SAFETY: the pointer addresses a writable clock id.
    if unsafe { libc::clock_getcpuclockid(pid, &raw mut clock) } != 0 {
        return None;
    }
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: the pointer addresses a writable `timespec`.
    if unsafe { libc::clock_gettime(clock, &raw mut time) } != 0 {
        return None;
    }
    let seconds = u128::try_from(time.tv_sec).ok()?;
    let nanoseconds = u128::try_from(time.tv_nsec).ok()?;
    Some(seconds * 1_000_000_000 + nanoseconds)
}

/// No Linux scheduler clock is available on other kernels.
#[cfg(not(target_os = "linux"))]
pub fn linux_cpu_time(_pid: i64) -> Option<u128> {
    None
}

/// Read one macOS process's current and lifetime maximum physical footprint and its CPU time in nanoseconds.
#[cfg(target_os = "macos")]
pub fn darwin_process_usage(pid: i64) -> io::Result<(u64, u64, u64)> {
    let pid = libc::pid_t::try_from(pid).map_err(io::Error::other)?;
    // SAFETY: `rusage_info_v4` holds only integers, so the zeroed value is valid.
    let mut usage: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer addresses a writable `rusage_info_v4`, the record the V4 flavor fills.
    if unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, (&raw mut usage).cast()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let ticks = usage
        .ri_user_time
        .checked_add(usage.ri_system_time)
        .ok_or_else(|| io::Error::other(format!("CPU time of process {pid} exceeds u64")))?;
    Ok((
        usage.ri_phys_footprint,
        usage.ri_lifetime_max_phys_footprint,
        mach_ticks_ns(ticks)?,
    ))
}

/// Refuse Darwin process usage on another kernel.
#[cfg(not(target_os = "macos"))]
pub fn darwin_process_usage(_pid: i64) -> io::Result<(u64, u64, u64)> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "not a Darwin kernel"))
}

/// The most children of one process a process-tree reading lists.
#[cfg(target_os = "macos")]
const CHILD_LIST_LIMIT: usize = 1024;

/// List the live children of the macOS process `parent`; more than the listing limit is an error.
#[cfg(target_os = "macos")]
pub fn darwin_child_pids(parent: i64) -> io::Result<Vec<i32>> {
    let parent = libc::pid_t::try_from(parent).map_err(io::Error::other)?;
    let mut pids: Vec<libc::pid_t> = vec![0; CHILD_LIST_LIMIT];
    let capacity = libc::c_int::try_from(pids.len() * std::mem::size_of::<libc::pid_t>()).map_err(io::Error::other)?;
    // SAFETY: `pids` is writable for `capacity` bytes.
    let listed = unsafe { libc::proc_listchildpids(parent, pids.as_mut_ptr().cast(), capacity) };
    if listed < 0 {
        return Err(io::Error::last_os_error());
    }
    let count = usize::try_from(listed).map_err(io::Error::other)?;
    if count >= CHILD_LIST_LIMIT {
        return Err(io::Error::other(format!(
            "process {parent} has at least {CHILD_LIST_LIMIT} children"
        )));
    }
    pids.truncate(count);
    pids.retain(|pid| *pid > 0);
    Ok(pids)
}

/// Refuse Darwin child enumeration on another kernel.
#[cfg(not(target_os = "macos"))]
pub fn darwin_child_pids(_parent: i64) -> io::Result<Vec<i32>> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "not a Darwin kernel"))
}

/// Read one numeric Darwin `sysctl` by name, such as `hw.memsize_usable`: a 4- or 8-byte unsigned integer.
#[cfg(target_os = "macos")]
pub fn darwin_sysctl_number(name: &str) -> io::Result<u64> {
    let key = std::ffi::CString::new(name).map_err(io::Error::other)?;
    let mut value = [0_u8; 8];
    let mut size: libc::size_t = value.len();
    // SAFETY: `key` is NUL-terminated, `value` is writable for `size` bytes and `size` is an exclusive in-out length;
    // a null new value reads without writing.
    let status = unsafe {
        libc::sysctlbyname(
            key.as_ptr(),
            value.as_mut_ptr().cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 {
        return Err(io::Error::other(format!("{name}: {}", io::Error::last_os_error())));
    }
    match size {
        4 => Ok(u64::from(u32::from_ne_bytes([value[0], value[1], value[2], value[3]]))),
        8 => Ok(u64::from_ne_bytes(value)),
        other => Err(io::Error::other(format!(
            "{name}: a {other}-byte value is not a 4- or 8-byte integer"
        ))),
    }
}

/// Refuse a Darwin `sysctl` reading on another kernel.
#[cfg(not(target_os = "macos"))]
pub fn darwin_sysctl_number(name: &str) -> io::Result<u64> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("{name}: not a Darwin kernel"),
    ))
}

/// Send `SIGKILL` to every process of the process group `group`, which a child its owner started leads.
///
/// A group with no process left is not an error: its owner kills it to end it, and it has ended. Group 0 and 1 are
/// refused, since they name the caller's own group and every process.
///
/// Kept until `OwnedChild` uses [`ProcessGroup`]; then removed.
#[cfg(unix)]
pub fn kill_process_group(group: i64) -> io::Result<()> {
    let group = libc::pid_t::try_from(group).map_err(io::Error::other)?;
    if group <= 1 {
        return Err(io::Error::other(format!(
            "process group {group} is not one a started child leads"
        )));
    }
    // SAFETY: `killpg` takes plain integers and signals only the processes of `group`.
    if unsafe { libc::killpg(group, libc::SIGKILL) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        return Ok(());
    }
    Err(io::Error::other(format!("process group {group}: {error}")))
}

/// Read Linux's shared raw monotonic clock; invalid output and nanosecond overflow are errors.
#[cfg(target_os = "linux")]
pub fn raw_uptime_ns() -> io::Result<u64> {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: CLOCK_MONOTONIC_RAW is a valid clock selector and `time` is an exclusive, initialized output.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC_RAW, &mut time) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let seconds = u64::try_from(time.tv_sec).map_err(|_| io::Error::other("negative host clock"))?;
    let nanos = u64::try_from(time.tv_nsec).map_err(|_| io::Error::other("negative host nanoseconds"))?;
    if nanos >= 1_000_000_000 {
        return Err(io::Error::other("invalid host nanoseconds"));
    }
    seconds
        .checked_mul(1_000_000_000)
        .and_then(|value| value.checked_add(nanos))
        .ok_or_else(|| io::Error::other("host clock exceeds u64 nanoseconds"))
}

/// Unsupported targets refuse observation instead of substituting another clock contract.
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn raw_uptime_ns() -> io::Result<u64> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "raw host clock unavailable"))
}

/// Order a file's earlier writes on its device ahead of every later write, without flushing the drive's cache.
///
/// Apple filesystems take `F_BARRIERFSYNC`: it synchronizes the file as `fsync` does, then issues a barrier, so
/// writes queued before it reach stable storage before writes queued after it. A filesystem that refuses the barrier
/// gets `F_FULLFSYNC` (`sync_all`) instead, which is stronger, never weaker.
#[cfg(target_os = "macos")]
pub fn barrier_sync(path: &str) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let file = std::fs::File::open(path)?;
    // SAFETY: `file` keeps its descriptor open for the call, and `F_BARRIERFSYNC` takes no third argument.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_BARRIERFSYNC) } != -1 {
        return Ok(());
    }
    file.sync_all()
}

/// Elsewhere `fsync` (`sync_all`) already reaches stable storage in the order it is called.
#[cfg(not(any(target_os = "macos", windows)))]
pub fn barrier_sync(path: &str) -> io::Result<()> {
    std::fs::File::open(path)?.sync_all()
}

/// Submit a file's data or a directory's entries with ordinary filesystem synchronization: `fsync`, which on Apple
/// hosts does not flush the drive's cache. Windows has no weaker flush by name, so there this is [`barrier_sync`].
pub fn ordered_sync(path: &str) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let file = std::fs::File::open(path)?;
        // SAFETY: `file` keeps its descriptor open for the call.
        if unsafe { libc::fsync(file.as_raw_fd()) } == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(windows)]
    barrier_sync(path)
}

/// Refuse the Windows boot identity on another host.
#[cfg(not(windows))]
pub fn windows_boot_session() -> io::Result<String> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "not a Windows host"))
}

/// Refuse the Windows memory size on another host.
#[cfg(not(windows))]
pub fn windows_physical_memory() -> io::Result<u64> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "not a Windows host"))
}

/// The version of the Windows SDK, then that of the Microsoft C++ build tools, that a link by the pinned `rustc` with
/// its own `rust-lld` uses on this computer, such as `10.0.26100.0` and `14.44.35207`.
///
/// Both are read from the library folders that `rustc` hands the linker, found by the rules `rustc` follows, so a
/// change of either product, or of a variable that selects one, changes the answer. Where the C runtime comes from
/// another SDK version than the system's libraries, the first text names both: `10.0.22621.0+ucrt.10.0.26100.0`. It
/// needs no elevation and writes nothing. Without installed tools it is `NotFound`; on another host it is
/// `Unsupported`.
pub fn windows_build_tools() -> io::Result<(String, String)> {
    #[cfg(windows)]
    {
        windows_build_tools::versions()
    }
    #[cfg(not(windows))]
    {
        Err(io::Error::new(io::ErrorKind::Unsupported, "not a Windows host"))
    }
}

/// Identify a writable local APFS mount through the filesystem record returned for the selected directory.
///
/// The Darwin filesystem type field is absent from the Linux ABI. Keep that target-specific projection at the
/// platform boundary so the Incan admission policy can use the same signature on both hosts.
#[cfg(target_os = "macos")]
pub fn writable_local_apfs(path: &str) -> io::Result<bool> {
    let status = rustix::fs::fstatfs(std::fs::File::open(path)?)?;
    let flags = status.f_flags;
    Ok(status.f_fstypename.starts_with(&[97, 112, 102, 115, 0])
        && flags & libc::MNT_LOCAL as u32 != 0
        && flags & libc::MNT_RDONLY as u32 == 0)
}

/// Other hosts have no APFS durability profile.
#[cfg(not(target_os = "macos"))]
pub fn writable_local_apfs(_path: &str) -> io::Result<bool> {
    Ok(false)
}

/// Wait until one of `descriptors` can be read without blocking, has hung up or failed, or `timeout_ms` passes; a
/// negative timeout waits without bound. Whether one did: a wait a signal interrupts reports none, so the caller reads
/// its deadlines again. A negative descriptor is ignored, as a closed connection's is. Nothing is read or consumed.
#[cfg(unix)]
pub fn wait_readable(descriptors: &[i64], timeout_ms: i64) -> io::Result<bool> {
    let mut polled = Vec::with_capacity(descriptors.len());
    for &descriptor in descriptors {
        let fd = libc::c_int::try_from(descriptor).unwrap_or(-1);
        polled.push(libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        });
    }
    let timeout = libc::c_int::try_from(timeout_ms.max(-1)).unwrap_or(libc::c_int::MAX);
    let count =
        libc::nfds_t::try_from(polled.len()).map_err(|_| io::Error::other("too many descriptors to wait on"))?;
    // SAFETY: `polled` holds `count` initialized records that live for the call; poll writes only their `revents`.
    let ready = unsafe { libc::poll(polled.as_mut_ptr(), count, timeout) };
    if ready < 0 {
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::Interrupted {
            return Ok(false);
        }
        return Err(error);
    }
    Ok(ready > 0)
}

/// The stack of a thread that only waits for one child to exit.
const REAPER_STACK_BYTES: usize = 64 * 1024;

/// Keep a started child this process will not wait on: a thread blocked in its wait reaps it as it exits, so a
/// long-lived process, as an engine settlement with its retired compiler workers, holds no zombie whatever it is doing,
/// and nothing polls for it.
pub fn retain_child(mut child: std::process::Child) -> io::Result<()> {
    std::thread::Builder::new()
        .name("incan-child-reaper".to_owned())
        .stack_size(REAPER_STACK_BYTES)
        .spawn(move || {
            // The exit status is nobody's to read: the child was started to outlive its request.
            let _ = child.wait();
        })
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::{linux_process_row, retain_child, wait_readable};

    /// A Linux status record of this user's live process becomes one row in bytes; another user's process and an
    /// exited one that no parent has reaped become none.
    #[test]
    fn a_linux_status_record_becomes_one_process_row() {
        let status = "Name:\tincan worker\nUmask:\t0022\nPPid:\t41\nUid:\t501\t501\t501\t501\nVmHWM:\t    2048 kB\n\
                      VmRSS:\t    1024 kB\n";
        assert_eq!(
            linux_process_row(42, status, 501).as_deref(),
            Some("42\t41\t1048576\t2097152\t1048576\tincan worker\n")
        );
        assert_eq!(linux_process_row(42, status, 0), None);
        let thread = "Name:\tkworker/0:1\nPPid:\t2\nUid:\t0\t0\t0\t0\n";
        assert_eq!(
            linux_process_row(7, thread, 0).as_deref(),
            Some("7\t2\t0\t0\t0\tkworker/0:1\n")
        );
        let zombie = "Name:\tincan\nState:\tZ (zombie)\nPPid:\t1\nUid:\t501\t501\t501\t501\n";
        assert_eq!(linux_process_row(9, zombie, 501), None);
    }

    /// A Linux process's CPU time advances in steps far finer than a clock tick (10 ms at 100 a second), and a process
    /// that has ended and been reaped has none.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_linux_cpu_time_reads_below_one_clock_tick() -> Result<(), Box<dyn std::error::Error>> {
        let own = i64::from(std::process::id());
        let first = super::linux_cpu_time(own).ok_or("no CPU time for this process")?;
        let mut next = first;
        while next == first {
            next = super::linux_cpu_time(own).ok_or("no CPU time for this process")?;
        }
        assert!(
            next - first < 1_000_000,
            "the CPU time advanced by {} ns at once",
            next - first
        );
        let mut child = std::process::Command::new("true").spawn()?;
        let ended = i64::from(child.id());
        child.wait()?;
        assert_eq!(super::linux_cpu_time(ended), None);
        Ok(())
    }

    /// A started child that leads its own process group ends at its owner's group kill, with that signal as its status.
    #[cfg(unix)]
    #[test]
    fn a_group_kill_ends_the_child_that_leads_it() -> Result<(), Box<dyn std::error::Error>> {
        use super::kill_process_group;
        use std::os::unix::process::{CommandExt, ExitStatusExt};

        let mut child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .process_group(0)
            .spawn()?;
        kill_process_group(i64::from(child.id()))?;
        let status = child.wait()?;
        assert_eq!(
            status.signal(),
            Some(libc::SIGKILL),
            "the group kill did not end its leader"
        );
        // The group has ended; ending it again is not an error.
        kill_process_group(i64::from(child.id()))?;
        assert!(kill_process_group(0).is_err(), "group 0 names the caller's own group");
        Ok(())
    }

    /// The Darwin readings the coordinator's budget starts from are present: usable memory and a known pressure flag.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_darwin_host_readings_are_present() -> Result<(), Box<dyn std::error::Error>> {
        assert!(super::darwin_sysctl_number("hw.memsize_usable")? > 0);
        let pressure = super::darwin_sysctl_number("kern.memorystatus_vm_pressure_level")?;
        assert!([1, 2, 4].contains(&pressure), "unknown pressure flag {pressure}");
        assert!(super::darwin_sysctl_number("hw.no_such_key").is_err());
        let parent = i64::from(std::process::id());
        let mut child = std::process::Command::new("/bin/sleep").arg("15").spawn()?;
        let pid = i32::try_from(child.id())?;
        let usage = super::darwin_process_usage(i64::from(pid));
        let children = super::darwin_child_pids(parent);
        child.kill()?;
        child.wait()?;
        assert!(usage?.0 > 0, "a live child has a physical footprint");
        assert!(children?.contains(&pid), "the parent's listing includes its child");
        assert!(super::darwin_process_usage(i64::from(pid)).is_err());
        Ok(())
    }

    /// A wait reports a socket once a byte or its peer's hang-up is waiting, returns at its timeout while none is, and
    /// ignores a closed descriptor.
    #[test]
    fn a_wait_reports_a_readable_socket_and_otherwise_times_out() -> Result<(), Box<dyn std::error::Error>> {
        use std::io::Write;
        let (mut writer, reader) = connected_sockets()?;
        let descriptors = [-1, descriptor(&reader)?];
        let started = std::time::Instant::now();
        assert!(!wait_readable(&descriptors, 50)?, "an empty socket read as readable");
        assert!(!wait_readable(&[-1], 50)?, "a closed descriptor read as readable");
        assert!(
            started.elapsed() >= std::time::Duration::from_millis(80),
            "a wait ended before its timeout"
        );
        writer.write_all(b"x")?;
        assert!(wait_readable(&descriptors, -1)?, "a waiting byte was not reported");
        let (closing, open) = connected_sockets()?;
        drop(closing);
        assert!(
            wait_readable(&[descriptor(&open)?], 1000)?,
            "a hung-up peer was not reported"
        );
        Ok(())
    }

    /// Two ends of one local TCP connection, a socket kind every host has.
    fn connected_sockets() -> std::io::Result<(std::net::TcpStream, std::net::TcpStream)> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let near = std::net::TcpStream::connect(listener.local_addr()?)?;
        Ok((near, listener.accept()?.0))
    }

    /// The number a wait names a socket by: its descriptor, or on Windows its handle.
    fn descriptor(socket: &std::net::TcpStream) -> Result<i64, std::num::TryFromIntError> {
        #[cfg(unix)]
        {
            Ok(i64::from(std::os::fd::AsRawFd::as_raw_fd(socket)))
        }
        #[cfg(windows)]
        {
            i64::try_from(std::os::windows::io::AsRawSocket::as_raw_socket(socket))
        }
    }

    /// A Darwin or Windows name lookup returns the stored spelling and type of the leaf, also for a lookup in another
    /// case on a case-insensitive volume, and Darwin's does not follow a final link; a missing entry, and every other
    /// host, give none.
    #[test]
    fn a_named_entry_reports_the_stored_spelling() -> Result<(), Box<dyn std::error::Error>> {
        let directory = std::env::temp_dir().join(format!("named-entry-{}", std::process::id()));
        std::fs::create_dir_all(&directory)?;
        let result = named_entry_cases(&directory);
        std::fs::remove_dir_all(&directory)?;
        result
    }

    fn named_entry_cases(directory: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
        let at = |name: &str| directory.join(name).to_string_lossy().into_owned();
        std::fs::write(directory.join("loaf.toml"), "")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink("loaf.toml", directory.join("link"))?;
        let exact = super::named_entry(&at("loaf.toml"))?;
        let link = super::named_entry(&at("link"))?;
        let other_case = super::named_entry(&at("LOAF.TOML"))?;
        assert_eq!(super::named_entry(&at("absent"))?, None);
        assert_eq!(super::named_entry(&at("loaf.toml/inner"))?, None);
        if cfg!(target_os = "macos") {
            assert_eq!(exact, Some(("loaf.toml".to_owned(), true, false)));
            assert_eq!(link, Some(("link".to_owned(), false, true)));
            // A case-sensitive volume has no entry under the other spelling; an insensitive one names the stored one.
            if directory.join("LOAF.TOML").exists() {
                assert_eq!(other_case, exact);
            } else {
                assert_eq!(other_case, None);
            }
        } else if cfg!(windows) {
            let stored = Some(("loaf.toml".to_owned(), true, false));
            assert_eq!((exact, link, other_case), (stored.clone(), None, stored));
        } else {
            assert_eq!((exact, link, other_case), (None, None, None));
        }
        Ok(())
    }

    /// A child this process retains instead of waiting on is reaped as it exits, with no call that polls for it, so no
    /// zombie outlives it.
    #[cfg(unix)]
    #[test]
    fn a_retained_child_is_reaped_once_it_exits() -> Result<(), Box<dyn std::error::Error>> {
        let child = std::process::Command::new("/bin/sh").args(["-c", "exit 0"]).spawn()?;
        let pid = libc::pid_t::try_from(child.id())?;
        retain_child(child)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        // SAFETY: signal 0 only asks whether the process exists; an unreaped zombie still does.
        while unsafe { libc::kill(pid, 0) } == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // SAFETY: as above.
        assert_ne!(
            unsafe { libc::kill(pid, 0) },
            0,
            "an exited retained child was not reaped"
        );
        Ok(())
    }

    /// Windows keeps a process only while a handle to it is open: a retained child is gone once it has exited, because
    /// the waiting thread closes the last one.
    #[cfg(windows)]
    #[test]
    fn a_retained_child_is_released_once_it_exits() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenProcess(access: u32, inherit: i32, process: u32) -> RawHandle;
        }
        /// `PROCESS_QUERY_LIMITED_INFORMATION`.
        const QUERY: u32 = 0x1000;
        let exists = |process| {
            // SAFETY: the call takes plain integers.
            let handle = unsafe { OpenProcess(QUERY, 0, process) };
            // SAFETY: a returned handle is new and nothing else owns it; dropping it closes it.
            !handle.is_null() && {
                drop(unsafe { OwnedHandle::from_raw_handle(handle) });
                true
            }
        };
        let child = std::process::Command::new("cmd").args(["/d", "/c", "exit 0"]).spawn()?;
        let process = child.id();
        assert!(exists(process), "a child whose handle is held was not found");
        retain_child(child)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while exists(process) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!exists(process), "an exited retained child was not released");
        Ok(())
    }

    /// A file and a folder are flushed by name, and a missing one is not found.
    #[test]
    fn files_and_folders_are_flushed_by_name() -> std::io::Result<()> {
        let folder = std::env::temp_dir().join(format!("incan-flush-{}", std::process::id()));
        std::fs::create_dir_all(&folder)?;
        let file = folder.join("file");
        std::fs::write(&file, "x")?;
        for path in [&file, &folder] {
            let path = path.to_str().ok_or_else(|| std::io::Error::other("not Unicode"))?;
            super::ordered_sync(path)?;
            super::barrier_sync(path)?;
        }
        std::fs::remove_dir_all(&folder)?;
        let missing = file.to_str().ok_or_else(|| std::io::Error::other("not Unicode"))?;
        for result in [super::ordered_sync(missing), super::barrier_sync(missing)] {
            assert_eq!(result.map_err(|error| error.kind()), Err(std::io::ErrorKind::NotFound));
        }
        Ok(())
    }

    /// A read-only file and folder are flushed, stay read-only and keep their contents.
    #[test]
    fn read_only_entries_are_flushed_and_stay_read_only() -> std::io::Result<()> {
        let folder = std::env::temp_dir().join(format!("incan-sealed-{}", std::process::id()));
        std::fs::create_dir_all(&folder)?;
        let file = folder.join("file");
        std::fs::write(&file, "x")?;
        let set = |path: &std::path::Path, readonly: bool| {
            let mut permissions = std::fs::metadata(path)?.permissions();
            permissions.set_readonly(readonly);
            std::fs::set_permissions(path, permissions)
        };
        for path in [&file, &folder] {
            set(path, true)?;
            let text = path.to_str().ok_or_else(|| std::io::Error::other("not Unicode"))?;
            super::ordered_sync(text)?;
            super::barrier_sync(text)?;
            assert!(std::fs::metadata(path)?.permissions().readonly());
        }
        assert_eq!(std::fs::read(&file)?, b"x");
        set(&folder, false)?;
        set(&file, false)?;
        std::fs::remove_dir_all(&folder)
    }
}

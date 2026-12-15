//! The platform's only unsafe Rust: sanctioned host clock, resource-probe, storage-barrier and heap-release bindings
//! behind safe functions.
//!
//! RFC 005 refuses unsafe Rust calls from Incan. This facet contains only the OS calls needed to expose host-aligned
//! nanoseconds, host memory readings and process resource readings, the storage barrier a store publication orders its
//! graph with, the call that returns freed heap pages to the system and the signal that ends a started child's process
//! group, beside the threads that reap the children a long-lived process starts and does not wait on, as they exit,
//! the wait for one of a set of sockets to become readable, the read and raise of the process's open-file limit, and
//! the filesystem attribute and scratch calls that supply volume identity and stored entry names to Oven;
//! observation, process-tree policy, grant enforcement, publication, release policy and encoding stay in Incan. Neither
//! supported clock advances during suspend or follows wall-clock adjustments. Values compare across processes on the
//! same host boot.

#[cfg(target_os = "macos")]
use std::ffi::CStr;
#[cfg(target_os = "macos")]
use std::fmt::Write as _;
use std::io;
#[cfg(target_os = "macos")]
use std::sync::OnceLock;

pub use filesystem_status::{
    anonymous_input_clock, named_entry, read_followed_status, read_opened_status, volume_scratch,
};
pub use process_boundary::{
    ProcessProbe, dial_nonblocking, peer_pid, read_socket, spawn_unmasked, wait_socket, write_socket,
};

pub use compiler_containment::{CompilerPipe, ProgramContainment, contained_compiler, contained_program};

mod compiler_containment;
mod process_boundary;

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

/// Read both descriptor limits in one call. Incan interprets the returned limits and the kernel's infinity sentinel.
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
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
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

/// The most processes one process-tree reading visits, so a child that forks without bound cannot make a reading
/// unbounded.
#[cfg(any(target_os = "macos", target_os = "linux"))]
const TREE_PROCESS_LIMIT: usize = 4096;

/// Return one tab-separated row for the macOS process `root` and one for each of its live descendants.
///
/// Each row is `pid`, current physical footprint, lifetime maximum physical footprint and CPU time (user plus system)
/// in nanoseconds; the root's row comes first. A descendant that exits between being listed and being read is
/// omitted. A root that cannot be read, such as one that has exited, and a tree over the process limit are errors.
#[cfg(target_os = "macos")]
pub fn process_tree_text(root: i64) -> io::Result<String> {
    let root = libc::pid_t::try_from(root).map_err(io::Error::other)?;
    let mut table = String::new();
    let (footprint, peak, cpu) = darwin_process_usage(root)?;
    writeln!(table, "{root}\t{footprint}\t{peak}\t{cpu}").map_err(io::Error::other)?;
    let mut pending = darwin_child_pids(root)?;
    let mut visited = 1;
    while let Some(pid) = pending.pop() {
        if visited == TREE_PROCESS_LIMIT {
            return Err(io::Error::other(format!(
                "process tree of {root} exceeds {TREE_PROCESS_LIMIT} processes"
            )));
        }
        visited += 1;
        // A descendant that exited after its parent listed it is no longer part of the tree.
        let Ok((footprint, peak, cpu)) = darwin_process_usage(pid) else {
            continue;
        };
        writeln!(table, "{pid}\t{footprint}\t{peak}\t{cpu}").map_err(io::Error::other)?;
        // Likewise its children, when it exits before they are listed.
        pending.extend(darwin_child_pids(pid).unwrap_or_default());
    }
    Ok(table)
}

/// Return one tab-separated row for the Linux process `root` and one for each of its live descendants, in the macOS
/// adapter's columns.
///
/// Linux reports no physical footprint, so the current footprint is `VmRSS` and the lifetime maximum `VmHWM`, as
/// [`process_table_text`] reads them; CPU time is user plus system time from `/proc/<pid>/stat`. Descendants are found
/// by their parent in `/proc`. A descendant that exits while the tree is read is omitted. A root that cannot be read,
/// such as one that has exited, and a tree over the process limit are errors.
#[cfg(target_os = "linux")]
pub fn process_tree_text(root: i64) -> io::Result<String> {
    let root = u32::try_from(root).map_err(io::Error::other)?;
    // SAFETY: `sysconf` reads a configuration value and has no preconditions.
    let ticks = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).map_err(io::Error::other)?;
    let read = |pid: u32| {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        linux_tree_row(pid, &status, &stat, ticks)
    };
    let mut table =
        read(root).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("process {root} has ended")))?;
    let mut children: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    for entry in std::fs::read_dir("/proc")? {
        let Ok(entry) = entry else { continue };
        let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok()) else {
            continue;
        };
        let Ok(status) = std::fs::read_to_string(entry.path().join("status")) else {
            continue;
        };
        if let Some(parent) = linux_parent(&status) {
            children.entry(parent).or_default().push(pid);
        }
    }
    let mut pending = children.remove(&root).unwrap_or_default();
    let mut visited = 1;
    while let Some(pid) = pending.pop() {
        if visited == TREE_PROCESS_LIMIT {
            return Err(io::Error::other(format!(
                "process tree of {root} exceeds {TREE_PROCESS_LIMIT} processes"
            )));
        }
        visited += 1;
        // A descendant that exited after the parents were read is no longer part of the tree.
        let Some(row) = read(pid) else { continue };
        table.push_str(&row);
        pending.extend(children.remove(&pid).unwrap_or_default());
    }
    Ok(table)
}

/// The parent pid in a `/proc/<pid>/status` record.
#[cfg(any(target_os = "linux", test))]
fn linux_parent(status: &str) -> Option<u32> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("PPid:"))
        .and_then(|value| value.trim().parse().ok())
}

/// One process-tree row from a process's `/proc/<pid>/status` and `/proc/<pid>/stat` records, its CPU time converted
/// from `ticks` clock ticks per second to nanoseconds. A process that has exited becomes none: a zombie holds no memory
/// and runs no more.
#[cfg(any(target_os = "linux", test))]
fn linux_tree_row(pid: u32, status: &str, stat: &str, ticks: u64) -> Option<String> {
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':').map(str::trim))
    };
    if ticks == 0 || field("State").is_some_and(|state| state.starts_with('Z') || state.starts_with('X')) {
        return None;
    }
    let bytes = |name: &str| {
        field(name)
            .and_then(|value| value.split_whitespace().next()?.parse::<u64>().ok())
            .unwrap_or(0)
            .saturating_mul(1024)
    };
    // The command name in parentheses may hold spaces. The fields after it start with the state, so user and system
    // time are its twelfth and thirteenth.
    let mut after = stat.rsplit_once(')')?.1.split_whitespace();
    let user: u64 = after.nth(11)?.parse().ok()?;
    let system: u64 = after.next()?.parse().ok()?;
    let cpu = u128::from(user.saturating_add(system)) * 1_000_000_000 / u128::from(ticks);
    Some(format!("{pid}\t{}\t{}\t{cpu}\n", bytes("VmRSS"), bytes("VmHWM")))
}

/// Refuse process-tree observation where the platform has no per-process resource implementation.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn process_tree_text(root: i64) -> io::Result<String> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("process tree resources of {root} unavailable"),
    ))
}

/// Read one macOS process's current and lifetime maximum physical footprint and its CPU time in nanoseconds.
#[cfg(target_os = "macos")]
fn darwin_process_usage(pid: libc::pid_t) -> io::Result<(u64, u64, u64)> {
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

/// The most children of one process a process-tree reading lists.
#[cfg(target_os = "macos")]
const CHILD_LIST_LIMIT: usize = 1024;

/// List the live children of the macOS process `parent`; more than the listing limit is an error.
#[cfg(target_os = "macos")]
fn darwin_child_pids(parent: libc::pid_t) -> io::Result<Vec<libc::pid_t>> {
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
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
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
#[cfg(not(target_os = "macos"))]
pub fn barrier_sync(path: &str) -> io::Result<()> {
    std::fs::File::open(path)?.sync_all()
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
    use super::{kill_process_group, linux_process_row, retain_child, wait_readable};
    use std::os::unix::process::{CommandExt, ExitStatusExt};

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

    /// A Linux process's status and stat records become one process-tree row: resident and peak bytes, and user plus
    /// system time in nanoseconds; its parent is read from the status record, and an exited process becomes no row.
    #[test]
    fn a_linux_process_record_becomes_one_tree_row() {
        let status = "Name:\tincan\nState:\tS (sleeping)\nPPid:\t41\nVmHWM:\t    2048 kB\nVmRSS:\t    1024 kB\n";
        let stat = "42 (incan worker) S 41 42 42 0 -1 4194304 10 0 0 0 150 50 0 0 20 0 1 0 100 0 0";
        assert_eq!(
            super::linux_tree_row(42, status, stat, 100).as_deref(),
            Some("42\t1048576\t2097152\t2000000000\n")
        );
        assert_eq!(super::linux_parent(status), Some(41));
        let zombie = "Name:\tincan\nState:\tZ (zombie)\nPPid:\t1\n";
        assert_eq!(super::linux_tree_row(9, zombie, stat, 100), None);
    }

    /// A started child that leads its own process group ends at its owner's group kill, with that signal as its status.
    #[test]
    fn a_group_kill_ends_the_child_that_leads_it() -> Result<(), Box<dyn std::error::Error>> {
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

    /// A live child's process-tree reading has its own row first; an ended child's reading is an error.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_process_tree_reading_starts_at_its_root() -> Result<(), Box<dyn std::error::Error>> {
        let mut child = std::process::Command::new("/bin/sleep").arg("30").spawn()?;
        let root = i64::from(child.id());
        let text = super::process_tree_text(root)?;
        let first = text.lines().next().ok_or("an empty process-tree reading")?;
        let fields: Vec<&str> = first.split('\t').collect();
        assert_eq!(fields.len(), 4, "a process-tree row has four fields: {first}");
        assert_eq!(fields[0], root.to_string());
        assert!(fields[1].parse::<u64>()? > 0, "a live process has a physical footprint");
        child.kill()?;
        child.wait()?;
        assert!(super::process_tree_text(root).is_err(), "an ended root was read");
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
        Ok(())
    }

    /// A wait reports a socket once a byte or its peer's hang-up is waiting, returns at its timeout while none is, and
    /// ignores a closed descriptor.
    #[test]
    fn a_wait_reports_a_readable_socket_and_otherwise_times_out() -> Result<(), Box<dyn std::error::Error>> {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (mut writer, reader) = std::os::unix::net::UnixStream::pair()?;
        let descriptors = [-1, i64::from(reader.as_raw_fd())];
        let started = std::time::Instant::now();
        assert!(!wait_readable(&descriptors, 50)?, "an empty socket read as readable");
        assert!(
            started.elapsed() >= std::time::Duration::from_millis(40),
            "the wait ended before its timeout"
        );
        writer.write_all(b"x")?;
        assert!(wait_readable(&descriptors, -1)?, "a waiting byte was not reported");
        let (closing, open) = std::os::unix::net::UnixStream::pair()?;
        drop(closing);
        assert!(
            wait_readable(&[i64::from(open.as_raw_fd())], 1000)?,
            "a hung-up peer was not reported"
        );
        Ok(())
    }

    /// A child this process retains instead of waiting on is reaped as it exits, with no call that polls for it, so no
    /// zombie outlives it.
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
}

mod filesystem_status {
    //! Host status bindings for Oven's filesystem observations (#4110). RFC 005 excludes direct calls to these unsafe
    //! Rust APIs. Keep proof selection and witness lifetime in Incan.

    use std::{fs, io, os::unix::fs::MetadataExt};

    type Stamp = (i64, i64, i64, i64, i64, i64);
    type Status = (Stamp, String);
    const NANOSECONDS: i64 = 1_000_000_000;

    /// Read the followed object and the physical volume to which its stamp belongs. An empty volume uses the device
    /// number as its identity (Linux). Darwin labels incomplete volume evidence so it cannot certify reuse.
    pub fn read_followed_status(path: &str) -> io::Result<Status> {
        #[cfg(target_os = "macos")]
        match darwin::status(path) {
            Ok(Some(status)) => return Ok(status),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(error),
            _ => (),
        }

        Ok(metadata_status(fs::metadata(path)?))
    }

    /// Read a Darwin entry's stored name and type without following a final symlink. The raw attribute buffer
    /// stays inside the host adapter until Incan can express the unsafe boundary tracked in #687.
    pub fn named_entry(path: &str) -> io::Result<Option<(String, bool, bool)>> {
        #[cfg(target_os = "macos")]
        {
            match darwin::named_entry(path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                result => result,
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = path;
            Ok(None)
        }
    }

    /// Read the stamp and physical volume of the open handle whose bytes a caller will read.
    pub fn read_opened_status(file: &fs::File) -> io::Result<Status> {
        #[cfg(target_os = "macos")]
        if let Ok(Some(status)) = darwin::opened_status(file) {
            return Ok(status);
        }

        Ok(metadata_status(file.metadata()?))
    }

    /// Project standard Unix metadata. A Darwin stamp without its real filesystem ID cannot certify reuse.
    fn metadata_status(info: fs::Metadata) -> Status {
        let stamp = (
            info.dev().cast_signed(),
            info.ino().cast_signed(),
            info.len().cast_signed(),
            i64::from(info.mode()),
            timestamp_ns(info.mtime(), info.mtime_nsec()),
            timestamp_ns(info.ctime(), info.ctime_nsec()),
        );
        let volume = if cfg!(target_os = "macos") {
            "darwin/unverified"
        } else {
            ""
        };
        (stamp, volume.into())
    }

    /// Keep out-of-range times unusable as freshness evidence.
    fn timestamp_ns(seconds: i64, nanos: i64) -> i64 {
        seconds
            .checked_mul(NANOSECONDS)
            .and_then(|time| time.checked_add(nanos))
            .unwrap_or(0)
    }

    /// Open an anonymous inode in a Linux directory without changing the directory's membership. Return the actual
    /// device and the older timestamp of that inode, or no witness when this directory cannot create one.
    pub fn anonymous_input_clock(directory: &str) -> Option<(i64, i64)> {
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::OpenOptionsExt as _;

            let file = fs::OpenOptions::new()
                .write(true)
                .mode(0o600)
                .custom_flags(libc::O_TMPFILE | libc::O_EXCL)
                .open(directory)
                .ok()?;
            let info = file.metadata().ok()?;
            let modified = timestamp_ns(info.mtime(), info.mtime_nsec());
            let changed = timestamp_ns(info.ctime(), info.ctime_nsec());
            Some((info.dev().cast_signed(), modified.min(changed)))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = directory;
            None
        }
    }

    /// Ask macOS for scratch appropriate to the followed object's volume. The caller owns the returned directory.
    pub fn volume_scratch(path: &str) -> Option<String> {
        #[cfg(target_os = "macos")]
        {
            darwin::volume_scratch(path)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = path;
            None
        }
    }

    #[cfg(target_os = "macos")]
    mod darwin {
        //! Darwin's documented object attributes, boot snapshot flags, and Foundation scratch lookup.

        use super::{Status, timestamp_ns};
        use std::ffi::{CStr, CString};
        use std::fmt::Write as _;
        use std::fs::File;
        use std::io;
        use std::os::fd::AsRawFd;
        use std::sync::OnceLock;

        // sys/attr.h and getattrlist(2). The returned attribute set precedes the requested fields in wire order.
        const COMMON: u32 = 0x8000_0000 | 0x0200_0000 | 0x0002_0000 | 0x0000_0c00 | 0x0000_000a;
        const REAL_FSID: u32 = 0x80;
        const DIRECTORY_LENGTH: u32 = 0x20;
        const FILE_LENGTH: u32 = 0x200;
        const EXTENDED_COMMON: u32 = 0x20;
        const RETURNED: u32 = 0x8000_0000;
        const VOLUME_UUID: u32 = 0x8004_0000;

        // The SDK's statfs structure stores the two fsid_t words in native order.
        type Fsid = [u8; 8];
        type Snapshot = (Fsid, String);

        /// Select the same attributes through either a path or an already opened file.
        enum AttributeSource<'a> {
            Path(&'a CStr),
            File(&'a File),
        }

        /// Query the followed object and real FSID together, without a separate status call that could follow a
        /// replaced link.
        pub(super) fn status(path: &str) -> io::Result<Option<Status>> {
            let path = CString::new(path)?;
            object_status(AttributeSource::Path(&path))
        }

        /// Query the opened object's stamp and real FSID together, without looking up its name again.
        pub(super) fn opened_status(file: &File) -> io::Result<Option<Status>> {
            object_status(AttributeSource::File(file))
        }

        /// Return the leaf's spelling and whether it is a regular file or symlink, including for a wrong-case lookup.
        pub(super) fn named_entry(path: &str) -> io::Result<Option<(String, bool, bool)>> {
            // ATTR_CMN_NAME and ATTR_CMN_OBJTYPE are returned in that order. FSOPT_NOFOLLOW preserves the leaf.
            let path = CString::new(path)?;
            let data = attributes::<1040>(AttributeSource::Path(&path), [9, 0, 0, 0, 0], 1)?;
            let length = usize::try_from(u32_at::<0>(&data)).map_err(io::Error::other)?;
            let offset = usize::try_from(u32_at::<4>(&data)).map_err(io::Error::other)?;
            let name_length = usize::try_from(u32_at::<8>(&data)).map_err(io::Error::other)?;
            let kind = u32_at::<12>(&data);
            let name = 4usize
                .checked_add(offset)
                .and_then(|start| {
                    start
                        .checked_add(name_length)
                        .and_then(|end| data.get(..length)?.get(start..end))
                })
                .and_then(|bytes| CStr::from_bytes_with_nul(bytes).ok())
                .and_then(|name| name.to_str().ok())
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid named-entry attributes"))?;
            Ok(Some((name.to_owned(), kind == 1, kind == 5)))
        }

        /// Decode the same complete status for path and handle observations.
        fn object_status(source: AttributeSource<'_>) -> io::Result<Option<Status>> {
            let data = attributes(
                source,
                [COMMON, 0, DIRECTORY_LENGTH, FILE_LENGTH, REAL_FSID],
                EXTENDED_COMMON,
            )?;
            Ok(decode_status(&data))
        }

        /// Decode only a complete status reply, including the length attribute appropriate to its vnode type.
        fn decode_status(data: &[u8; 92]) -> Option<Status> {
            if u32_at::<0>(data) != 92 || u32_at::<4>(data) != COMMON || u32_at::<20>(data) != REAL_FSID {
                return None;
            }
            let kind = u32_at::<28>(data);
            let kind_bits = match kind {
                1 if u32_at::<16>(data) == FILE_LENGTH => libc::S_IFREG,
                2 if u32_at::<12>(data) == DIRECTORY_LENGTH => libc::S_IFDIR,
                _ => return None,
            };
            let mode = (u32_at::<64>(data) & !u32::from(libc::S_IFMT)) | u32::from(kind_bits);
            let fsid: Fsid = data[84..92].try_into().ok()?;
            let stamp = (
                i64::from(u32_at::<24>(data)),
                i64_at(data, 68)?,
                i64_at(data, 76)?,
                i64::from(mode),
                timestamp_ns(i64_at(data, 32)?, i64_at(data, 40)?),
                timestamp_ns(i64_at(data, 48)?, i64_at(data, 56)?),
            );
            let volume = match boot_snapshot() {
                Some((root_fsid, generation)) if *root_fsid == fsid => generation.clone(),
                _ => format!("darwin/{:08x}{:08x}", u32_at::<84>(data), u32_at::<88>(data)),
            };
            Some((stamp, volume))
        }

        /// Write a fixed-size attribute buffer using the public Darwin description and retain the OS error on refusal.
        fn attributes<const N: usize>(
            source: AttributeSource<'_>,
            fields: [u32; 5],
            options: u32,
        ) -> io::Result<[u8; N]> {
            let mut list = libc::attrlist {
                bitmapcount: 5,
                reserved: 0,
                commonattr: fields[0],
                volattr: fields[1],
                dirattr: fields[2],
                fileattr: fields[3],
                forkattr: fields[4],
            };
            let mut data = [0; N];
            // SAFETY: the source holds a terminated path or a live file descriptor, the attrlist has the SDK layout,
            // and the kernel writes at most N bytes.
            let result = unsafe {
                let list = (&raw mut list).cast();
                let buffer = data.as_mut_ptr().cast();
                match source {
                    AttributeSource::Path(path) => libc::getattrlist(path.as_ptr(), list, buffer, N, options),
                    AttributeSource::File(file) => libc::fgetattrlist(file.as_raw_fd(), list, buffer, N, options),
                }
            };
            if result != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(data)
        }

        /// The mounted boot snapshot stays the root for this process. Verify the kernel's snapshot flag, the APFS
        /// volume type and the snapshot UUID. Compare its real FSID with each followed object before using its
        /// generation.
        fn boot_snapshot() -> Option<&'static Snapshot> {
            static ROOT: OnceLock<Option<Snapshot>> = OnceLock::new();
            ROOT.get_or_init(read_boot_snapshot).as_ref()
        }

        /// Read the root mount's snapshot flags and its independently returned volume generation.
        fn read_boot_snapshot() -> Option<Snapshot> {
            // MNT_SNAPSHOT is a visible flag in the macOS SDK's sys/mount.h.
            const REQUIRED_FLAGS: u32 = libc::MNT_ROOTFS as u32 | libc::MNT_RDONLY as u32 | 0x4000_0000;
            let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
            // SAFETY: the terminated root path and writable statfs buffer meet statfs's requirements.
            if unsafe { libc::statfs(c"/".as_ptr(), info.as_mut_ptr()) } != 0 {
                return None;
            }
            // SAFETY: a successful statfs initialized the structure.
            let info = unsafe { info.assume_init() };
            if info.f_flags & REQUIRED_FLAGS != REQUIRED_FLAGS || info.f_fstypename[..5] != [97, 112, 102, 115, 0] {
                return None;
            }
            let uuid = attributes::<40>(AttributeSource::Path(c"/"), [RETURNED, VOLUME_UUID, 0, 0, 0], 0).ok()?;
            let bytes = &uuid[24..40];
            if u32_at::<0>(&uuid) != 40 || u32_at::<8>(&uuid) & 0x0004_0000 == 0 || bytes.iter().all(|&b| b == 0) {
                return None;
            }
            // SAFETY: Darwin's public fsid_t consists of two consecutive native-endian int32 values.
            let fsid = unsafe { std::mem::transmute::<libc::fsid_t, Fsid>(info.f_fsid) };
            let mut generation = String::from("snapshot/");
            for byte in bytes {
                write!(generation, "{byte:02x}").ok()?;
            }
            Some((fsid, generation))
        }

        /// Decode a native-endian integer from an attribute whose offset is fixed by the requested attribute mask.
        fn u32_at<const OFFSET: usize>(data: &[u8]) -> u32 {
            u32::from_ne_bytes([data[OFFSET], data[OFFSET + 1], data[OFFSET + 2], data[OFFSET + 3]])
        }

        /// Read an unaligned 64-bit field from the four-byte-aligned getattrlist wire layout.
        fn i64_at(data: &[u8], offset: usize) -> Option<i64> {
            Some(i64::from_ne_bytes(data.get(offset..offset + 8)?.try_into().ok()?))
        }

        type Object = *mut libc::c_void;
        type Selector = *const libc::c_void;

        #[link(name = "Foundation", kind = "framework")]
        #[link(name = "objc")]
        unsafe extern "C" {
            /// Resolve a registered public Objective-C class by its name.
            fn objc_getClass(name: *const libc::c_char) -> Object;
            /// Register the selector of a public Objective-C method.
            fn sel_registerName(name: *const libc::c_char) -> Selector;
            /// Dispatch an Objective-C method using the selected method's ABI.
            fn objc_msgSend();
        }

        /// Resolve a public Foundation selector before dispatch.
        unsafe fn selector(name: &CStr) -> Selector {
            // SAFETY: name is a terminated selector spelling.
            unsafe { sel_registerName(name.as_ptr()) }
        }

        /// Create Foundation's item-replacement scratch for the object's volume, returning the path to its owner in
        /// Incan.
        pub(super) fn volume_scratch(path: &str) -> Option<String> {
            let path = fs_path(path)?;
            // SAFETY: each message uses the declared ABI of its public Foundation method. The autorelease pool remains
            // alive while the file URL and its filesystem representation are used.
            unsafe {
                let send: unsafe extern "C" fn(Object, Selector) -> Object =
                    std::mem::transmute(objc_msgSend as *const ());
                let pool = send(objc_getClass(c"NSAutoreleasePool".as_ptr()), selector(c"new"));
                let result = replacement_path(&path, send);
                let drain: unsafe extern "C" fn(Object, Selector) = std::mem::transmute(objc_msgSend as *const ());
                drain(pool, selector(c"drain"));
                result
            }
        }

        /// Resolve symlinks before asking Foundation to choose the object's volume.
        fn fs_path(path: &str) -> Option<CString> {
            use std::os::unix::ffi::OsStrExt as _;

            let resolved = std::fs::canonicalize(path).ok()?;
            CString::new(resolved.as_os_str().as_bytes()).ok()
        }

        /// Call the public URL and scratch APIs with NSItemReplacementDirectory and NSUserDomainMask.
        unsafe fn replacement_path(
            path: &CStr,
            send: unsafe extern "C" fn(Object, Selector) -> Object,
        ) -> Option<String> {
            // SAFETY: these function pointer signatures match the public Objective-C methods selected below. The caller
            // holds the autorelease pool through the copy of the returned path.
            unsafe {
                let url: unsafe extern "C" fn(Object, Selector, *const libc::c_char, bool, Object) -> Object =
                    std::mem::transmute(objc_msgSend as *const ());
                let target = url(
                    objc_getClass(c"NSURL".as_ptr()),
                    selector(c"fileURLWithFileSystemRepresentation:isDirectory:relativeToURL:"),
                    path.as_ptr(),
                    false,
                    std::ptr::null_mut(),
                );
                let manager = send(objc_getClass(c"NSFileManager".as_ptr()), selector(c"defaultManager"));
                let replacement: unsafe extern "C" fn(
                    Object,
                    Selector,
                    usize,
                    usize,
                    Object,
                    bool,
                    *mut Object,
                ) -> Object = std::mem::transmute(objc_msgSend as *const ());
                let scratch = replacement(
                    manager,
                    selector(c"URLForDirectory:inDomain:appropriateForURL:create:error:"),
                    99, // NSItemReplacementDirectory
                    1,  // NSUserDomainMask
                    target,
                    true,
                    std::ptr::null_mut(),
                );
                let representation: unsafe extern "C" fn(Object, Selector) -> *const libc::c_char =
                    std::mem::transmute(objc_msgSend as *const ());
                let name = representation(scratch, selector(c"fileSystemRepresentation"));
                if name.is_null() {
                    return None;
                }
                let name = CStr::from_ptr(name);
                name.to_str().ok().map(str::to_owned)
            }
        }
    }
}

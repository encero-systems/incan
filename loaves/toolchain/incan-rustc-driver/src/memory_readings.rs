//! What this process holds in memory, for retention and for phase timing, on every host.

/// The process's physical footprint in bytes, or -1 when it cannot be read.
pub(crate) fn footprint() -> i64 {
    incan_platform_clock::current_process_footprint()
        .ok()
        .and_then(|bytes| i64::try_from(bytes).ok())
        .unwrap_or(-1)
}

/// libmalloc's statistics of the process's zones (`malloc_statistics_t`).
#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Default)]
struct MallocStatistics {
    blocks_in_use: libc::c_uint,
    size_in_use: libc::size_t,
    max_size_in_use: libc::size_t,
    size_allocated: libc::size_t,
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    /// libmalloc: sum the statistics of `zone`, or of every zone when null, into `stats`.
    fn malloc_zone_statistics(zone: *mut libc::c_void, stats: *mut MallocStatistics);
}

/// The bytes in live allocations, which the worker host judges retention by: the allocator keeps blocks a compile
/// freed resident, so the physical footprint overstates what the worker holds. -1 when it cannot be read.
#[cfg(target_os = "macos")]
pub(crate) fn live_heap() -> i64 {
    let mut stats = MallocStatistics::default();
    // SAFETY: a null zone asks libmalloc to sum every zone into `stats`, a valid exclusive out-parameter.
    unsafe { malloc_zone_statistics(std::ptr::null_mut(), &mut stats) };
    i64::try_from(stats.size_in_use).unwrap_or(-1)
}

/// Other systems judge retention by the physical footprint.
#[cfg(not(target_os = "macos"))]
pub(crate) fn live_heap() -> i64 {
    -1
}

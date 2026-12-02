//! Test-only observation of drops and heap use, for programs that bind owned values through patterns.
//!
//! A `Probe` is live from its construction or clone until its drop, and its drop prints its name, so a program shows
//! that each value it bound was dropped exactly once. `live_heap_bytes` reads the bytes the process's heap holds, so a
//! loop shows that its iterations leave the heap as they found it. On macOS that is the C allocator's bytes in use,
//! every linked library included. On Linux it is the bytes the program's Rust allocations hold: glibc's own totals
//! count the chunks its per-thread cache keeps after a free as still in use, so they read a freed value as held.
//! Reading the allocator is unsafe code, which RFC 005 keeps out of Incan source; the bindings, the loops and the drops
//! under test stay in Incan.

use std::sync::atomic::{AtomicI64, Ordering};

static LIVE_PROBES: AtomicI64 = AtomicI64::new(0);

#[cfg(target_os = "macos")]
mod allocator {
    /// `malloc_statistics_t` from `<malloc/malloc.h>`.
    #[repr(C)]
    #[derive(Default)]
    struct MallocStatistics {
        blocks_in_use: u32,
        size_in_use: usize,
        max_size_in_use: usize,
        size_allocated: usize,
    }

    unsafe extern "C" {
        /// Write allocator totals for the selected zone, or every zone when `zone` is null.
        fn malloc_zone_statistics(zone: *mut std::ffi::c_void, statistics: *mut MallocStatistics);
    }

    /// Bytes in use across every malloc zone of this process.
    pub fn bytes_in_use() -> i64 {
        let mut statistics = MallocStatistics::default();
        // SAFETY: a null zone asks for every zone's totals, written into the record this call owns.
        unsafe { malloc_zone_statistics(std::ptr::null_mut(), &mut statistics) };
        statistics.size_in_use as i64
    }
}

#[cfg(target_os = "linux")]
mod allocator {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicI64, Ordering};

    /// Bytes the program's Rust allocations hold.
    static HELD: AtomicI64 = AtomicI64::new(0);

    /// The system allocator, counting the bytes each allocation holds until it is freed.
    struct Counting;

    #[global_allocator]
    static COUNTING: Counting = Counting;

    // SAFETY: every call forwards to the system allocator with the caller's own layout; the count only observes it.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            // SAFETY: the caller upholds `alloc`'s contract, which the system allocator shares.
            let allocated = unsafe { System.alloc(layout) };
            if !allocated.is_null() {
                HELD.fetch_add(layout.size() as i64, Ordering::Relaxed);
            }
            allocated
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            // SAFETY: as for `alloc`.
            let allocated = unsafe { System.alloc_zeroed(layout) };
            if !allocated.is_null() {
                HELD.fetch_add(layout.size() as i64, Ordering::Relaxed);
            }
            allocated
        }

        unsafe fn dealloc(&self, allocated: *mut u8, layout: Layout) {
            // SAFETY: `allocated` came from this allocator with `layout`, as `dealloc` requires.
            unsafe { System.dealloc(allocated, layout) };
            HELD.fetch_sub(layout.size() as i64, Ordering::Relaxed);
        }

        unsafe fn realloc(&self, allocated: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            // SAFETY: `allocated` came from this allocator with `layout`, as `realloc` requires.
            let moved = unsafe { System.realloc(allocated, layout, size) };
            if !moved.is_null() {
                HELD.fetch_add(size as i64 - layout.size() as i64, Ordering::Relaxed);
            }
            moved
        }
    }

    /// Bytes the program's Rust allocations hold right now.
    pub fn bytes_in_use() -> i64 {
        HELD.load(Ordering::Relaxed)
    }
}

/// Bytes the process's heap holds right now.
pub fn live_heap_bytes() -> i64 {
    allocator::bytes_in_use()
}

/// A named value whose drop is visible.
#[derive(Debug)]
pub struct Probe {
    name: String,
}

impl Probe {
    /// A new live probe.
    pub fn new(name: &str) -> Probe {
        LIVE_PROBES.fetch_add(1, Ordering::SeqCst);
        Probe { name: name.to_string() }
    }

    /// The probe's name.
    pub fn name(&self) -> String {
        self.name.clone()
    }
}

impl Clone for Probe {
    /// A copy is another live probe with the same name.
    fn clone(&self) -> Probe {
        Probe::new(&self.name)
    }
}

impl Drop for Probe {
    /// Print the name once per dropped probe.
    fn drop(&mut self) {
        LIVE_PROBES.fetch_sub(1, Ordering::SeqCst);
        println!("dropped {}", self.name);
    }
}

/// Probes constructed or cloned and not yet dropped.
pub fn live_probes() -> i64 {
    LIVE_PROBES.load(Ordering::SeqCst)
}

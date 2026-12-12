//! Count successful Rust allocations while forwarding operations to the system allocator.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicI64, Ordering};

/// Live allocation bytes. Each requested layout size is bounded by `isize::MAX`.
static HELD: AtomicI64 = AtomicI64::new(0);

/// Successful allocation and reallocation calls, including allocations already freed.
static CALLS: AtomicI64 = AtomicI64::new(0);

/// Minimum requested layout that belongs to the current large-allocation sample.
static LARGE_MINIMUM: AtomicI64 = AtomicI64::new(i64::MAX);

/// Successful requests that reached the sample's minimum.
static LARGE_CALLS: AtomicI64 = AtomicI64::new(0);

/// Largest layout counted in the current sample.
static LARGEST: AtomicI64 = AtomicI64::new(0);

/// Observe a successful allocation or resize without allocating.
fn observe_request(size: usize) {
    let size = i64::try_from(size).unwrap_or(i64::MAX);
    if size >= LARGE_MINIMUM.load(Ordering::Relaxed) {
        LARGE_CALLS.fetch_add(1, Ordering::Relaxed);
        LARGEST.fetch_max(size, Ordering::Relaxed);
    }
}

/// The system allocator, counting the bytes each allocation holds until it is freed.
struct Counting;

#[global_allocator]
static COUNTING: Counting = Counting;

// SAFETY: every call forwards to the system allocator with the caller's own layout; the count only observes it.
unsafe impl GlobalAlloc for Counting {
    /// Count the requested layout after a successful system allocation.
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds `alloc`'s contract, which the system allocator shares.
        let allocated = unsafe { System.alloc(layout) };
        if !allocated.is_null() {
            CALLS.fetch_add(1, Ordering::Relaxed);
            HELD.fetch_add(layout.size() as i64, Ordering::Relaxed);
            observe_request(layout.size());
        }
        allocated
    }

    /// Count a zero-filled allocation only when the system could provide it.
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as for `alloc`.
        let allocated = unsafe { System.alloc_zeroed(layout) };
        if !allocated.is_null() {
            CALLS.fetch_add(1, Ordering::Relaxed);
            HELD.fetch_add(layout.size() as i64, Ordering::Relaxed);
            observe_request(layout.size());
        }
        allocated
    }

    /// Release the original allocation and remove its layout from the live count.
    unsafe fn dealloc(&self, allocated: *mut u8, layout: Layout) {
        // SAFETY: `allocated` came from this allocator with `layout`, as `dealloc` requires.
        unsafe { System.dealloc(allocated, layout) };
        HELD.fetch_sub(layout.size() as i64, Ordering::Relaxed);
    }

    /// Update the count only when the resized allocation replaces the original.
    unsafe fn realloc(&self, allocated: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: `allocated` came from this allocator with `layout`, as `realloc` requires.
        let moved = unsafe { System.realloc(allocated, layout, size) };
        if !moved.is_null() {
            CALLS.fetch_add(1, Ordering::Relaxed);
            HELD.fetch_add(size as i64 - layout.size() as i64, Ordering::Relaxed);
            observe_request(size);
        }
        moved
    }
}

/// Bytes the program's Rust allocations hold right now.
pub fn live_bytes() -> i64 {
    HELD.load(Ordering::Relaxed)
}

/// Count successful allocation calls so a temporary allocation counts even when it has already been freed.
pub fn allocation_calls() -> i64 {
    CALLS.load(Ordering::Relaxed)
}

/// Sample large allocation requests made by the next single-threaded fixture operation.
pub fn sample_large_allocations(minimum: i64) {
    LARGE_CALLS.store(0, Ordering::Relaxed);
    LARGEST.store(0, Ordering::Relaxed);
    LARGE_MINIMUM.store(minimum, Ordering::Relaxed);
}

/// Return how many sampled requests reached the minimum.
pub fn large_allocation_calls() -> i64 {
    LARGE_CALLS.load(Ordering::Relaxed)
}

/// Return the largest requested layout in the sample.
pub fn largest_allocation() -> i64 {
    LARGEST.load(Ordering::Relaxed)
}

/// Size of the runtime's scalar offset word on the current target.
pub fn offset_word_bytes() -> i64 {
    i64::try_from(std::mem::size_of::<usize>()).unwrap_or(i64::MAX)
}

//! Test-only observation of drops and heap use, for programs that bind owned values through patterns.
//!
//! A `Probe` is live from construction or clone until drop, and its drop prints its name so the program can show that
//! each bound value was dropped exactly once. On every host, `live_heap_bytes` counts the requested bytes currently
//! live through the program's Rust global allocator. It excludes allocator overhead, freed blocks the system allocator
//! caches, and memory a linked C library allocates directly. RFC 005 keeps the unsafe allocator wrapper in Rust. The
//! bindings, loops and drops under test stay in Incan.

use std::sync::atomic::{AtomicI64, Ordering};

static LIVE_PROBES: AtomicI64 = AtomicI64::new(0);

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

/// Requested bytes currently live through the program's Rust global allocator.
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

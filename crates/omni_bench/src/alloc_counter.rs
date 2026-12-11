//! A counting global allocator wrapping `std::alloc::System`.
//!
//! A bench binary installs it with `#[global_allocator]` and brackets a
//! workload with [`measure`] to read allocation count, total bytes and peak
//! live bytes. Counters are process-wide, so measure with no unrelated work
//! running.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static TOTAL_BYTES: AtomicUsize = AtomicUsize::new(0);
static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static PEAK_BYTES: AtomicUsize = AtomicUsize::new(0);

pub struct CountingAllocator;

fn record_alloc(size: usize) {
    ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    TOTAL_BYTES.fetch_add(size, Ordering::Relaxed);
    let live = LIVE_BYTES.fetch_add(size, Ordering::Relaxed) + size;
    PEAK_BYTES.fetch_max(live, Ordering::Relaxed);
}

fn record_dealloc(size: usize) {
    LIVE_BYTES.fetch_sub(size, Ordering::Relaxed);
}

// SAFETY: every method forwards to `System` with the caller's layout and
// pointer, and only updates atomic counters.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record_alloc(layout.size());
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            record_alloc(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        record_dealloc(layout.size());
    }

    unsafe fn realloc(
        &self,
        ptr: *mut u8,
        layout: Layout,
        new_size: usize,
    ) -> *mut u8 {
        let new = unsafe { System.realloc(ptr, layout, new_size) };
        if !new.is_null() {
            record_dealloc(layout.size());
            record_alloc(new_size);
        }
        new
    }
}

/// Allocation activity over one measured region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AllocStats {
    /// Allocation calls (a `realloc` counts as one).
    pub allocations: usize,
    /// Bytes requested by those calls.
    pub total_bytes: usize,
    /// Highest live bytes reached inside the region, minus the live bytes at
    /// its start.
    pub peak_bytes: usize,
}

/// Run `work` and report its allocation activity. The peak is relative to the
/// live bytes when the region started.
pub fn measure<T>(work: impl FnOnce() -> T) -> (T, AllocStats) {
    let live_start = LIVE_BYTES.load(Ordering::Relaxed);
    let allocations_start = ALLOCATIONS.load(Ordering::Relaxed);
    let total_start = TOTAL_BYTES.load(Ordering::Relaxed);
    PEAK_BYTES.store(live_start, Ordering::Relaxed);
    let value = work();
    let stats = AllocStats {
        allocations: ALLOCATIONS.load(Ordering::Relaxed) - allocations_start,
        total_bytes: TOTAL_BYTES.load(Ordering::Relaxed) - total_start,
        peak_bytes: PEAK_BYTES
            .load(Ordering::Relaxed)
            .saturating_sub(live_start),
    };
    (value, stats)
}

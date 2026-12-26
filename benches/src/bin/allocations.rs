//! Single-threaded allocation probe. Never linked into Criterion or Callgrind.
// The gate is unused when feature unification leaves Hive on the polyfill.
#![cfg_attr(hive_allocator_gate, allow(unused_features), feature(allocator_api))]

use hive::allocator::{AllocError, Allocator, Global};
use hive_benches::{Case, CASES, SEED};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ptr::NonNull;

#[derive(Default, Copy, Clone, Debug)]
struct Counts {
    allocs: usize,
    frees: usize,
    bytes: usize,
    live: usize,
    peak: usize,
}

#[derive(Default, Copy, Clone)]
struct Meter {
    hive: Counts,
    scratch: Counts,
    peak: usize,
    measuring: bool,
    unmatched_free: bool,
}

thread_local! {
    static METER: Cell<Option<Meter>> = const { Cell::new(None) };
    static IN_HIVE: Cell<bool> = const { Cell::new(false) };
}

// Attribute each System request exactly once. During setup, only the Hive
// allocator is enabled, excluding pointer vectors and the boxed batch.
fn record(old: usize, new: usize) {
    let Some(mut m) = METER.get() else { return };
    let hive = IN_HIVE.get();
    if !hive && !m.measuring {
        return;
    }
    let c = if hive { &mut m.hive } else { &mut m.scratch };
    // Allocator callbacks must never unwind. Diagnose accounting mistakes
    // after leaving the instrumented region.
    m.unmatched_free |= old > c.live;
    c.allocs = c.allocs.saturating_add(usize::from(new != 0));
    c.frees = c.frees.saturating_add(usize::from(old != 0));
    c.bytes = c.bytes.saturating_add(new);
    c.live = c.live.saturating_sub(old).saturating_add(new);
    c.peak = c.peak.max(c.live);
    m.peak = m.peak.max(m.hive.live.saturating_add(m.scratch.live));
    METER.set(Some(m));
}

#[global_allocator]
static SYSTEM: Measured = Measured;

struct Measured;

// SAFETY: System owns all storage. Accounting uses only thread-local Copy
// fields and never allocates. Reallocation counts as a free and a new request.
unsafe impl GlobalAlloc for Measured {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = System.alloc(layout);
        if !ptr.is_null() {
            record(0, layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        record(layout.size(), 0);
        System.dealloc(ptr, layout);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let ptr = System.realloc(ptr, layout, size);
        if !ptr.is_null() {
            record(layout.size(), size);
        }
        ptr
    }
}

#[derive(Clone)]
struct Forward;

// SAFETY: Every request is forwarded to Global with the original layout.
unsafe impl Allocator for Forward {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        IN_HIVE.set(true);
        let result = Global.allocate(layout);
        IN_HIVE.set(false);
        result
    }

    unsafe fn deallocate(&self, ptr: NonNull<u8>, layout: Layout) {
        IN_HIVE.set(true);
        Global.deallocate(ptr, layout);
        IN_HIVE.set(false);
    }
}

fn measure(case: Case) -> (Counts, Meter, usize, usize) {
    METER.set(Some(Meter::default()));
    let batch = case.prepare_in(Forward);
    let initial = METER.take().unwrap();
    assert!(!initial.unmatched_free);
    let setup = initial.hive;
    METER.set(Some(Meter {
        hive: Counts {
            live: setup.live,
            peak: setup.live,
            ..Counts::default()
        },
        peak: setup.live,
        measuring: true,
        ..Meter::default()
    }));
    let completed = batch.run();
    let measured = METER.take().unwrap();
    assert!(!measured.unmatched_free);
    let (live, slots) = completed.verify();
    (setup, measured, live, slots)
}

fn main() {
    println!("case,seed,slots_per_group,items,operations,live_after,capacity_after,setup_allocs,setup_frees,setup_bytes,setup_live,hive_allocs,hive_frees,hive_bytes,hive_live,scratch_allocs,scratch_frees,scratch_bytes,scratch_peak,peak_live");
    for case in CASES {
        let (setup, m, live, slots) = measure(case);
        let h = m.hive;
        let s = m.scratch;
        println!(
            "{},{SEED},{},{},{},{live},{slots},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            case.name(),
            case.slots(),
            case.items(),
            case.operations(),
            setup.allocs,
            setup.frees,
            setup.bytes,
            setup.live,
            h.allocs,
            h.frees,
            h.bytes,
            h.live,
            s.allocs,
            s.frees,
            s.bytes,
            s.peak,
            m.peak
        );
    }
}

#[test]
fn forwarded_and_global_requests_are_counted_once() {
    METER.set(Some(Meter {
        measuring: true,
        ..Meter::default()
    }));
    let layout = Layout::new::<u64>();
    let block = Forward.allocate(layout).unwrap();
    let scratch = std::hint::black_box(Vec::<u8>::with_capacity(32));
    drop(scratch);
    // SAFETY: Same allocator and layout as the allocation above.
    unsafe { Forward.deallocate(block.cast(), layout) };
    let m = METER.take().unwrap();
    assert!(!m.unmatched_free);
    assert_eq!((m.hive.allocs, m.hive.frees, m.hive.bytes), (1, 1, 8));
    assert_eq!(
        (m.scratch.allocs, m.scratch.frees, m.scratch.bytes),
        (1, 1, 32)
    );
    assert_eq!(m.peak, 40);
}

#[test]
fn separates_setup_from_scratch_and_teardown() {
    for case in CASES {
        let (setup, m, _, _) = measure(case);
        assert!(setup.live > 0, "{case:?}");
        assert_eq!(m.hive.allocs, 0, "{case:?}");
        assert_eq!(m.hive.frees, 0, "{case:?}");
        if case != Case::Retain {
            assert_eq!(m.scratch.allocs, 0, "{case:?}");
        }
        assert_eq!(m.scratch.allocs, m.scratch.frees, "{case:?}");
        assert_eq!(m.scratch.live, 0, "{case:?}");
        assert_eq!(m.peak, setup.live + m.scratch.peak, "{case:?}");
    }
}

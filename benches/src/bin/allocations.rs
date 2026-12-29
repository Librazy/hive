//! Single-threaded allocation probe. Never linked into Criterion or Callgrind.
// The gate is unused when feature unification leaves Hive on the polyfill.
#![cfg_attr(hive_allocator_gate, allow(unused_features), feature(allocator_api))]

use hive::allocator::{AllocError, Allocator, Global};
use hive_benches::study::{baseline_cases, cases, Window};
use hive_benches::{Case, Storage, CASES, SEED};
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
    payload: Counts,
    peak: usize,
    measuring: bool,
    unmatched_free: bool,
}

thread_local! {
    static METER: Cell<Option<Meter>> = const { Cell::new(None) };
    static IN_PAYLOAD: Cell<bool> = const { Cell::new(false) };
    static IN_HIVE: Cell<bool> = const { Cell::new(false) };
}

// Attribute each System request exactly once. Setup tracks Hive and payload
// storage, excluding pointer vectors and the boxed batch.
fn record(old: usize, new: usize) {
    let Some(mut m) = METER.get() else { return };
    let hive = IN_HIVE.get();
    let payload = IN_PAYLOAD.get();
    if !hive && !payload && !m.measuring {
        return;
    }
    let c = if hive {
        &mut m.hive
    } else if payload {
        &mut m.payload
    } else {
        &mut m.scratch
    };
    // Allocator callbacks must never unwind. Diagnose accounting mistakes
    // after leaving the instrumented region.
    m.unmatched_free |= old > c.live;
    c.allocs = c.allocs.saturating_add(usize::from(new != 0));
    c.frees = c.frees.saturating_add(usize::from(old != 0));
    c.bytes = c.bytes.saturating_add(new);
    c.live = c.live.saturating_sub(old).saturating_add(new);
    c.peak = c.peak.max(c.live);
    m.peak = m.peak.max(
        m.hive
            .live
            .saturating_add(m.scratch.live)
            .saturating_add(m.payload.live),
    );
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
impl Storage for Forward {
    fn global_hive<T>(f: impl FnOnce() -> T) -> T {
        IN_HIVE.set(true);
        let result = f();
        IN_HIVE.set(false);
        result
    }

    fn payload<T>(f: impl FnOnce() -> T) -> T {
        IN_PAYLOAD.set(true);
        let result = f();
        IN_PAYLOAD.set(false);
        result
    }
}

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

fn start_measurement(initial: Meter) {
    assert!(!initial.unmatched_free);
    let setup = initial.hive;
    METER.set(Some(Meter {
        hive: Counts {
            live: setup.live,
            peak: setup.live,
            ..Counts::default()
        },
        payload: Counts {
            live: initial.payload.live,
            peak: initial.payload.live,
            ..Counts::default()
        },
        peak: setup.live.saturating_add(initial.payload.live),
        measuring: true,
        ..Meter::default()
    }));
}

fn measure(case: Case) -> (Meter, Meter, usize, usize) {
    METER.set(Some(Meter::default()));
    let batch = case.prepare_in(Forward);
    let initial = METER.take().unwrap();
    start_measurement(initial);
    let completed = batch.run();
    let measured = METER.take().unwrap();
    assert!(!measured.unmatched_free);
    let (live, slots) = completed.verify();
    (initial, measured, live, slots)
}

#[derive(Default)]
struct Probe {
    initial: Meter,
    measured: Meter,
}

impl Window for Probe {
    fn measure(&mut self, f: impl FnOnce()) {
        self.initial = METER.take().unwrap();
        start_measurement(self.initial);
        f();
        self.measured = METER.take().unwrap();
        assert!(!self.measured.unmatched_free);
    }
}

fn main() {
    let mode = std::env::args().nth(1);
    #[cfg(feature = "std")]
    if mode.as_deref() == Some("--contention") {
        // Inventory only. The thread-local meter cannot see worker requests.
        println!("case,seed,slots_per_group,items,operations,workers,guard_bytes");
        for c in hive_benches::pools::cases(true) {
            println!(
                "{},{SEED},{},{},{},{},{}",
                c.name,
                c.slots,
                c.items,
                c.items,
                c.workers,
                c.guard_bytes()
            );
        }
        return;
    }
    let header = "case,seed,slots_per_group,items,operations,live_after,capacity_after,setup_allocs,setup_frees,setup_bytes,setup_live,hive_allocs,hive_frees,hive_bytes,hive_live,scratch_allocs,scratch_frees,scratch_bytes,scratch_peak,peak_live,payload_setup,payload_allocs,payload_frees,payload_bytes,payload_live,payload_peak";
    if mode.as_deref() == Some("--blocks") {
        println!("groups,incompatible,live_incompatible,capacity_before,source_retained,{header}");
        for c in hive_benches::blocks::cases() {
            let mut probe = Probe::default();
            METER.set(Some(Meter::default()));
            let state = c.run_in(Forward, &mut probe);
            print!(
                "{},{},{},{},{},",
                c.groups,
                state.incompatible,
                state.live_incompatible,
                state.capacity_before,
                state.retained
            );
            let slots = c.slots();
            let operations = c.operations();
            row(
                c.name,
                slots,
                state.live,
                operations,
                (
                    probe.initial,
                    probe.measured,
                    state.live,
                    state.capacity_after,
                ),
            );
        }
        return;
    }
    if mode.as_deref() == Some("--layout") {
        use hive_benches::layout::{cases, ITEMS};
        println!("element_bytes,alignment,live_before,capacity_before,{header}");
        for c in cases() {
            let mut probe = Probe::default();
            METER.set(Some(Meter::default()));
            let s = c.run_in(Forward, &mut probe);
            print!(
                "{},{},{},{},",
                s.element_bytes, s.alignment, s.live_before, s.capacity_before
            );
            let operations = c.operations();
            row(
                c.name,
                c.slots,
                ITEMS,
                operations,
                (
                    probe.initial,
                    probe.measured,
                    s.live_after,
                    s.capacity_after,
                ),
            );
        }
        return;
    }
    #[cfg(feature = "std")]
    if mode.as_deref() == Some("--pool") {
        println!("guard_bytes,{header}");
        for c in hive_benches::pools::cases(false) {
            let mut probe = Probe::default();
            METER.set(Some(Meter::default()));
            let (live, slots) = c.run_in(Forward, &mut probe);
            print!("{},", c.guard_bytes());
            row(
                c.name,
                c.slots,
                c.items,
                c.items,
                (probe.initial, probe.measured, live, slots),
            );
        }
        return;
    }
    println!("{header}");
    if let Some(mode @ ("--study" | "--baseline")) = mode.as_deref() {
        let inventory = if mode == "--baseline" {
            baseline_cases()
        } else {
            cases()
        };
        for case in inventory {
            let mut probe = Probe::default();
            METER.set(Some(Meter::default()));
            let (live, slots) = case.run_in(Forward, &mut probe);
            row(
                case.name,
                case.slots as u16,
                case.items,
                case.operations,
                (probe.initial, probe.measured, live, slots),
            );
        }
        return;
    }
    for case in CASES {
        row(
            case.name(),
            case.slots(),
            case.items(),
            case.operations(),
            measure(case),
        );
    }
}

fn row(
    name: String,
    group: u16,
    items: usize,
    operations: usize,
    (initial, m, live, slots): (Meter, Meter, usize, usize),
) {
    let setup = initial.hive;
    let p = m.payload;
    let h = m.hive;
    let s = m.scratch;
    println!(
            "{},{SEED},{},{},{},{live},{slots},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            name,
            group,
            items,
            operations,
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
            m.peak,
            initial.payload.live,
            p.allocs,
            p.frees,
            p.bytes,
            p.live,
            p.peak
        );
}

#[test]
fn pinned_storage_survives_the_measurement_boundary() {
    METER.set(Some(Meter::default()));
    let metadata = Forward::global_hive(|| std::hint::black_box(Box::new(42_u64)));
    let mut probe = Probe::default();
    probe.measure(|| {
        Forward::global_hive(|| drop(metadata));
        drop(std::hint::black_box(Box::new(0_u8)));
    });
    assert_eq!(probe.initial.hive.live, 8);
    assert_eq!(probe.measured.hive.frees, 1);
    assert_eq!(probe.measured.hive.live, 0);
    assert_eq!(probe.measured.scratch.bytes, 1);
}

#[test]
fn measured_peak_excludes_payloads_freed_during_setup() {
    METER.set(Some(Meter::default()));
    IN_HIVE.set(true);
    record(0, 64);
    IN_HIVE.set(false);
    Forward::payload(|| {
        record(0, 8);
        record(0, 8);
        record(8, 0);
    });
    let initial = METER.take().unwrap();
    start_measurement(initial);
    let measured = METER.take().unwrap();
    assert_eq!(initial.peak, 80);
    assert_eq!(measured.peak, 72);
    assert_eq!(measured.peak, measured.hive.peak + measured.payload.peak);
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
    use hive_benches::{Payload, Phase};

    for case in CASES {
        let (initial, m, _, _) = measure(case);
        let setup = initial.hive;
        assert!(setup.live > 0, "{case:?}");
        assert_eq!(m.hive.allocs, 0, "{case:?}");
        assert_eq!(m.hive.frees, 0, "{case:?}");
        if case != Case::Retain {
            assert_eq!(m.scratch.allocs, 0, "{case:?}");
        }
        assert_eq!(m.scratch.allocs, m.scratch.frees, "{case:?}");
        assert_eq!(m.scratch.live, 0, "{case:?}");
        assert_eq!(
            m.peak,
            setup.live + m.scratch.peak + m.payload.peak,
            "{case:?}"
        );
        let n = case.items();
        let bytes = n * std::mem::size_of::<u64>();
        let expected = match case {
            Case::Reuse(Phase::Clear, Payload::Owned) => (bytes, 0, n, 0, bytes),
            Case::Reuse(Phase::Traverse, Payload::Owned) => (bytes, 0, 0, bytes, bytes),
            Case::Reuse(Phase::Cycle, Payload::Owned) => (0, 2 * n, n, bytes, bytes),
            _ => (0, 0, 0, 0, 0),
        };
        let p = m.payload;
        assert_eq!(
            (initial.payload.live, p.allocs, p.frees, p.live, p.peak),
            expected,
            "{case:?}"
        );
    }
}

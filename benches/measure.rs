use criterion::{Criterion, Throughput};
use hive_benches::study::Window;
use std::hint::black_box;
use std::time::{Duration, Instant};

struct Clock(Duration);

impl Window for Clock {
    fn measure(&mut self, f: impl FnOnce()) {
        let start = Instant::now();
        invoke(f);
        self.0 += start.elapsed();
    }
}

#[cfg_attr(hive_bench_noinline, inline(never))]
fn invoke(f: impl FnOnce()) {
    f();
}

// Callgrind toggles collection around this symbol in the very same executable.
// The fixed cost of entering a dynamic callback is part of the simulated counts.
#[inline(never)]
#[no_mangle]
fn hive_study_region(f: &mut dyn FnMut()) {
    black_box(f)();
}

struct Profile;
impl Window for Profile {
    fn measure(&mut self, f: impl FnOnce()) {
        let mut once = Some(f);
        hive_study_region(&mut || invoke(once.take().unwrap()));
    }
}

struct Perf<F>(F);
impl<F: FnMut(&[u8])> Window for Perf<F> {
    fn measure(&mut self, f: impl FnOnce()) {
        (self.0)(b"enable\n");
        invoke(f);
        (self.0)(b"disable\n");
    }
}

pub trait Case {
    fn name(&self) -> &str;
    fn operations(&self) -> usize;
    fn run(&self, window: &mut impl Window);

    fn elapsed(&self) -> Duration {
        timed(self)
    }
}

pub fn timed(case: &(impl Case + ?Sized)) -> Duration {
    let mut clock = Clock(Duration::ZERO);
    case.run(&mut clock);
    clock.0
}

pub fn run(cases: Vec<impl Case>) {
    let mode = std::env::args().nth(1);
    if matches!(mode.as_deref(), Some("--profile-case" | "--native-case")) {
        let name = std::env::args().nth(2).unwrap();
        let case = cases.iter().find(|c| c.name() == name).unwrap();
        if mode.as_deref() == Some("--profile-case") {
            case.run(&mut Profile);
        } else {
            let mut perf = Perf(hive_benches::perf_control());
            case.run(&mut Clock(Duration::ZERO));
            const RUNS: usize = 16;
            for _ in 0..RUNS {
                case.run(&mut perf);
            }
            println!("{RUNS}");
        }
        return;
    }
    let mut c = Criterion::default().configure_from_args();
    let mut group = c.benchmark_group("operations");
    for case in cases {
        group.throughput(Throughput::Elements(case.operations() as u64));
        group.bench_function(case.name(), |b| {
            b.iter_custom(|iterations| (0..iterations).map(|_| black_box(&case).elapsed()).sum());
        });
    }
    group.finish();
    c.final_summary();
}

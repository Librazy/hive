use criterion::{criterion_group, Criterion, Throughput};
use hive_benches::CASES;
use std::time::{Duration, Instant};

fn operations(c: &mut Criterion) {
    let mut group = c.benchmark_group("operations");
    for case in CASES {
        group.throughput(Throughput::Elements(case.operations() as u64));
        group.bench_function(case.name(), |b| {
            b.iter_custom(|iterations| {
                let mut elapsed = Duration::ZERO;
                for _ in 0..iterations {
                    let input = case.prepare();
                    let start = Instant::now();
                    let output = input.run();
                    elapsed += start.elapsed();
                    output.verify();
                }
                elapsed
            });
        });
    }
    group.finish();
}

criterion_group!(benches, operations);
fn main() {
    if std::env::args().nth(1).as_deref() == Some("--native-case") {
        native_case();
    } else {
        benches();
        Criterion::default().configure_from_args().final_summary();
    }
}

fn native_case() {
    let name = std::env::args().nth(2).unwrap();
    let case = CASES.into_iter().find(|case| case.name() == name).unwrap();
    let mut signal = hive_benches::perf_control();
    case.prepare().run().verify();
    const RUNS: usize = 16;
    for _ in 0..RUNS {
        let input = case.prepare();
        signal(b"enable\n");
        let output = input.run();
        signal(b"disable\n");
        output.verify();
    }
    println!("{RUNS}");
}

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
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
criterion_main!(benches);

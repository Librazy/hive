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
    use std::fs::File;
    use std::io::{BufRead, BufReader, Write};
    let mut args = std::env::args().skip(2);
    let name = args.next().unwrap();
    let case = CASES.into_iter().find(|case| case.name() == name).unwrap();
    let mut control = File::options()
        .write(true)
        .open(args.next().unwrap())
        .unwrap();
    let mut ack = BufReader::new(File::open(args.next().unwrap()).unwrap());
    let mut line = String::with_capacity(16);
    let mut signal = |command: &[u8]| {
        control.write_all(command).unwrap();
        line.clear();
        ack.read_line(&mut line).unwrap();
        // perf can write "ack\n\0". The NUL remains for the next read_line.
        assert_eq!(line.trim_start_matches('\0').trim(), "ack");
    };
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

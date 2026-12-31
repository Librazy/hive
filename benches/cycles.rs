//! Measure fill, optional shuffle and clear in the same reusable pool cycle.
use hive::{BlockCapacityLimits, Pool, SyncPool};
use hive_benches::{study::shuffle, SEED};
use std::hint::black_box;
use std::ops::DerefMut;
use std::time::{Duration, Instant};

const ITEMS: usize = 100_000;
const SLOTS: u16 = 1_000;

#[derive(Clone, Copy, Debug)]
enum Work {
    Push,
    Read,
    Update,
}

fn cycle<G: DerefMut<Target = u64>>(
    insert: impl Fn(u64) -> G,
    work: Work,
    random: bool,
    target: Duration,
) -> (usize, [Duration; 3]) {
    let mut guards = Vec::with_capacity(ITEMS);
    let prices: Vec<_> = if matches!(work, Work::Update) {
        (0..ITEMS as u64).map(|i| 1 + i * 7919 % 20_000).collect()
    } else {
        Vec::new()
    };
    let expected: u64 = match work {
        Work::Update => prices
            .iter()
            .map(|&p| if p >= 10_000 { p - p / 10 } else { p })
            .sum(),
        _ => (0..ITEMS as u64).sum(),
    };

    // Specialize the fill loop for each caller. Keep the guard itself visible
    // to the optimizer, even when consuming the value through black_box.
    let fill = |guards: &mut Vec<G>| {
        match work {
            Work::Push => {
                for i in 0..ITEMS {
                    guards.push(insert(i as u64));
                }
            }
            Work::Read => {
                for i in 0..ITEMS {
                    let guard = insert(i as u64);
                    black_box(*guard);
                    guards.push(guard);
                }
            }
            Work::Update => {
                let mut total = 0;
                for &price in black_box(&prices) {
                    let mut guard = insert(price);
                    if *guard >= 10_000 {
                        *guard -= *guard / 10;
                    }
                    total += *guard;
                    guards.push(guard);
                }
                assert_eq!(black_box(total), expected);
            }
        }
        black_box(guards);
    };

    // Warm up both allocations. Verify the stored values outside the clock.
    fill(&mut guards);
    assert_eq!(guards.len(), ITEMS);
    assert_eq!(guards.iter().map(|g| **g).sum::<u64>(), expected);
    if random {
        shuffle(&mut guards, &mut { SEED });
    }
    guards.clear();

    let mut elapsed = [Duration::ZERO; 3];
    let mut passes = 0;
    loop {
        let start = Instant::now();
        fill(&mut guards);
        let filled = Instant::now();
        let ordered = if random {
            shuffle(&mut guards, &mut { SEED });
            Instant::now()
        } else {
            filled
        };
        black_box(&mut guards).clear();
        let end = Instant::now();
        elapsed[0] += filled - start;
        elapsed[1] += ordered - filled;
        elapsed[2] += end - ordered;
        passes += 1;
        if elapsed.iter().sum::<Duration>() >= target {
            return (passes, elapsed);
        }
    }
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let list = args.iter().any(|s| s == "--list");
    let target = if !args.iter().any(|s| s == "--bench") {
        Duration::ZERO // cargo test --bench cycles
    } else if args.iter().any(|s| s == "--quick") {
        Duration::from_millis(25)
    } else {
        Duration::from_millis(250)
    };
    let mut selected: Vec<_> = args.iter().filter(|s| !s.starts_with("--")).collect();
    let all = selected.is_empty();
    if list {
        println!("case,seed,slots_per_group,items,operations,live_after,guard_bytes");
    } else {
        println!("case,passes,fill_ns,shuffle_ns,clear_ns");
    }
    let limits = BlockCapacityLimits::new(SLOTS, SLOTS);
    for work in [Work::Push, Work::Read, Work::Update] {
        for random in [false, true] {
            for sync in [false, true] {
                let pool = if sync { "sync" } else { "pool" };
                let order = if random { "random" } else { "forward" };
                let name = format!("{pool}_{work:?}_{order}").to_lowercase();
                if !all {
                    let Some(index) = selected.iter().position(|s| **s == name) else {
                        continue;
                    };
                    selected.swap_remove(index);
                }
                if list {
                    let bytes = if sync {
                        size_of::<hive::SyncPooled<u64>>()
                    } else {
                        size_of::<hive::Pooled<'_, u64>>()
                    };
                    println!("{name},{SEED},{SLOTS},{ITEMS},{ITEMS},0,{bytes}");
                    continue;
                }
                let (passes, elapsed) = if sync {
                    let p = SyncPool::try_new(limits).unwrap();
                    let result = cycle(|v| p.insert(v), work, random, target);
                    assert_eq!((p.len(), p.capacity()), (0, ITEMS));
                    result
                } else {
                    let p = Pool::try_new(limits).unwrap();
                    let result = cycle(|v| p.insert(v), work, random, target);
                    assert_eq!((p.len(), p.capacity()), (0, ITEMS));
                    result
                };
                let [fill, shuffle, clear] = elapsed.map(|d| d.as_nanos());
                println!("{name},{passes},{fill},{shuffle},{clear}");
            }
        }
    }
    assert!(
        selected.is_empty(),
        "unknown or repeated cases: {selected:?}"
    );
}

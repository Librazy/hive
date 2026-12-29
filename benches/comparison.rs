use criterion::measurement::WallTime;
use criterion::{
    criterion_group, criterion_main, BatchSize, BenchmarkGroup, BenchmarkId, Criterion, Throughput,
};
use hive::{BlockCapacityLimits, Hive, PinnedHive};
use std::collections::{LinkedList, VecDeque};
#[cfg(feature = "pin-init")]
use std::convert::Infallible;
use std::hint::black_box;
use std::time::Duration;

mod common;
use common::*;

fn bench_append(c: &mut Criterion) {
    let mut group = c.benchmark_group("append");
    group.bench_function(BenchmarkId::new("Hive::insert", LARGE_N), |b| {
        b.iter_with_large_drop(|| {
            let mut h = Hive::with_capacity(LARGE_N);
            for i in 0..LARGE_N {
                h.insert(black_box(i));
            }
            black_box(&mut h);
            h
        });
    });
    group.bench_function(BenchmarkId::new("Vec::push", LARGE_N), |b| {
        b.iter_with_large_drop(|| {
            let mut v = Vec::with_capacity(LARGE_N);
            for i in 0..LARGE_N {
                v.push(black_box(i));
            }
            black_box(&mut v);
            v
        });
    });
    group.bench_function(BenchmarkId::new("VecDeque::push_back", LARGE_N), |b| {
        b.iter_with_large_drop(|| {
            let mut d = VecDeque::with_capacity(LARGE_N);
            for i in 0..LARGE_N {
                d.push_back(black_box(i));
            }
            black_box(&mut d);
            d
        });
    });
    group.bench_function(BenchmarkId::new("LinkedList::push_back", LARGE_N), |b| {
        b.iter_with_large_drop(|| {
            let mut l = LinkedList::new();
            for i in 0..LARGE_N {
                l.push_back(black_box(i));
            }
            black_box(&mut l);
            l
        });
    });
    group.bench_function(
        BenchmarkId::new("Hive::insert (no reserve)", LARGE_N),
        |b| {
            b.iter_with_large_drop(|| {
                let mut h = Hive::new();
                for i in 0..LARGE_N {
                    h.insert(black_box(i));
                }
                black_box(&mut h);
                h
            });
        },
    );
    group.bench_function(BenchmarkId::new("Vec::push (no reserve)", LARGE_N), |b| {
        b.iter_with_large_drop(|| {
            let mut v = Vec::new();
            for i in 0..LARGE_N {
                v.push(black_box(i));
            }
            black_box(&mut v);
            v
        });
    });
    group.bench_function(
        BenchmarkId::new("VecDeque::push_back (no reserve)", LARGE_N),
        |b| {
            b.iter_with_large_drop(|| {
                let mut d = VecDeque::new();
                for i in 0..LARGE_N {
                    d.push_back(black_box(i));
                }
                black_box(&mut d);
                d
            });
        },
    );
    group.finish();
}

fn bench_bulk_insertion(c: &mut Criterion) {
    use criterion::{BatchSize, Throughput};

    let mut group = c.benchmark_group("hive_bulk_insertion");
    group.throughput(Throughput::Elements(MIXED_N as u64));
    let values: Vec<u32> = (0..MIXED_N as u32).collect();

    // Exclude teardown throughout. Only insert_many and collect include allocation.
    group.bench_function("insert_many_growing", |b| {
        b.iter_batched_ref(
            Hive::new,
            |h| h.insert_many(0..black_box(MIXED_N as u32)),
            BatchSize::PerIteration,
        );
    });
    group.bench_function("collect", |b| {
        b.iter_batched(
            || 0..black_box(MIXED_N as u32),
            |range| range.collect::<Hive<_>>(),
            BatchSize::PerIteration,
        );
    });
    group.bench_function("extend_reserved", |b| {
        b.iter_batched_ref(
            || Hive::with_capacity(MIXED_N),
            |h| h.extend(0..black_box(MIXED_N as u32)),
            BatchSize::PerIteration,
        );
    });
    group.bench_function("extend_reserved_slice", |b| {
        b.iter_batched_ref(
            || Hive::<u32>::with_capacity(MIXED_N),
            |h| h.extend(black_box(values.as_slice())),
            BatchSize::PerIteration,
        );
    });
    group.bench_function("extend_reserved_u8", |b| {
        b.iter_batched_ref(
            || Hive::<u8>::with_capacity(MIXED_N),
            |h| h.extend((0..black_box(MIXED_N)).map(|i| i as u8)),
            BatchSize::PerIteration,
        );
    });

    // Refill the same number of slots in isolated holes and longer erased runs.
    for run in [1, 64] {
        group.bench_function(BenchmarkId::new("extend_erased_run", run), |b| {
            b.iter_batched_ref(
                || {
                    let mut h = Hive::with_capacity(2 * MIXED_N);
                    for i in 0..2 * MIXED_N as u32 {
                        h.insert(i);
                    }
                    h.retain(|i| i / run % 2 == 1);
                    h
                },
                |h| h.extend(0..black_box(MIXED_N as u32)),
                BatchSize::PerIteration,
            );
        });
    }
    group.finish();
}

fn bench_hive_insertion_paths(c: &mut Criterion) {
    let mut group = c.benchmark_group("hive_insertion_paths_non_trivial");
    group.bench_function(BenchmarkId::new("insert", INSERT_PATH_N), |b| {
        b.iter_with_large_drop(|| {
            let mut h = Hive::with_capacity(INSERT_PATH_N);
            for i in 0..INSERT_PATH_N {
                h.insert(black_box(NonTrivialElement::new(i)));
            }
            black_box(&mut h);
            h
        });
    });
    group.bench_function(BenchmarkId::new("emplace", INSERT_PATH_N), |b| {
        b.iter_with_large_drop(|| {
            let mut h = Hive::with_capacity(INSERT_PATH_N);
            for i in 0..INSERT_PATH_N {
                h.emplace_raw(|| black_box(NonTrivialElement::new(i)));
            }
            black_box(&mut h);
            h
        });
    });
    #[cfg(feature = "pin-init")]
    group.bench_function(BenchmarkId::new("insert_pin_init", INSERT_PATH_N), |b| {
        b.iter_with_large_drop(|| {
            let mut h = Hive::with_capacity(INSERT_PATH_N);
            for i in 0..INSERT_PATH_N {
                h.insert_pin_init_raw::<_, Infallible>(black_box(NonTrivialElement::new(i)))
                    .unwrap();
            }
            black_box(&mut h);
            h
        });
    });
    #[cfg(feature = "pin-init")]
    group.bench_function(
        BenchmarkId::new("insert_pin_init_fields", INSERT_PATH_N),
        |b| {
            b.iter_with_large_drop(|| {
                let mut h = Hive::with_capacity(INSERT_PATH_N);
                for i in 0..INSERT_PATH_N {
                    h.insert_pin_init(non_trivial_pin_init(black_box(i)))
                        .unwrap();
                }
                black_box(&mut h);
                h
            });
        },
    );
    group.bench_function(BenchmarkId::new("insert_with", INSERT_PATH_N), |b| {
        b.iter_with_large_drop(|| {
            let mut h = Hive::with_capacity(INSERT_PATH_N);
            for i in 0..INSERT_PATH_N {
                h.insert_with(|value: &mut NonTrivialElement| {
                    value.reset(black_box(i));
                });
            }
            black_box(&mut h);
            h
        });
    });
    group.bench_function(
        BenchmarkId::new("insert_with_reuse_erased", INSERT_PATH_N),
        |b| {
            b.iter_with_large_drop(|| {
                let mut h = Hive::with_capacity(INSERT_PATH_N);
                let ptrs: Vec<*const NonTrivialElement> = (0..INSERT_PATH_N)
                    .map(|i| h.insert_raw(NonTrivialElement::new(i)))
                    .collect();

                for i in (0..INSERT_PATH_N).step_by(2) {
                    unsafe {
                        h.erase_raw(ptrs[i]);
                    }
                }

                for i in (0..INSERT_PATH_N).step_by(2) {
                    h.insert_with(|value: &mut NonTrivialElement| {
                        value.reset(black_box(i + INSERT_PATH_N));
                    });
                }
                black_box(&mut h);
                black_box(&ptrs);
                h
            });
        },
    );
    group.finish();
}

fn bench_hive_huge_insertion_paths(c: &mut Criterion) {
    let mut group = c.benchmark_group("hive_insertion_paths_huge");
    group.bench_function(BenchmarkId::new("insert", MIXED_N), |b| {
        b.iter_with_large_drop(|| {
            let mut h = Hive::with_capacity(MIXED_N);
            for i in 0..MIXED_N {
                let element = HugeElement::new(i);
                h.insert(black_box(element));
            }
            black_box(&mut h);
            h
        });
    });

    #[cfg(feature = "pin-init")]
    group.bench_function(BenchmarkId::new("insert_pin_init", MIXED_N), |b| {
        b.iter_with_large_drop(|| {
            let mut h = Hive::with_capacity(MIXED_N);
            for i in 0..MIXED_N {
                h.insert_pin_init_raw::<_, Infallible>(huge_pin_init(black_box(i)))
                    .unwrap();
            }
            black_box(&mut h);
            h
        });
    });

    group.finish();
}

fn bench_iteration(c: &mut Criterion) {
    let mut hive = Hive::with_capacity(LARGE_N);
    for i in 0..LARGE_N as u64 {
        hive.insert(i);
    }
    let vec: Vec<u64> = (0..LARGE_N as u64).collect();
    let deque: VecDeque<u64> = (0..LARGE_N as u64).collect();
    let list: LinkedList<u64> = (0..LARGE_N as u64).collect();

    let mut group = c.benchmark_group("iteration_sum");
    group.bench_function(BenchmarkId::new("Hive::iter", LARGE_N), |b| {
        b.iter(|| black_box(hive.iter().copied().sum::<u64>()));
    });
    group.bench_function(BenchmarkId::new("Vec::iter", LARGE_N), |b| {
        b.iter(|| black_box(vec.iter().copied().sum::<u64>()));
    });
    group.bench_function(BenchmarkId::new("VecDeque::iter", LARGE_N), |b| {
        b.iter(|| black_box(deque.iter().copied().sum::<u64>()));
    });
    group.bench_function(BenchmarkId::new("LinkedList::iter", LARGE_N), |b| {
        b.iter(|| black_box(list.iter().copied().sum::<u64>()));
    });
    group.finish();
}

fn bench_clear(c: &mut Criterion) {
    struct WithDrop(u32);

    impl Drop for WithDrop {
        fn drop(&mut self) {
            black_box(self.0);
        }
    }

    fn input<T>(make: impl Fn(u32) -> T, fragmented: bool) -> Hive<T> {
        let mut hive = Hive::with_capacity(MIXED_N);
        hive.extend((0..MIXED_N as u32).map(make));
        if fragmented {
            let mut i = 0;
            hive.retain(|_| {
                i += 1;
                i % 4 != 0
            });
        }
        hive
    }

    let mut group = c.benchmark_group("hive_clear");
    for (layout, fragmented) in [("dense", false), ("erased_25pct", true)] {
        // Exclude construction, fragmentation and deallocation from the timing.
        group.bench_function(BenchmarkId::new("u32", layout), |b| {
            b.iter_batched_ref(
                || input(|i| i, fragmented),
                Hive::clear,
                BatchSize::NumIterations(16),
            );
        });
        group.bench_function(BenchmarkId::new("with_drop", layout), |b| {
            b.iter_batched_ref(
                || input(WithDrop, fragmented),
                Hive::clear,
                BatchSize::NumIterations(16),
            );
        });
    }
    group.finish();
}

fn bench_clear_skipfield_scan(c: &mut Criterion) {
    const SLOTS: u32 = 65_519;

    #[repr(transparent)]
    struct WithDrop<T: Copy>(T);

    impl<T: Copy> Drop for WithDrop<T> {
        fn drop(&mut self) {
            black_box(self.0);
        }
    }

    fn bench_type<T: Copy>(
        group: &mut BenchmarkGroup<'_, WallTime>,
        element: &str,
        capacity: u16,
        make: impl Fn(u32) -> T,
    ) {
        for (layout, stride) in [
            ("dense", 0),
            ("erased_1_in_32", 32),
            ("erased_1_in_16", 16),
            ("erased_1_in_8", 8),
            ("erased_1_in_4", 4),
        ] {
            group.bench_function(BenchmarkId::new(element, layout), |b| {
                b.iter_batched_ref(
                    || {
                        let limits = BlockCapacityLimits::new(capacity, capacity);
                        let mut hive = Hive::try_new(limits).unwrap();
                        hive.extend((0..SLOTS).map(|i| WithDrop(make(i))));
                        if stride != 0 {
                            let mut index = 0;
                            hive.retain(|_| {
                                index += 1;
                                index % stride != 0
                            });
                        }
                        hive
                    },
                    Hive::clear,
                    BatchSize::NumIterations(16),
                );
            });
        }
    }

    let mut group = c.benchmark_group("hive_clear_skipfield_scan");
    bench_type(&mut group, "u8", 240, |i| i as u8);
    bench_type(&mut group, "u32", 4096, |i| i);
    group.finish();
}

fn bench_iterator_jumps(c: &mut Criterion) {
    const N: usize = 262_144;
    let mut group = c.benchmark_group("hive_iterator_jumps");
    for layout in ["dense", "erased_1_in_16"] {
        let mut h = Hive::try_new(BlockCapacityLimits::new(4096, 4096)).unwrap();
        let slots: Vec<_> = (0..N as u32).map(|i| h.insert_raw(i)).collect();
        if layout == "erased_1_in_16" {
            for &slot in slots.iter().step_by(16) {
                // SAFETY: Each pointer identifies a distinct live element.
                unsafe { h.erase_raw(slot) };
            }
        }
        let jump = h.len() * 2 / 3;
        let start = slots[N / 3];
        // Reuse the same live pointer to measure distance with a warm lookup hint.
        assert!(h.get_raw(start).is_some());
        group.bench_function(BenchmarkId::new("nth", layout), |b| {
            b.iter(|| black_box(&h).iter().nth(black_box(jump)).copied());
        });
        group.bench_function(BenchmarkId::new("nth_back", layout), |b| {
            b.iter(|| black_box(&h).iter().nth_back(black_box(jump)).copied());
        });
        group.bench_function(BenchmarkId::new("iter_from", layout), |b| {
            b.iter(|| black_box(&h).iter_from_raw(black_box(start)).unwrap().len());
        });
        group.bench_function(BenchmarkId::new("iter_mut_from", layout), |b| {
            b.iter(|| {
                black_box(&mut h)
                    .iter_mut_from_raw(black_box(start))
                    .unwrap()
                    .len()
            });
        });
        group.bench_function(BenchmarkId::new("short_nth", layout), |b| {
            b.iter(|| black_box(&h).iter().nth(black_box(1)).copied());
        });
    }
    group.finish();
}

fn bench_for_each_type<T: Copy + Into<u64>>(
    group: &mut BenchmarkGroup<'_, WallTime>,
    block_capacity: u16,
    value: impl Fn(usize) -> T,
) {
    let capacity = block_capacity as usize;
    let slots = LARGE_N / capacity * capacity;
    for (pattern, erase_every) in [
        ("no_erasures", None),
        ("erase_every_100th", Some(100)),
        ("erase_every_16th", Some(16)),
        ("erase_every_4th", Some(4)),
    ] {
        let mut hive =
            Hive::try_new(BlockCapacityLimits::new(block_capacity, block_capacity)).unwrap();
        hive.reserve(slots);
        hive.extend((0..slots).map(&value));
        if let Some(step) = erase_every {
            let mut slot = 0;
            hive.retain(|_| {
                slot += 1;
                slot % step != 0
            });
        }

        group.throughput(Throughput::Elements(hive.len() as u64));
        group.bench_function(BenchmarkId::new(std::any::type_name::<T>(), pattern), |b| {
            b.iter(|| {
                let mut sum = 0u64;
                black_box(&hive)
                    .iter()
                    .for_each(|&value| sum += value.into());
                black_box(sum)
            });
        });
    }
}

fn bench_hive_for_each(c: &mut Criterion) {
    let mut group = c.benchmark_group("hive_for_each_sum");
    // Use whole blocks and keep the erasure patterns on either side of the word-scan cutoff.
    bench_for_each_type(&mut group, 240, |i| i as u8);
    bench_for_each_type(&mut group, 4096, |i| i as u32);
    group.finish();
}

fn bench_hive_folds(c: &mut Criterion) {
    use std::ops::ControlFlow;

    let mut group = c.benchmark_group("hive_folds");
    let values: Vec<_> = (0..LARGE_N as u32).collect();
    group.bench_function("slice_sum", |b| {
        b.iter(|| {
            black_box(&values)
                .iter()
                .map(|&x| u64::from(x))
                .sum::<u64>()
        });
    });
    let limits = BlockCapacityLimits::new(4096, 4096);
    for (layout, step) in [("dense", None), ("erased_1_in_16", Some(16))] {
        let mut hive = Hive::try_new(limits).unwrap();
        hive.extend(values.iter().copied());
        if let Some(step) = step {
            hive.retain(|&x| x % step != 0);
        }
        let skip = hive.len() * 3 / 4 + 17;
        let stop = values[LARGE_N / 2 + 1];
        group.bench_function(BenchmarkId::new("map_sum", layout), |b| {
            b.iter(|| black_box(&hive).iter().map(|&x| u64::from(x)).sum::<u64>());
        });
        group.bench_function(BenchmarkId::new("skip_sum", layout), |b| {
            b.iter(|| {
                black_box(&hive)
                    .iter()
                    .skip(black_box(skip))
                    .map(|&x| u64::from(x))
                    .sum::<u64>()
            });
        });
        group.bench_function(BenchmarkId::new("try_fold", layout), |b| {
            b.iter(|| {
                let stop = black_box(stop);
                black_box(&hive).iter().try_fold(0u64, |sum, &x| {
                    if x == stop {
                        ControlFlow::Break(sum)
                    } else {
                        ControlFlow::Continue(sum + u64::from(x))
                    }
                })
            });
        });
    }

    // Unused capacity must not count as holes in the word-scan heuristic.
    let mut tail = Hive::try_new(limits).unwrap();
    tail.extend(0..2048u32);
    tail.retain(|&x| x % 16 != 0);
    group.bench_function("partial_tail_for_each", |b| {
        b.iter(|| {
            let mut sum = 0u64;
            black_box(&tail).iter().for_each(|&x| sum += u64::from(x));
            sum
        });
    });
    group.finish();
}

struct ErasureValue(usize);

impl Drop for ErasureValue {
    fn drop(&mut self) {
        black_box(self.0);
    }
}

fn bench_hive_drop(c: &mut Criterion) {
    const COUNT: usize = 65_519;
    const FRONT: usize = 17;
    const BACK: usize = 29;
    let mut group = c.benchmark_group("hive_drop");
    for capacity in [240, 4096] {
        let limits = BlockCapacityLimits::new(capacity, capacity);
        for (shape, erase_every) in [("dense", None), ("light", Some(32)), ("heavy", Some(2))] {
            let size = format!("{capacity}_slots/{shape}");
            let make_hive = || {
                let mut hive = Hive::try_new(limits).unwrap();
                hive.extend((0..COUNT).map(ErasureValue));
                if let Some(step) = erase_every {
                    hive.retain(|item| !(item.0 + 1).is_multiple_of(step));
                }
                hive
            };
            let live = COUNT - erase_every.map_or(0, |step| COUNT / step);
            group.throughput(Throughput::Elements(live as u64));
            group.bench_function(BenchmarkId::new("hive", &size), |b| {
                b.iter_batched(
                    make_hive,
                    |hive| drop(black_box(hive)),
                    BatchSize::PerIteration,
                );
            });
            group.throughput(Throughput::Elements((live - FRONT - BACK) as u64));
            group.bench_function(BenchmarkId::new("partial_into_iter", &size), |b| {
                b.iter_batched(
                    || {
                        let mut iter = make_hive().into_iter();
                        drop(iter.nth(FRONT - 1));
                        drop(iter.nth_back(BACK - 1));
                        iter
                    },
                    |iter| drop(black_box(iter)),
                    BatchSize::PerIteration,
                );
            });
        }
    }
    group.finish();
}

fn bench_erasure_shapes<T>(
    group: &mut BenchmarkGroup<'_, WallTime>,
    capacity: u16,
    count: usize,
    kind: &str,
    make: impl Fn(usize) -> T,
    value: impl Fn(&T) -> usize,
) {
    let width = usize::from(capacity);
    let limits = BlockCapacityLimits::new(capacity, capacity);
    let size = format!("{kind}/{capacity}_slots/{count}");
    for (name, parameter) in [
        ("all", 0),
        ("whole_groups", width),
        ("fragmented_groups", width),
        ("one_survivor_per_group", width),
        ("sparse", 32),
        ("alternating", 2),
        ("runs", 2),
        ("runs", 4),
        ("runs", 8),
        ("runs", 16),
        ("runs", 64),
        ("unique", 2),
        ("unique", 8),
        ("unique", 64),
    ] {
        let live_count = if name == "fragmented_groups" {
            // Setup erases indices 1, 5, 9, and so on.
            count - count.saturating_sub(1).div_ceil(4)
        } else {
            count
        };
        group.throughput(Throughput::Elements(live_count as u64));
        group.bench_function(
            BenchmarkId::new(format!("{name}_{parameter}"), &size),
            |b| {
                b.iter_batched_ref(
                    || {
                        let mut hive = Hive::try_new(limits).unwrap();
                        hive.extend((0..count).map(&make));
                        if name == "fragmented_groups" {
                            hive.retain(|item| value(item) % 4 != 1);
                        }
                        debug_assert_eq!(hive.len(), live_count);
                        hive
                    },
                    |h| match name {
                        "all" => h.retain(|_| false),
                        "whole_groups" | "fragmented_groups" => {
                            h.retain(|item| (value(item) / width).is_multiple_of(2));
                        }
                        "unique" => {
                            black_box(
                                h.unique_by(|a, b| value(a) / parameter == value(b) / parameter),
                            );
                        }
                        "runs" => h.retain(|item| (value(item) / parameter).is_multiple_of(2)),
                        "one_survivor_per_group" => {
                            h.retain(|item| value(item).is_multiple_of(width))
                        }
                        _ => h.retain(|item| !value(item).is_multiple_of(parameter)),
                    },
                    BatchSize::PerIteration,
                );
            },
        );
    }
}

fn bench_hive_erasure_scaling(c: &mut Criterion) {
    let mut group = c.benchmark_group("hive_erasure_scaling");
    let cases = [
        (4u16, 4_096),
        (4, 8_192),
        (4, 16_384),
        (4, 32_768),
        (240, 32_768),
        (4_096, 32_768),
    ];
    for (capacity, count) in cases {
        let limits = BlockCapacityLimits::new(capacity, capacity);
        let size = format!("{capacity}_slots/{count}");
        let width = usize::from(capacity);
        let make_hive = || {
            let mut hive = Hive::try_new(limits).unwrap();
            hive.extend(0..count);
            hive
        };
        group.throughput(Throughput::Elements(count as u64));
        for (name, keep) in [
            ("retain_alternating_groups", width),
            ("retain_alternating_slots", 1),
            ("retain_group_ranges", 4 * width),
        ] {
            group.bench_function(BenchmarkId::new(name, &size), |b| {
                b.iter_batched_ref(
                    make_hive,
                    |h| h.retain(|&i| (i / keep).is_multiple_of(2)),
                    BatchSize::PerIteration,
                );
            });
        }
        group.bench_function(BenchmarkId::new("unique_runs_of_eight", &size), |b| {
            b.iter_batched_ref(
                || {
                    let mut hive = Hive::try_new(limits).unwrap();
                    hive.extend((0..count).map(|i| i / 8));
                    hive
                },
                |h| black_box(h.unique()),
                BatchSize::PerIteration,
            );
        });

        if capacity == 4 {
            // Empty the second group before the first in each pair. The next
            // erase then needs the predecessor of the detached group.
            group.bench_function(BenchmarkId::new("erase_reversed_batches", &size), |b| {
                b.iter_batched_ref(
                    || {
                        let mut hive = Hive::try_new(limits).unwrap();
                        hive.reserve(count);
                        let slots: Vec<_> = (0..count).map(|i| hive.insert_raw(i)).collect();
                        (hive, slots)
                    },
                    |(hive, slots)| {
                        for batch in slots.chunks(8) {
                            for &slot in batch.iter().rev() {
                                // Each pointer identifies a distinct live slot.
                                unsafe { hive.erase_raw(slot) };
                            }
                        }
                    },
                    BatchSize::PerIteration,
                );
            });
        }

        if capacity != 4 || count == 4_096 {
            // Remove the same entire groups in each order. Only the sequence
            // of lookups changes. Construct the shuffled order outside timing.
            let forward: Vec<_> = (0..count).filter(|i| i / width % 2 == 1).collect();
            let reverse: Vec<_> = forward.iter().copied().rev().collect();
            let mut random = forward.clone();
            let mut state = 42u32;
            for i in (1..random.len()).rev() {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                random.swap(i, state as usize % (i + 1));
            }
            group.throughput(Throughput::Elements(forward.len() as u64));
            for (name, order) in [
                ("erase_forward", forward),
                ("erase_reverse", reverse),
                ("erase_random", random),
            ] {
                group.bench_function(BenchmarkId::new(name, &size), |b| {
                    b.iter_batched_ref(
                        || {
                            let mut hive = Hive::try_new(limits).unwrap();
                            hive.reserve(count);
                            let slots: Vec<_> = (0..count).map(|i| hive.insert_raw(i)).collect();
                            let targets: Vec<_> = order.iter().map(|&i| slots[i]).collect();
                            (hive, targets)
                        },
                        |(hive, targets)| {
                            for &slot in targets.iter() {
                                // Each pointer identifies a distinct live slot.
                                unsafe { hive.erase_raw(slot) };
                            }
                        },
                        BatchSize::PerIteration,
                    );
                });
            }
        }
    }
    for capacity in [4, 240, 4_096] {
        let count = (65_536 / usize::from(capacity)) * usize::from(capacity);
        bench_erasure_shapes(&mut group, capacity, count, "plain", |i| i, |i| *i);
        bench_erasure_shapes(&mut group, capacity, count, "drop", ErasureValue, |item| {
            item.0
        });
    }
    group.finish();
}

fn bench_erase_reinsert(c: &mut Criterion) {
    let mut group = c.benchmark_group("erase_reinsert_every_10th");
    group.bench_function(BenchmarkId::new("Hive erase+insert", INSERT_PATH_N), |b| {
        b.iter(|| {
            let mut h = Hive::with_capacity(INSERT_PATH_N);
            let ptrs: Vec<*const u64> =
                (0..INSERT_PATH_N as u64).map(|i| h.insert_raw(i)).collect();

            for i in (0..INSERT_PATH_N).step_by(10) {
                unsafe {
                    h.erase_raw(ptrs[i]);
                }
            }
            for i in (0..INSERT_PATH_N).step_by(10) {
                h.insert(black_box(i as u64 + INSERT_PATH_N as u64));
            }
            black_box(h);
        });
    });
    group.bench_function(BenchmarkId::new("Vec remove+push", INSERT_PATH_N), |b| {
        b.iter(|| {
            let mut v: Vec<u64> = (0..INSERT_PATH_N as u64).collect();
            for i in (0..INSERT_PATH_N).step_by(10).rev() {
                v.remove(i);
            }
            for i in (0..INSERT_PATH_N).step_by(10) {
                v.push(black_box(i as u64 + INSERT_PATH_N as u64));
            }
            black_box(v);
        });
    });
    group.bench_function(
        BenchmarkId::new("LinkedList filter+append", INSERT_PATH_N),
        |b| {
            b.iter(|| {
                let mut l: LinkedList<u64> = (0..INSERT_PATH_N as u64)
                    .enumerate()
                    .filter(|(i, _)| i % 10 != 0)
                    .map(|(_, v)| v)
                    .collect();
                for i in (0..INSERT_PATH_N).step_by(10) {
                    l.push_back(black_box(i as u64 + INSERT_PATH_N as u64));
                }
                black_box(l);
            });
        },
    );
    group.finish();
}

fn bench_mixed_stable_reference(c: &mut Criterion) {
    let mut group = c.benchmark_group("mixed_stable_reference");
    group.bench_function(BenchmarkId::new("Hive", MIXED_N), |b| {
        b.iter(|| {
            let mut h = Hive::with_capacity(MIXED_N);
            let ptrs: Vec<*const usize> = (0..MIXED_N).map(|i| h.insert_raw(i)).collect();

            for (i, &p) in ptrs.iter().enumerate().take(MIXED_N / 2) {
                unsafe {
                    h.erase_raw(p);
                }
                h.insert(black_box(i + 10_000));
            }
            black_box(h);
        });
    });
    group.bench_function(BenchmarkId::new("Vec", MIXED_N), |b| {
        b.iter(|| {
            let mut v: Vec<usize> = (0..MIXED_N).collect();
            for i in (0..MIXED_N / 2).rev() {
                v.remove(i);
                v.push(black_box(i + 10_000));
            }
            black_box(v);
        });
    });
    group.finish();
}

fn bench_group_layout(c: &mut Criterion) {
    use criterion::BatchSize;

    // Fixed limits keep group boundaries identical even if header sizes change.
    const N: usize = 65_536 + 127;
    let limits = BlockCapacityLimits::new(4096, 4096);
    let mut group = c.benchmark_group("hive_group_layout");
    for layout in ["dense", "fragmented"] {
        let mut hive = Hive::try_new(limits).unwrap();
        let slots: Vec<_> = (0..N as u32).map(|x| hive.insert_raw(x)).collect();
        if layout == "fragmented" {
            for &slot in slots.iter().step_by(16) {
                // SAFETY: These distinct live slots have no outstanding borrows.
                unsafe { hive.erase_raw(slot) };
            }
        }
        group.bench_function(BenchmarkId::new("forward", layout), |b| {
            b.iter(|| {
                let mut sum = 0u64;
                for &x in black_box(&hive) {
                    sum += u64::from(x);
                }
                sum
            });
        });
        group.bench_function(BenchmarkId::new("reverse", layout), |b| {
            b.iter(|| {
                let mut sum = 0u64;
                for &x in black_box(&hive).iter().rev() {
                    sum += u64::from(x);
                }
                sum
            });
        });
        group.bench_function(BenchmarkId::new("clone", layout), |b| {
            b.iter_with_large_drop(|| black_box(&hive).clone());
        });
    }
    for recycled in [false, true] {
        let name = if recycled {
            "recycled_u8"
        } else {
            "reserved_u8"
        };
        group.bench_function(name, |b| {
            b.iter_batched_ref(
                || {
                    let mut h = Hive::with_capacity(N);
                    if recycled {
                        h.extend((0..N).map(|i| i as u8));
                        h.clear();
                    }
                    h
                },
                |h| {
                    for i in 0..N {
                        h.insert(i as u8);
                    }
                    black_box(&*h);
                },
                BatchSize::LargeInput,
            );
        });
    }
    group.bench_function("reuse_single_u32", |b| {
        b.iter_batched_ref(
            || {
                let mut h = Hive::try_new(limits).unwrap();
                let slots: Vec<_> = (0..N as u32).map(|i| h.insert_raw(i)).collect();
                for &slot in slots.iter().step_by(2) {
                    // SAFETY: Each pointer is erased exactly once.
                    unsafe { h.erase_raw(slot) };
                }
                h
            },
            |h| {
                for i in 0..N.div_ceil(2) {
                    h.insert(i as u32);
                }
                black_box(&*h);
            },
            BatchSize::LargeInput,
        );
    });
    group.finish();
}

fn bench_hive_sort(c: &mut Criterion) {
    use criterion::BatchSize;

    // Use identical input for every sample and exclude construction and drop.
    let mut state = 42u32;
    let random: Vec<_> = (0..MIXED_N)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        })
        .collect();

    let mut group = c.benchmark_group("hive_sort");
    group.bench_function("random_u32", |b| {
        b.iter_batched_ref(
            || random.iter().copied().collect::<Hive<_>>(),
            |h| black_box(h).sort(),
            BatchSize::LargeInput,
        );
    });
    group.bench_function("sorted_u32", |b| {
        b.iter_batched_ref(
            || (0..MIXED_N as u32).collect::<Hive<_>>(),
            |h| black_box(h).sort(),
            BatchSize::LargeInput,
        );
    });
    group.bench_function("fragmented_u32", |b| {
        b.iter_batched_ref(
            || {
                let mut h = Hive::with_capacity(MIXED_N);
                let slots: Vec<_> = random.iter().map(|&x| h.insert_raw(x)).collect();
                for &slot in slots.iter().step_by(4) {
                    // Each slot is live and erased only once.
                    unsafe { h.erase_raw(slot) };
                }
                h
            },
            |h| black_box(h).sort(),
            BatchSize::LargeInput,
        );
    });
    group.bench_function("random_u8", |b| {
        b.iter_batched_ref(
            || random.iter().map(|&x| x as u8).collect::<Hive<_>>(),
            |h| black_box(h).sort(),
            BatchSize::LargeInput,
        );
    });
    group.bench_function("random_16_bytes", |b| {
        b.iter_batched_ref(
            || random.iter().map(|&x| [x; 4]).collect::<Hive<_>>(),
            |h| black_box(h).sort_by(|a, b| a[0].cmp(&b[0])),
            BatchSize::LargeInput,
        );
    });
    group.bench_function("random_64_bytes", |b| {
        b.iter_batched_ref(
            || random.iter().map(|&x| [x; 16]).collect::<Hive<_>>(),
            |h| black_box(h).sort_by(|a, b| a[0].cmp(&b[0])),
            BatchSize::LargeInput,
        );
    });
    group.finish();
}

fn bench_element_access(c: &mut Criterion) {
    const N: usize = 4096;
    let mut group = c.benchmark_group("element_access");
    group.throughput(Throughput::Elements(N as u64));

    // Setup and destruction are outside the timer. Keep each returned value
    // observable, including handles that the benchmark immediately discards.
    for (mode, capacity) in [("grow", 0), ("reserved", N)] {
        let hive = || Hive::with_capacity(capacity);
        let pinned = || PinnedHive::with_capacity(capacity);
        group.bench_function(format!("{mode}/insert_raw"), |b| {
            b.iter_batched_ref(
                hive,
                |h| {
                    for i in 0..N {
                        black_box(h.insert_raw(i));
                    }
                },
                BatchSize::PerIteration,
            );
        });
        group.bench_function(format!("{mode}/insert_ref"), |b| {
            b.iter_batched_ref(
                hive,
                |h| {
                    for i in 0..N {
                        black_box(h.insert(i));
                    }
                },
                BatchSize::PerIteration,
            );
        });
        group.bench_function(format!("{mode}/insert_handle"), |b| {
            b.iter_batched_ref(
                hive,
                |h| {
                    let mut view = h.stable_access();
                    for i in 0..N {
                        black_box(view.insert(i));
                    }
                },
                BatchSize::PerIteration,
            );
        });
        group.bench_function(format!("{mode}/insert_pin"), |b| {
            b.iter_batched_ref(
                pinned,
                |h| {
                    for i in 0..N {
                        black_box(h.insert(i));
                    }
                },
                BatchSize::PerIteration,
            );
        });
        group.bench_function(format!("{mode}/insert_pin_handle"), |b| {
            b.iter_batched_ref(
                pinned,
                |h| {
                    let mut view = h.pinned_access();
                    for i in 0..N {
                        black_box(view.insert(i));
                    }
                },
                BatchSize::PerIteration,
            );
        });
    }

    let mut h = Hive::with_capacity(N);
    let mut view = h.stable_access();
    let handles: Vec<_> = (0..N).map(|i| view.insert(i)).collect();
    let mut pinned = PinnedHive::with_capacity(N);
    let mut pins = pinned.pinned_access();
    let pinned_handles: Vec<_> = (0..N).map(|i| pins.insert(i)).collect();
    {
        let ptrs: Vec<_> = handles.iter().map(|v| v.as_ptr()).collect();
        group.bench_function("read_raw", |b| {
            // SAFETY: The handles stay live and are only read.
            b.iter(|| {
                black_box(&ptrs)
                    .iter()
                    .map(|&p| unsafe { *p })
                    .sum::<usize>()
            })
        });
        group.bench_function("read_handle", |b| {
            b.iter(|| black_box(&handles).iter().map(|v| **v).sum::<usize>())
        });
    }
    let ptrs: Vec<_> = pinned_handles
        .iter()
        .map(|v| std::ptr::from_ref(&**v))
        .collect();
    group.bench_function("read_pin_raw", |b| {
        // SAFETY: The pinned handles stay live and are only read.
        b.iter(|| {
            black_box(&ptrs)
                .iter()
                .map(|&p| unsafe { *p })
                .sum::<usize>()
        })
    });
    group.bench_function("read_pin_handle", |b| {
        b.iter(|| {
            black_box(&pinned_handles)
                .iter()
                .map(|v| **v)
                .sum::<usize>()
        })
    });

    // A handle borrows the hive. Keep its input vector in the same iteration
    // and retain ownership of the backing allocation until after elapsed().
    group.bench_function("erase_raw", |b| {
        let mut h = Hive::with_capacity(N);
        b.iter_custom(|iters| {
            let mut elapsed = Duration::ZERO;
            for _ in 0..iters {
                let mut input = (0..N)
                    .map(|i| h.insert_raw(i))
                    .collect::<Vec<_>>()
                    .into_iter();
                let start = std::time::Instant::now();
                for ptr in black_box(&mut input) {
                    // SAFETY: Each fresh slot is erased once.
                    unsafe { h.erase_raw(ptr) };
                }
                elapsed += start.elapsed();
                drop(input);
                assert!(h.is_empty());
            }
            elapsed
        });
    });

    macro_rules! erase_handles {
        ($name:literal, $owner:ident, $access:ident, $check:expr) => {
            group.bench_function($name, |b| {
                let mut h = $owner::with_capacity(N);
                b.iter_custom(|iters| {
                    let mut elapsed = Duration::ZERO;
                    for _ in 0..iters {
                        let mut view = h.$access();
                        let mut input = (0..N)
                            .map(|i| view.insert(i))
                            .collect::<Vec<_>>()
                            .into_iter();
                        let start = std::time::Instant::now();
                        for handle in black_box(&mut input) {
                            let result = view.erase(handle);
                            if $check {
                                assert!(result.is_ok());
                            } else {
                                result.unwrap();
                            }
                        }
                        elapsed += start.elapsed();
                        drop(input);
                        assert!(view.is_empty());
                    }
                    elapsed
                });
            });
        };
    }
    erase_handles!("erase_handle", Hive, stable_access, false);
    erase_handles!("erase_handle_checked", Hive, stable_access, true);
    erase_handles!("erase_pin_handle", PinnedHive, pinned_access, false);
    erase_handles!("erase_pin_handle_checked", PinnedHive, pinned_access, true);
    group.finish();
}

fn bench_pointer_access(c: &mut Criterion) {
    let mut hive = Hive::with_capacity(LARGE_N);
    let ptrs: Vec<*const u64> = (0..LARGE_N as u64).map(|i| hive.insert_raw(i)).collect();
    let vec: Vec<u64> = (0..LARGE_N as u64).collect();

    let mut group = c.benchmark_group("stable_pointer_access");
    group.bench_function(BenchmarkId::new("Hive raw pointers", LARGE_N), |b| {
        b.iter(|| {
            let mut sum = 0u64;
            for &p in &ptrs {
                sum = sum.wrapping_add(unsafe { *p });
            }
            black_box(sum);
        });
    });
    group.bench_function(BenchmarkId::new("Vec references by index", LARGE_N), |b| {
        b.iter(|| {
            let mut sum = 0u64;
            for value in &vec {
                sum = sum.wrapping_add(*value);
            }
            black_box(sum);
        });
    });
    group.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default().sample_size(20).measurement_time(Duration::from_secs(10));
    targets = bench_append,
        bench_bulk_insertion,
        bench_hive_insertion_paths,
        bench_hive_huge_insertion_paths,
        bench_iteration,
        bench_clear,
        bench_clear_skipfield_scan,
        bench_hive_drop,
        bench_hive_for_each,
        bench_hive_folds,
        bench_hive_sort,
        bench_erase_reinsert,
        bench_hive_erasure_scaling,
        bench_iterator_jumps,
        bench_mixed_stable_reference,
        bench_element_access,
        bench_pointer_access,
        bench_group_layout
}
criterion_main!(benches);

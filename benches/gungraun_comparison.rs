#[cfg(target_os = "linux")]
use gungraun::prelude::*;
#[cfg(target_os = "linux")]
use hive::Hive;
#[cfg(target_os = "linux")]
use hive_benches::{Batch, Case, Completed, Pattern, Payload, Phase};
#[cfg(all(target_os = "linux", feature = "pin-init"))]
use std::convert::Infallible;
#[cfg(target_os = "linux")]
use std::hint::black_box;

#[cfg(target_os = "linux")]
mod common;
#[cfg(target_os = "linux")]
use common::*;

#[cfg(target_os = "linux")]
fn verify(output: Completed) {
    output.verify();
}

#[cfg(target_os = "linux")]
#[library_benchmark(setup = Case::prepare, teardown = verify)]
#[bench::reverse_64(Case::Reverse(64))]
#[bench::reverse_128(Case::Reverse(128))]
#[bench::reverse_256(Case::Reverse(256))]
#[bench::reverse_512(Case::Reverse(512))]
#[bench::forward_512(Case::Forward)]
#[bench::retain_half(Case::Retain)]
#[bench::read(Case::Read)]
#[bench::erase_insert(Case::EraseInsert)]
#[bench::mixed(Case::Mixed)]
#[bench::particles_periodic(Case::Particles(Pattern::Periodic))]
#[bench::particles_random(Case::Particles(Pattern::Random))]
#[bench::particles_clustered(Case::Particles(Pattern::Clustered))]
#[bench::clear_plain(Case::Reuse(Phase::Clear, Payload::Plain))]
#[bench::clear_cheap(Case::Reuse(Phase::Clear, Payload::Cheap))]
#[bench::clear_owned(Case::Reuse(Phase::Clear, Payload::Owned))]
#[bench::traverse_plain(Case::Reuse(Phase::Traverse, Payload::Plain))]
#[bench::traverse_cheap(Case::Reuse(Phase::Traverse, Payload::Cheap))]
#[bench::traverse_owned(Case::Reuse(Phase::Traverse, Payload::Owned))]
#[bench::cycle_plain(Case::Reuse(Phase::Cycle, Payload::Plain))]
#[bench::cycle_cheap(Case::Reuse(Phase::Cycle, Payload::Cheap))]
#[bench::cycle_owned(Case::Reuse(Phase::Cycle, Payload::Owned))]
fn isolated(batch: Batch) -> Completed {
    batch.run()
}

#[cfg(target_os = "linux")]
library_benchmark_group!(
    name = operations,
    config = LibraryBenchmarkConfig::default().tool(gungraun::Callgrind::with_args([
        "branch-sim=yes",
        "cache-sim=yes"
    ])),
    benchmarks = [isolated]
);

#[cfg(target_os = "linux")]
#[library_benchmark]
fn hive_insert() -> Hive<NonTrivialElement> {
    let mut h = Hive::with_capacity(INSERT_PATH_N);
    for i in 0..INSERT_PATH_N {
        h.insert(black_box(NonTrivialElement::new(i)));
    }
    black_box(h)
}

#[cfg(target_os = "linux")]
#[library_benchmark]
fn hive_emplace() -> Hive<NonTrivialElement> {
    let mut h = Hive::with_capacity(INSERT_PATH_N);
    for i in 0..INSERT_PATH_N {
        h.emplace_raw(|| black_box(NonTrivialElement::new(i)));
    }
    black_box(h)
}

#[cfg(all(target_os = "linux", feature = "pin-init"))]
#[library_benchmark]
fn hive_insert_pin_init() -> Hive<NonTrivialElement> {
    let mut h = Hive::with_capacity(INSERT_PATH_N);
    for i in 0..INSERT_PATH_N {
        h.insert_pin_init_raw::<_, Infallible>(black_box(NonTrivialElement::new(i)))
            .unwrap();
    }
    black_box(h)
}

#[cfg(all(target_os = "linux", feature = "pin-init"))]
#[library_benchmark]
fn hive_insert_pin_init_fields() -> Hive<NonTrivialElement> {
    let mut h = Hive::with_capacity(INSERT_PATH_N);
    for i in 0..INSERT_PATH_N {
        h.insert_pin_init(non_trivial_pin_init(black_box(i)))
            .unwrap();
    }
    black_box(h)
}

#[cfg(target_os = "linux")]
#[library_benchmark]
fn hive_insert_with() -> Hive<NonTrivialElement> {
    let mut h = Hive::with_capacity(INSERT_PATH_N);
    for i in 0..INSERT_PATH_N {
        h.insert_with(|value: &mut NonTrivialElement| {
            value.reset(black_box(i));
        });
    }
    black_box(h)
}

#[cfg(target_os = "linux")]
#[library_benchmark]
fn hive_insert_with_reuse_erased() -> Hive<NonTrivialElement> {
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

    black_box(&ptrs);
    black_box(h)
}

#[cfg(target_os = "linux")]
#[library_benchmark]
fn hive_insert_huge() -> Hive<HugeElement> {
    let mut h = Hive::with_capacity(MIXED_N);
    for i in 0..MIXED_N {
        let element = HugeElement::new(i);
        h.insert(black_box(element));
    }
    black_box(h)
}

#[cfg(all(target_os = "linux", feature = "pin-init"))]
#[library_benchmark]
fn hive_insert_pin_init_huge() -> Hive<HugeElement> {
    let mut h = Hive::with_capacity(MIXED_N);
    for i in 0..MIXED_N {
        h.insert_pin_init_raw::<_, Infallible>(huge_pin_init(black_box(i)))
            .unwrap();
    }
    black_box(h)
}

#[cfg(target_os = "linux")]
#[library_benchmark]
fn hive_erase_insert() -> Hive<u64> {
    let mut h = Hive::with_capacity(INSERT_PATH_N);
    let ptrs: Vec<*const u64> = (0..INSERT_PATH_N as u64).map(|i| h.insert_raw(i)).collect();

    for i in (0..INSERT_PATH_N).step_by(10) {
        unsafe {
            h.erase_raw(ptrs[i]);
        }
    }
    for i in (0..INSERT_PATH_N).step_by(10) {
        h.insert(black_box(i as u64 + INSERT_PATH_N as u64));
    }

    black_box(h)
}

#[cfg(target_os = "linux")]
#[library_benchmark]
fn hive_mixed_stable_reference() -> Hive<usize> {
    let mut h = Hive::with_capacity(MIXED_N);
    let ptrs: Vec<*const usize> = (0..MIXED_N).map(|i| h.insert_raw(i)).collect();

    for (i, &p) in ptrs.iter().enumerate().take(MIXED_N / 2) {
        unsafe {
            h.erase_raw(p);
        }
        h.insert(black_box(i + 10_000));
    }

    black_box(h)
}

#[cfg(target_os = "linux")]
#[library_benchmark]
fn hive_raw_pointer_access() -> u64 {
    let mut hive = Hive::with_capacity(LARGE_N);
    let ptrs: Vec<*const u64> = (0..LARGE_N as u64).map(|i| hive.insert_raw(i)).collect();

    let mut sum = 0u64;
    for &p in &ptrs {
        sum = sum.wrapping_add(unsafe { *p });
    }

    black_box(&hive);
    black_box(sum)
}

#[cfg(target_os = "linux")]
#[library_benchmark]
fn hive_splice_into_empty() -> Hive<u64> {
    let mut dest = Hive::new();
    let mut source = Hive::with_capacity(INSERT_PATH_N);
    for i in 0..INSERT_PATH_N as u64 {
        source.insert(black_box(i));
    }

    dest.splice(&mut source).unwrap();

    black_box(&source);
    black_box(dest)
}

#[cfg(target_os = "linux")]
#[library_benchmark]
fn hive_splice_append() -> Hive<u64> {
    let mut dest = Hive::with_capacity(INSERT_PATH_N);
    let mut source = Hive::with_capacity(INSERT_PATH_N);
    for i in 0..INSERT_PATH_N as u64 {
        dest.insert(black_box(i));
        source.insert(black_box(i + INSERT_PATH_N as u64));
    }

    dest.splice(&mut source).unwrap();

    black_box(&source);
    black_box(dest)
}

#[cfg(target_os = "linux")]
#[library_benchmark]
fn hive_splice_append_with_gaps() -> Hive<u64> {
    let mut dest = Hive::with_capacity(INSERT_PATH_N);
    let mut source = Hive::with_capacity(INSERT_PATH_N);
    let ptrs: Vec<*const u64> = (0..INSERT_PATH_N as u64)
        .map(|i| dest.insert_raw(black_box(i)))
        .collect();

    for &ptr in ptrs.iter().step_by(8) {
        unsafe {
            dest.erase_raw(ptr);
        }
    }
    for i in 0..INSERT_PATH_N as u64 {
        source.insert(black_box(i + INSERT_PATH_N as u64));
    }

    dest.splice(&mut source).unwrap();

    black_box(&ptrs);
    black_box(&source);
    black_box(dest)
}

#[cfg(all(target_os = "linux", feature = "pin-init"))]
library_benchmark_group!(
    name = hive_end_to_end,
    benchmarks = [
        hive_insert,
        hive_emplace,
        hive_insert_pin_init,
        hive_insert_pin_init_fields,
        hive_insert_with,
        hive_insert_with_reuse_erased,
        hive_erase_insert,
        hive_mixed_stable_reference,
        hive_raw_pointer_access,
        hive_splice_into_empty,
        hive_splice_append,
        hive_splice_append_with_gaps,
        hive_insert_huge,
        hive_insert_pin_init_huge,
    ]
);

#[cfg(all(target_os = "linux", not(feature = "pin-init")))]
library_benchmark_group!(
    name = hive_end_to_end,
    benchmarks = [
        hive_insert,
        hive_emplace,
        hive_insert_with,
        hive_insert_with_reuse_erased,
        hive_erase_insert,
        hive_mixed_stable_reference,
        hive_raw_pointer_access,
        hive_splice_into_empty,
        hive_splice_append,
        hive_splice_append_with_gaps,
        hive_insert_huge,
    ]
);

#[cfg(target_os = "linux")]
gungraun::main!(library_benchmark_groups = operations, hive_end_to_end);

#[cfg(not(target_os = "linux"))]
fn main() {}

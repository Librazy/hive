//! Shared one-shot batches. Only `Batch::run` belongs inside a measurement.
// The gate is unused when feature unification leaves Hive on the polyfill.
#![cfg_attr(hive_allocator_gate, allow(unused_features), feature(allocator_api))]

use hive::allocator::{Allocator, Global};
use hive::{BlockCapacityLimits, Hive};
use std::hint::black_box;

mod application;
pub mod blocks;
pub mod layout;
#[cfg(feature = "std")]
pub mod pools;
pub mod study;
use application::{Cycle, Dropped, Owned, Particles, FRAMES, PARTICLES};
pub use application::{Pattern, Payload, Phase};

// Only the standalone allocation probe tags element-owned storage.
pub trait Storage: Allocator + Clone {
    // Pinned access uses Global even in the probe. Tag insertions and
    // erasures, keeping allocation of the handle vectors outside the tag.
    fn global_hive<T>(f: impl FnOnce() -> T) -> T {
        f()
    }
    fn payload<T>(f: impl FnOnce() -> T) -> T {
        f()
    }
}
impl Storage for Global {}

pub const SEED: u64 = 0x52_0067;

pub fn perf_control() -> impl FnMut(&[u8]) {
    use std::fs::File;
    use std::io::{BufRead, BufReader, Write};
    let mut args = std::env::args().skip(3);
    let mut control = File::options()
        .write(true)
        .open(args.next().unwrap())
        .unwrap();
    let mut ack = BufReader::new(File::open(args.next().unwrap()).unwrap());
    let mut line = String::with_capacity(16);
    move |command| {
        control.write_all(command).unwrap();
        line.clear();
        ack.read_line(&mut line).unwrap();
        // perf can write "ack\n\0". The NUL remains for the next read_line.
        assert_eq!(line.trim_start_matches('\0').trim(), "ack");
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Case {
    Reverse(usize),
    Forward,
    Retain,
    Read,
    EraseInsert,
    Mixed,
    Particles(Pattern),
    Reuse(Phase, Payload),
}

pub const CASES: [Case; 21] = [
    Case::Reverse(64),
    Case::Reverse(128),
    Case::Reverse(256),
    Case::Reverse(512),
    Case::Forward,
    Case::Retain,
    Case::Read,
    Case::EraseInsert,
    Case::Mixed,
    Case::Particles(Pattern::Periodic),
    Case::Particles(Pattern::Random),
    Case::Particles(Pattern::Clustered),
    Case::Reuse(Phase::Clear, Payload::Plain),
    Case::Reuse(Phase::Clear, Payload::Cheap),
    Case::Reuse(Phase::Clear, Payload::Owned),
    Case::Reuse(Phase::Traverse, Payload::Plain),
    Case::Reuse(Phase::Traverse, Payload::Cheap),
    Case::Reuse(Phase::Traverse, Payload::Owned),
    Case::Reuse(Phase::Cycle, Payload::Plain),
    Case::Reuse(Phase::Cycle, Payload::Cheap),
    Case::Reuse(Phase::Cycle, Payload::Owned),
];

fn value(i: usize) -> u64 {
    (i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ SEED
}

impl Case {
    pub fn name(self) -> String {
        match self {
            Self::Reverse(groups) => format!("reverse_{groups}"),
            Self::Forward => "forward_512".into(),
            Self::Retain => "retain_half".into(),
            Self::Read => "read".into(),
            Self::EraseInsert => "erase_insert".into(),
            Self::Mixed => "mixed".into(),
            Self::Particles(pattern) => format!("particles_{pattern:?}").to_lowercase(),
            Self::Reuse(phase, payload) => format!("{phase:?}_{payload:?}").to_lowercase(),
        }
    }

    pub fn slots(self) -> u16 {
        match self {
            Self::Reverse(_) | Self::Forward => 4,
            _ => 256,
        }
    }

    pub fn items(self) -> usize {
        match self {
            Self::Reverse(groups) => groups * 4,
            Self::Forward => 512 * 4,
            Self::Particles(_) => PARTICLES,
            Self::Reuse(..) => 2048,
            _ => 8192,
        }
    }

    // Application units are complete frames or cycles. Isolated cases
    // count visits, reads, erasures or erase/reinsert pairs.
    pub fn operations(self) -> usize {
        match self {
            Self::EraseInsert => self.items().div_ceil(10),
            Self::Mixed => self.items() / 2,
            Self::Particles(_) => FRAMES,
            Self::Reuse(Phase::Cycle, _) => 1,
            _ => self.items(),
        }
    }

    pub fn prepare(self) -> Batch {
        self.prepare_in(Global)
    }

    pub fn prepare_in<A: Storage>(self, alloc: A) -> Batch<A> {
        let limits = BlockCapacityLimits::new(self.slots(), self.slots());
        let state = match self {
            Self::Particles(pattern) => State::Particles(Particles::new(pattern, limits, alloc)),
            Self::Reuse(phase, payload) => match payload {
                Payload::Plain => State::Plain(Cycle::new(phase, self.items(), limits, alloc)),
                Payload::Cheap => State::Cheap(Cycle::new(phase, self.items(), limits, alloc)),
                Payload::Owned => State::Owned(Cycle::new(phase, self.items(), limits, alloc)),
            },
            _ => State::Basic(self.basic(limits, alloc)),
        };
        Batch(Box::new(state))
    }

    fn basic<A: Storage>(self, limits: BlockCapacityLimits, alloc: A) -> Input<A> {
        let mut hive = Hive::try_new_in(alloc, limits).unwrap();
        let mut pointers = Vec::with_capacity(self.items());
        for i in 0..self.items() {
            pointers.push(hive.insert_raw(value(i)));
        }
        if matches!(self, Self::Reverse(_)) {
            pointers.reverse();
        }
        assert_eq!(hive.capacity(), self.items());
        Input {
            case: self,
            hive,
            pointers,
            sum: 0,
        }
    }
}

// Move a single pointer through the profiler's setup and teardown hooks.
// Keep ownership private so a stale input list can never be replayed.
struct Input<A: Allocator + Clone> {
    case: Case,
    hive: Hive<u64, A>,
    pointers: Vec<*const u64>,
    sum: u64,
}

enum State<A: Storage> {
    Basic(Input<A>),
    Particles(Particles<A>),
    Plain(Cycle<u64, A>),
    Cheap(Cycle<Dropped, A>),
    Owned(Cycle<Owned<A>, A>),
}

pub struct Batch<A: Storage = Global>(Box<State<A>>);
pub struct Completed<A: Storage = Global>(Box<State<A>>);

impl<A: Storage> Batch<A> {
    #[cfg_attr(hive_bench_noinline, inline(never))]
    pub fn run(self) -> Completed<A> {
        let mut input = black_box(self.0);
        match &mut *input {
            State::Basic(x) => x.run(),
            State::Particles(x) => x.run(),
            State::Plain(x) => x.run(),
            State::Cheap(x) => x.run(),
            State::Owned(x) => x.run(),
        }
        Completed(black_box(input))
    }
}

impl<A: Storage> Completed<A> {
    pub fn verify(&self) -> (usize, usize) {
        match &*self.0 {
            State::Basic(x) => x.verify(),
            State::Particles(x) => x.verify(),
            State::Plain(x) => x.verify(),
            State::Cheap(x) => x.verify(),
            State::Owned(x) => x.verify(),
        }
    }
}

impl<A: Storage> Input<A> {
    fn run(&mut self) {
        let Input {
            hive,
            pointers,
            case,
            sum,
        } = self;
        // SAFETY: Each pointer refers to a distinct live element of this
        // hive. Erased slots are never read or erased a second time.
        match case {
            Case::Reverse(_) | Case::Forward => {
                for &p in pointers.iter() {
                    unsafe { hive.erase_raw(p) };
                }
            }
            Case::Retain => hive.retain(|x| x & 1 == 0),
            Case::Read => {
                *sum = pointers
                    .iter()
                    .map(|&p| unsafe { *p })
                    .fold(0, u64::wrapping_add);
            }
            Case::EraseInsert => {
                for &p in pointers.iter().step_by(10) {
                    unsafe { hive.erase_raw(p) };
                }
                for i in (0..pointers.len()).step_by(10) {
                    hive.insert(value(pointers.len() + i));
                }
            }
            Case::Mixed => {
                for (i, &p) in pointers.iter().take(pointers.len() / 2).enumerate() {
                    unsafe { hive.erase_raw(p) };
                    hive.insert(value(pointers.len() + i));
                }
            }
            Case::Reuse(..) | Case::Particles(_) => unreachable!(),
        }
    }

    fn verify(&self) -> (usize, usize) {
        let Input {
            case, hive, sum, ..
        } = self;
        let n = case.items();
        match case {
            Case::Reverse(_) | Case::Forward => assert!(hive.is_empty()),
            Case::Read => {
                assert_eq!(*sum, (0..n).map(value).fold(0, u64::wrapping_add));
                assert_eq!(hive.len(), n);
            }
            Case::Retain => assert!(hive
                .iter()
                .copied()
                .eq((0..n).map(value).filter(|x| x & 1 == 0))),
            Case::Mixed | Case::EraseInsert => {
                // Hole reuse can change iteration order.
                let mut actual: Vec<_> = hive.iter().copied().collect();
                let mut expected: Vec<_> = (0..n)
                    .map(|i| {
                        let replaced = if *case == Case::Mixed {
                            i < n / 2
                        } else {
                            i % 10 == 0
                        };
                        value(if replaced { n + i } else { i })
                    })
                    .collect();
                actual.sort_unstable();
                expected.sort_unstable();
                assert_eq!(actual, expected);
            }
            Case::Reuse(..) | Case::Particles(_) => unreachable!(),
        }
        (hive.len(), hive.capacity())
    }
}

#[test]
fn operation_counts_and_results() {
    for case in CASES {
        let units = match case {
            Case::Particles(_) => 16,
            Case::Reuse(Phase::Cycle, _) => 1,
            Case::EraseInsert => 820,
            Case::Mixed => 4096,
            _ => case.items(),
        };
        assert_eq!(case.operations(), units, "{case:?}");
        let (live, capacity) = case.prepare().run().verify();
        assert_eq!(capacity, case.items());
        assert_eq!(
            live,
            match case {
                Case::Reverse(_) | Case::Forward | Case::Reuse(Phase::Clear, _) => 0,
                Case::Retain => case.items() / 2,
                _ => case.items(),
            }
        );
    }
}

//! Shared one-shot batches. Only `Batch::run` belongs inside a measurement.
// The gate is unused when feature unification leaves Hive on the polyfill.
#![cfg_attr(hive_allocator_gate, allow(unused_features), feature(allocator_api))]

use hive::allocator::{Allocator, Global};
use hive::{BlockCapacityLimits, Hive};
use std::hint::black_box;

pub const SEED: u64 = 0x52_0067;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Case {
    Reverse(usize),
    Forward,
    Retain,
    Read,
    EraseInsert,
    Mixed,
}

pub const CASES: [Case; 9] = [
    Case::Reverse(64),
    Case::Reverse(128),
    Case::Reverse(256),
    Case::Reverse(512),
    Case::Forward,
    Case::Retain,
    Case::Read,
    Case::EraseInsert,
    Case::Mixed,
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
            _ => 8192,
        }
    }

    // One operation is a visit, read, erase, or erase/reinsert pair.
    pub fn operations(self) -> usize {
        match self {
            Self::EraseInsert => self.items().div_ceil(10),
            Self::Mixed => self.items() / 2,
            _ => self.items(),
        }
    }

    pub fn prepare(self) -> Batch {
        self.prepare_in(Global)
    }

    pub fn prepare_in<A: Allocator + Clone>(self, alloc: A) -> Batch<A> {
        let limits = BlockCapacityLimits::new(self.slots(), self.slots());
        let mut hive = Hive::try_new_in(alloc, limits).unwrap();
        let mut pointers = Vec::with_capacity(self.items());
        for i in 0..self.items() {
            pointers.push(hive.insert_raw(value(i)));
        }
        if matches!(self, Self::Reverse(_)) {
            pointers.reverse();
        }
        assert_eq!(hive.capacity(), self.items());
        Batch(Box::new(Input {
            case: self,
            hive,
            pointers,
            sum: 0,
        }))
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

pub struct Batch<A: Allocator + Clone = Global>(Box<Input<A>>);
pub struct Completed<A: Allocator + Clone = Global>(Box<Input<A>>);

impl<A: Allocator + Clone> Batch<A> {
    pub fn run(self) -> Completed<A> {
        let mut input = black_box(self.0);
        let Input {
            hive,
            pointers,
            case,
            sum,
        } = &mut *input;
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
        }
        Completed(black_box(input))
    }
}

impl<A: Allocator + Clone> Completed<A> {
    /// Check the result outside the timer and return (live items, retained slots).
    pub fn verify(&self) -> (usize, usize) {
        let Input {
            case, hive, sum, ..
        } = &*self.0;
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
        }
        (hive.len(), hive.capacity())
    }
}

#[test]
fn operation_counts_and_results() {
    for case in CASES {
        let (live, capacity) = case.prepare().run().verify();
        assert_eq!(capacity, case.items());
        assert_eq!(
            live,
            match case {
                Case::Reverse(_) | Case::Forward => 0,
                Case::Retain => case.items() / 2,
                _ => case.items(),
            }
        );
    }
}

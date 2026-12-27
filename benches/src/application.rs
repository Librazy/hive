use super::{value, BlockCapacityLimits, Hive, Storage, SEED};
use std::{array, hint::black_box, marker::PhantomData, mem::ManuallyDrop};

pub const PARTICLES: usize = 1024;
pub const FRAMES: usize = 16;
const REMOVED: usize = PARTICLES / 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pattern {
    Periodic,
    Random,
    Clustered,
}

fn removals(pattern: Pattern) -> Vec<[usize; REMOVED]> {
    let mut seed = SEED;
    (0..FRAMES)
        .map(|frame| {
            let mut ids: [usize; PARTICLES] = array::from_fn(|i| i);
            array::from_fn(|i| match pattern {
                Pattern::Periodic => i * 8 + frame % 8,
                Pattern::Clustered => (frame * REMOVED + i) % PARTICLES,
                Pattern::Random => {
                    // Partial Fisher-Yates, independent of host word size.
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    let other = i + (seed % (PARTICLES - i) as u64) as usize;
                    ids.swap(i, other);
                    ids[i]
                }
            })
        })
        .collect()
}

pub struct Particles<A: Storage> {
    hive: Hive<u64, A>,
    frames: Vec<[usize; REMOVED]>,
    checksum: u64,
}

impl<A: Storage> Particles<A> {
    pub fn new(pattern: Pattern, limits: BlockCapacityLimits, alloc: A) -> Self {
        let mut hive = Hive::try_new_in(alloc, limits).unwrap();
        hive.reserve(PARTICLES);
        Self {
            hive,
            frames: removals(pattern),
            checksum: 0,
        }
    }

    pub fn run(&mut self) {
        let mut view = self.hive.stable_access();
        // Include issuing the handles once in the session. They borrow the
        // view's backing hive and survive all subsequent replacements.
        let mut handles: [_; PARTICLES] = array::from_fn(|i| Some(view.insert(value(i))));
        for (frame, ids) in self.frames.iter().enumerate() {
            for id in ids {
                view.erase(handles[*id].take().unwrap()).unwrap();
            }
            // Traverse the live set at exactly 7/8 occupancy.
            for item in handles.iter_mut().flatten() {
                **item = item.wrapping_add(1);
            }
            for id in ids {
                handles[*id] = Some(view.insert(value((frame + 1) * PARTICLES + id)));
            }
        }
        self.checksum = self.hive.iter().copied().fold(0, u64::wrapping_add);
    }

    pub fn verify(&self) -> (usize, usize) {
        // Independent model: advance every value, then overwrite the victims.
        let mut expected: Vec<_> = (0..PARTICLES).map(value).collect();
        for (frame, ids) in self.frames.iter().enumerate() {
            for item in &mut expected {
                *item = item.wrapping_add(1);
            }
            for id in ids {
                expected[*id] = value((frame + 1) * PARTICLES + id);
            }
        }
        let mut actual: Vec<_> = self.hive.iter().copied().collect();
        assert_eq!(
            self.checksum,
            expected.iter().copied().fold(0, u64::wrapping_add)
        );
        actual.sort_unstable();
        expected.sort_unstable();
        assert_eq!(actual, expected);
        (self.hive.len(), self.hive.capacity())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Clear,
    Traverse,
    Cycle,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Payload {
    Plain,
    Cheap,
    Owned,
}

pub trait Item {
    fn new(n: u64) -> Self;
    fn read(&self) -> u64;
}
impl Item for u64 {
    fn new(n: u64) -> Self {
        n
    }
    fn read(&self) -> u64 {
        *self
    }
}

pub struct Dropped(u64);
impl Item for Dropped {
    fn new(n: u64) -> Self {
        Self(n)
    }
    fn read(&self) -> u64 {
        self.0
    }
}
impl Drop for Dropped {
    fn drop(&mut self) {
        black_box(self.0);
    }
}

pub struct Owned<A: Storage>(ManuallyDrop<Box<u64>>, PhantomData<A>);
impl<A: Storage> Item for Owned<A> {
    fn new(n: u64) -> Self {
        Self(ManuallyDrop::new(A::payload(|| Box::new(n))), PhantomData)
    }
    fn read(&self) -> u64 {
        **self.0
    }
}
impl<A: Storage> Drop for Owned<A> {
    fn drop(&mut self) {
        // SAFETY: The private field is initialized in new and never moved
        // out. Only this destructor drops it, inside a one-shot callback.
        A::payload(|| unsafe { ManuallyDrop::drop(&mut self.0) });
    }
}

pub struct Cycle<T, A: Storage> {
    hive: Hive<T, A>,
    phase: Phase,
    n: usize,
    sum: u64,
}

impl<T: Item, A: Storage> Cycle<T, A> {
    pub fn new(phase: Phase, n: usize, limits: BlockCapacityLimits, alloc: A) -> Self {
        let mut hive = Hive::try_new_in(alloc, limits).unwrap();
        hive.reserve(n);
        let mut workload = Self {
            hive,
            phase,
            n,
            sum: 0,
        };
        if phase != Phase::Cycle {
            workload.fill(0);
        }
        workload
    }

    fn fill(&mut self, start: usize) {
        for i in start..start + self.n {
            self.hive.insert(T::new(value(i)));
        }
    }

    pub fn run(&mut self) {
        if self.phase == Phase::Cycle {
            self.fill(0);
        }
        if self.phase != Phase::Clear {
            self.sum = self.hive.iter().map(Item::read).fold(0, u64::wrapping_add);
        }
        if self.phase != Phase::Traverse {
            self.hive.clear();
        }
        if self.phase == Phase::Cycle {
            self.fill(self.n);
        }
    }

    pub fn verify(&self) -> (usize, usize) {
        if self.phase == Phase::Clear {
            assert!(self.hive.is_empty());
        } else {
            assert_eq!(self.sum, (0..self.n).map(value).fold(0, u64::wrapping_add));
            let start = if self.phase == Phase::Cycle {
                self.n
            } else {
                0
            };
            assert!(self
                .hive
                .iter()
                .map(Item::read)
                .eq((start..start + self.n).map(value)));
        }
        (self.hive.len(), self.hive.capacity())
    }
}

#[test]
fn matched_occupancy() {
    for pattern in [Pattern::Periodic, Pattern::Random, Pattern::Clustered] {
        let frames = removals(pattern);
        assert_eq!(frames, removals(pattern));
        assert_eq!(frames.len(), FRAMES);
        for mut frame in frames {
            frame.sort_unstable();
            assert!(frame.windows(2).all(|ids| ids[0] < ids[1]));
            assert!(frame[REMOVED - 1] < PARTICLES);
        }
    }
}

//! Fixed-input group management workloads for reshape and splice.
use super::{study::Window, BlockCapacityLimits, Global, Hive, Storage};
use std::hint::black_box;

const GROUPS: usize = 64;
const COMPATIBLE_SLOTS: u16 = 128;
const SLOTS: u16 = 8;

enum Op {
    Reshape { incompatible: usize, partial: bool },
    SpliceReshape,
    Splice { per_source: usize, reserved: usize },
}

pub struct Case {
    pub name: String,
    pub groups: usize,
    holes: bool,
    op: Op,
}

pub struct State {
    pub live: usize,
    pub capacity_before: usize,
    pub capacity_after: usize,
    pub retained: usize,
    pub incompatible: usize,
    pub live_incompatible: usize,
}

pub fn cases() -> Vec<Case> {
    let mut cases = Vec::new();
    for (label, incompatible) in [("all", 0), ("few", 2), ("many", 48)] {
        for (pattern, holes) in [("dense", false), ("holes", true)] {
            for (tail, partial) in [("full", false), ("partial", true)] {
                cases.push(Case {
                    name: format!("reshape_{label}_{pattern}_{tail}"),
                    groups: GROUPS,
                    holes,
                    op: Op::Reshape {
                        incompatible,
                        partial,
                    },
                });
            }
        }
    }
    for (pattern, holes) in [("dense", false), ("holes", true)] {
        cases.push(Case {
            name: format!("splice_reshape_{pattern}"),
            groups: GROUPS,
            holes,
            op: Op::SpliceReshape,
        });
    }
    for groups in [1024, 2048, 4096, 8192] {
        for (pattern, holes, per_source, reserved) in [
            ("dense", false, 1, 0),
            ("holes", true, 1, 0),
            ("holes", true, 1, 2),
            ("holes", true, 16, 0),
        ] {
            cases.push(Case {
                name: format!("splice_{pattern}_g{groups}_s{per_source}_r{reserved}"),
                groups,
                holes,
                op: Op::Splice {
                    per_source,
                    reserved,
                },
            });
        }
    }
    cases
}

impl Case {
    pub fn operations(&self) -> usize {
        match self.op {
            Op::Reshape { .. } | Op::SpliceReshape => 1,
            Op::Splice { per_source, .. } => self.groups / per_source,
        }
    }

    pub fn slots(&self) -> u16 {
        match self.op {
            Op::Reshape { .. } => 0, // Mixed group sizes.
            Op::SpliceReshape => COMPATIBLE_SLOTS,
            Op::Splice { .. } => SLOTS,
        }
    }

    pub fn run(&self, window: &mut impl Window) {
        self.run_in(Global, window);
    }

    pub fn run_in<A: Storage>(&self, alloc: A, window: &mut impl Window) -> State {
        match self.op {
            Op::Reshape {
                incompatible,
                partial,
            } => self.reshape(alloc, window, incompatible, partial),
            Op::SpliceReshape => self.splice_reshape(alloc, window),
            Op::Splice {
                per_source,
                reserved,
            } => self.splice(alloc, window, per_source, reserved),
        }
    }

    fn reshape<A: Storage>(
        &self,
        alloc: A,
        window: &mut impl Window,
        incompatible: usize,
        partial: bool,
    ) -> State {
        let mut hive = Hive::try_new_in(alloc.clone(), BlockCapacityLimits::new(64, 192)).unwrap();
        let limits = BlockCapacityLimits::new(96, 160);
        let keep = |v: &u64| !self.holes || v % 8 != 3;
        let mut live_incompatible = 0;
        let mut next = 0u64;
        for i in 0..self.groups {
            // Pair small and large groups to keep total capacity constant.
            let slots = if i < incompatible / 2 {
                64
            } else if i >= self.groups - incompatible / 2 {
                192
            } else {
                COMPATIBLE_SLOTS
            };
            let mut group =
                Hive::try_new_in(alloc.clone(), BlockCapacityLimits::new(slots, slots)).unwrap();
            let unused = if partial && i + 1 == self.groups {
                17
            } else {
                0
            };
            let start = next;
            for _ in 0..slots - unused {
                group.insert(next);
                next += 1;
            }
            if !(limits.min..=limits.max).contains(&slots) {
                live_incompatible += (start..next).filter(keep).count();
            }
            hive.splice(&mut group).unwrap();
        }
        // Fragment only after assembly. Splicing groups with holes used to
        // walk the destination erasure list, warming headers before timing.
        if self.holes {
            hive.retain(keep);
        }
        let capacity_before = hive.capacity();
        assert_eq!(capacity_before, self.groups * usize::from(COMPATIBLE_SLOTS));
        let live = hive.len();
        window.measure(|| black_box(&mut hive).reshape(black_box(limits)).unwrap());
        assert_eq!(hive.block_capacity_limits(), limits);
        assert_eq!(hive.len(), live);
        assert!(hive.capacity() >= live);
        // A selective reshape may reinsert values into earlier holes.
        let mut actual: Vec<_> = hive.iter().copied().collect();
        actual.sort_unstable();
        assert!(actual.into_iter().eq((0..next).filter(keep)));
        State {
            live,
            capacity_before,
            capacity_after: hive.capacity(),
            retained: 0,
            incompatible,
            live_incompatible,
        }
    }

    // Measure the whole sequence when the caller already has separate groups.
    fn splice_reshape<A: Storage>(&self, alloc: A, window: &mut impl Window) -> State {
        let mut hive = Hive::try_new_in(alloc.clone(), BlockCapacityLimits::new(64, 192)).unwrap();
        let limits = BlockCapacityLimits::new(96, 160);
        let fixed = BlockCapacityLimits::new(COMPATIBLE_SLOTS, COMPATIBLE_SLOTS);
        let mut sources = Vec::with_capacity(self.groups);
        let mut next = 0u64;
        let mut live = 0;
        let mut capacity_before = 0;
        for _ in 0..self.groups {
            let mut group = Hive::try_new_in(alloc.clone(), fixed).unwrap();
            for _ in 0..COMPATIBLE_SLOTS {
                group.insert(next);
                next += 1;
            }
            if self.holes {
                group.retain(|v| v % 8 != 3);
            }
            live += group.len();
            capacity_before += group.capacity();
            sources.push(group);
        }
        window.measure(|| {
            let dest = black_box(&mut hive);
            for source in black_box(&mut sources) {
                dest.splice(source).unwrap();
            }
            dest.reshape(black_box(limits)).unwrap();
        });
        assert!(sources.iter().all(|s| s.is_empty() && s.capacity() == 0));
        assert_eq!(hive.block_capacity_limits(), limits);
        assert_eq!(hive.capacity(), capacity_before);
        assert_eq!(hive.len(), live);
        assert!(hive
            .iter()
            .copied()
            .eq((0..next).filter(|v| !self.holes || v % 8 != 3)));
        State {
            live,
            capacity_before,
            capacity_after: hive.capacity(),
            retained: 0,
            incompatible: 0,
            live_incompatible: 0,
        }
    }

    fn splice<A: Storage>(
        &self,
        alloc: A,
        window: &mut impl Window,
        per_source: usize,
        reserved: usize,
    ) -> State {
        let limits = BlockCapacityLimits::new(SLOTS, SLOTS);
        let mut dest = Hive::try_new_in(alloc.clone(), limits).unwrap();
        let mut sources = Vec::with_capacity(self.operations());
        let mut expected = Vec::with_capacity(self.groups * SLOTS as usize);
        let active = per_source * SLOTS as usize;
        let spare = reserved * SLOTS as usize;
        for i in 0..self.operations() {
            let mut source = Hive::try_new_in(alloc.clone(), limits).unwrap();
            for j in 0..active {
                source.insert((i * active + j) as u64);
            }
            source.reserve(spare);
            if self.holes {
                source.retain(|v| v % 8 != 3);
            }
            assert_eq!(source.capacity(), active + spare);
            assert_eq!(
                source.len(),
                active - if self.holes { per_source } else { 0 }
            );
            expected.extend(source.iter().map(|v| (*v, std::ptr::from_ref(v))));
            sources.push(source);
        }
        window.measure(|| {
            let dest = black_box(&mut dest);
            for source in black_box(&mut sources) {
                dest.splice(source).unwrap();
            }
        });
        let live = expected.len();
        assert_eq!(dest.len(), live);
        assert_eq!(dest.capacity(), self.groups * SLOTS as usize);
        assert!(dest
            .iter()
            .map(|v| (*v, std::ptr::from_ref(v)))
            .eq(expected));
        let mut retained = 0;
        for source in sources {
            assert!(source.is_empty());
            assert_eq!(source.capacity(), spare);
            retained += source.capacity();
        }
        State {
            live,
            capacity_before: self.operations() * (active + spare),
            capacity_after: dest.capacity(),
            retained,
            incompatible: 0,
            live_incompatible: 0,
        }
    }
}

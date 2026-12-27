//! Opt-in, single-use workloads for the scanner study and Phase 2 baselines.
//! The window keeps borrowed handles local without extending their lifetimes.
use super::{
    application::{Item, Owned},
    BlockCapacityLimits, Global, Hive, Storage, SEED,
};
use hive::PinnedHive;
use std::hint::black_box;

pub trait Window {
    fn measure(&mut self, f: impl FnOnce());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Clear,
    Each,
    Skip,
    Cycle,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layout {
    First,
    Offset,
    Random,
    Run,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    U8,
    U32,
    Plain8,
    Plain32,
    Boxed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Order {
    Forward,
    Reverse,
    FirstForward,
    FirstReverse,
    Alternate,
    Random,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    Raw,
    Handle,
    Pinned,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Filter {
    Retain,
    Mutate,
    Unique,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Removal {
    Sparse,
    Dense,
    Cluster,
}

#[derive(Clone, Copy)]
enum Task {
    Scan(Op, Kind, Layout, usize),
    Erase(Order, Access),
    Filter(Filter, Removal),
}

pub struct Study {
    pub name: String,
    pub slots: usize,
    pub items: usize,
    pub operations: usize,
    pub removed: usize,
    task: Task,
}

pub fn cases() -> Vec<Study> {
    let mut cases = Vec::new();
    let mut scan = |op: Op, kind: Kind, slots: usize, holes: usize, layout: Layout, tail: usize| {
        let items = slots * 16 + tail;
        let removed = holes * 16 + tail * holes / slots;
        let live = items - removed;
        let operations = match op {
            Op::Skip => live - skip(live),
            Op::Cycle => 1,
            _ => live,
        };
        cases.push(Study {
            name: format!("{op:?}_{kind:?}_g{slots}_h{holes}_{layout:?}_t{tail}").to_lowercase(),
            task: Task::Scan(op, kind, layout, holes),
            slots,
            items,
            operations,
            removed,
        });
    };
    for kind in [Kind::U8, Kind::U32] {
        for holes in [0, 4, 7, 8, 9, 15, 16, 17, 32] {
            for op in [Op::Clear, Op::Each] {
                scan(op, kind, 128, holes, Layout::First, 0);
            }
        }
        for holes in [8, 16] {
            for layout in [Layout::Offset, Layout::Random, Layout::Run] {
                for op in [Op::Clear, Op::Each] {
                    scan(op, kind, 128, holes, layout, 0);
                }
            }
        }
        for slots in [128, 240] {
            for op in [Op::Clear, Op::Each] {
                scan(op, kind, slots, slots / 16, Layout::First, 61);
                if slots == 240 {
                    scan(op, kind, slots, slots / 16, Layout::First, 0);
                }
            }
        }
    }
    for kind in [Kind::Plain8, Kind::Plain32, Kind::Boxed] {
        for holes in [0, 8, 16] {
            for op in [Op::Clear, Op::Each] {
                scan(op, kind, 128, holes, Layout::First, 0);
            }
        }
    }
    for kind in [Kind::Plain8, Kind::Plain32] {
        scan(Op::Skip, kind, 128, 0, Layout::First, 0);
    }
    scan(Op::Skip, Kind::Plain32, 4096, 0, Layout::First, 0);
    for kind in [Kind::U8, Kind::U32, Kind::Boxed] {
        for layout in [Layout::First, Layout::Random, Layout::Run] {
            scan(Op::Cycle, kind, 128, 8, layout, 0);
        }
    }

    for groups in [64, 128, 256, 512] {
        for slots in [4, 4096 / groups] {
            let items = groups * slots;
            for order in [
                Order::Forward,
                Order::Reverse,
                Order::FirstForward,
                Order::FirstReverse,
                Order::Alternate,
                Order::Random,
            ] {
                let removed = match order {
                    Order::Alternate => items / 2,
                    Order::FirstForward | Order::FirstReverse => groups,
                    _ => items,
                };
                for access in [Access::Raw, Access::Handle, Access::Pinned] {
                    cases.push(Study {
                        name: format!("erase_{access:?}_{order:?}_g{groups}_k{slots}")
                            .to_lowercase(),
                        slots,
                        items,
                        operations: removed,
                        removed,
                        task: Task::Erase(order, access),
                    });
                }
            }
        }
    }
    for filter in [Filter::Retain, Filter::Mutate, Filter::Unique] {
        for removal in [Removal::Sparse, Removal::Dense, Removal::Cluster] {
            let items = 8192;
            let removed = (0..items).filter(|&i| reject(i, removal)).count();
            cases.push(Study {
                name: format!("filter_{filter:?}_{removal:?}").to_lowercase(),
                task: Task::Filter(filter, removal),
                items,
                slots: 256,
                operations: items,
                removed,
            });
        }
    }
    cases
}

fn shuffle(indices: &mut [usize], seed: &mut u64) {
    for i in (1..indices.len()).rev() {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        indices.swap(i, (*seed % (i as u64 + 1)) as usize);
    }
}

fn skip(n: usize) -> usize {
    n * 3 / 4 + 17
}

fn reject(i: usize, removal: Removal) -> bool {
    match removal {
        Removal::Sparse => i % 16 == 15,
        Removal::Dense => i % 16 != 0,
        Removal::Cluster => i % 256 >= 240,
    }
}

impl Study {
    // Keep the potentially unstable Global in the allocator-gated library.
    pub fn run(&self, window: &mut impl Window) -> (usize, usize) {
        self.run_in(Global, window)
    }

    pub fn run_in<A: Storage>(&self, alloc: A, window: &mut impl Window) -> (usize, usize) {
        let slots = self.slots as u16;
        let limits = BlockCapacityLimits::new(slots, slots);
        match self.task {
            Task::Scan(op, kind, layout, holes) => {
                let mask = self.mask(layout, holes);
                match kind {
                    Kind::U8 => scan::<Cheap<u8>, _>(self, op, mask, limits, alloc, window),
                    Kind::U32 => scan::<Cheap<u32>, _>(self, op, mask, limits, alloc, window),
                    Kind::Plain8 => scan::<u8, _>(self, op, mask, limits, alloc, window),
                    Kind::Plain32 => scan::<u32, _>(self, op, mask, limits, alloc, window),
                    Kind::Boxed => scan::<Owned<A>, _>(self, op, mask, limits, alloc, window),
                }
            }
            Task::Filter(op, removal) => {
                let mut h = Hive::try_new_in(alloc, limits).unwrap();
                // Encode duplicate runs as equal keys. Retain uses the same positions.
                let mut key = 0;
                for i in 0..self.items {
                    if !reject(i, removal) {
                        key = i;
                    }
                    h.insert(if op == Filter::Unique { key } else { i });
                }
                let mut removed = 0;
                window.measure(|| match op {
                    Filter::Retain => h.retain(|&i| !reject(i, removal)),
                    Filter::Mutate => h.retain_mut(|i| {
                        let keep = !reject(*i, removal);
                        *i += 1;
                        keep
                    }),
                    Filter::Unique => removed = h.unique_by(|x, y| x == y),
                });
                if op == Filter::Unique {
                    assert_eq!(removed, self.removed);
                }
                let delta = usize::from(op == Filter::Mutate);
                assert!(h.iter().copied().eq((0..self.items)
                    .filter(|&i| !reject(i, removal))
                    .map(|i| i + delta)));
                (h.len(), h.capacity())
            }
            Task::Erase(order, access) => {
                let mut ids: Vec<_> = (0..self.items).collect();
                match order {
                    Order::Forward => (),
                    Order::Reverse => ids.reverse(),
                    Order::FirstForward | Order::FirstReverse => {
                        ids.retain(|i| i % self.slots == 0);
                        if order == Order::FirstReverse {
                            ids.reverse();
                        }
                    }
                    Order::Alternate => ids.retain(|i| i / self.slots % 2 == 1),
                    Order::Random => shuffle(&mut ids, &mut { SEED }),
                }
                let hive = match access {
                    Access::Raw => {
                        let mut h = Hive::try_new_in(alloc, limits).unwrap();
                        let ptrs = (0..self.items).map(|i| h.insert_raw(i)).collect();
                        erase_ordered(ptrs, ids, window, |ptr| {
                            // SAFETY: The permutation consumes each fresh slot at most once.
                            unsafe { h.erase_raw(ptr) };
                        });
                        return self.verify_erase(&h, order);
                    }
                    Access::Handle => {
                        let mut h = Hive::try_new(limits).unwrap();
                        let mut view = h.stable_access();
                        let mut handles = Vec::with_capacity(self.items);
                        A::global_hive(|| handles.extend((0..self.items).map(|i| view.insert(i))));
                        erase_ordered(handles, ids, window, |handle| view.erase(handle).unwrap());
                        h
                    }
                    Access::Pinned => {
                        let mut h = PinnedHive::try_new(limits).unwrap();
                        let mut view = h.pinned_access();
                        let mut handles = Vec::with_capacity(self.items);
                        A::global_hive(|| handles.extend((0..self.items).map(|i| view.insert(i))));
                        erase_ordered(handles, ids, window, |handle| view.erase(handle).unwrap());
                        h.into_hive()
                    }
                };
                self.verify_erase(&hive, order)
            }
        }
    }

    fn verify_erase<A: Storage>(&self, h: &Hive<usize, A>, order: Order) -> (usize, usize) {
        assert!(h
            .iter()
            .copied()
            .eq((0..self.items).filter(|i| match order {
                Order::Alternate => i / self.slots % 2 == 0,
                Order::FirstForward | Order::FirstReverse => i % self.slots != 0,
                _ => false,
            })));
        (h.len(), h.capacity())
    }

    fn mask(&self, layout: Layout, holes: usize) -> Vec<bool> {
        let mut mask = vec![false; self.items];
        let mut seed = SEED;
        for chunk in mask.chunks_mut(self.slots) {
            let n = chunk.len();
            let count = holes * n / self.slots;
            let mut ids: Vec<_> = (0..n).collect();
            if layout == Layout::Random {
                shuffle(&mut ids, &mut seed);
            }
            for (j, id) in ids.into_iter().enumerate().take(count) {
                let index = match layout {
                    Layout::First => j * n / count,
                    Layout::Offset => (j * n / count + 3) % n,
                    Layout::Random => id,
                    Layout::Run => (n - count) / 2 + j,
                };
                chunk[index] = true;
            }
        }
        assert_eq!(mask.iter().filter(|&&x| x).count(), self.removed);
        mask
    }
}

fn erase_ordered<T>(
    values: Vec<T>,
    ids: Vec<usize>,
    window: &mut impl Window,
    erase: impl FnMut(T),
) {
    let mut values: Vec<_> = values.into_iter().map(Some).collect();
    let mut input = ids
        .into_iter()
        .map(|i| values[i].take().unwrap())
        .collect::<Vec<_>>()
        .into_iter();
    window.measure(|| black_box(&mut input).for_each(erase));
}

struct Cheap<T: Copy>(T);
impl<T: Copy> Drop for Cheap<T> {
    fn drop(&mut self) {
        black_box(self.0);
    }
}

macro_rules! scalar {
    ($t:ty) => {
        impl Item for $t {
            fn new(n: u64) -> Self {
                n as Self
            }
            fn read(&self) -> u64 {
                *self as u64
            }
        }
        impl Item for Cheap<$t> {
            fn new(n: u64) -> Self {
                Self(n as $t)
            }
            fn read(&self) -> u64 {
                self.0 as u64
            }
        }
    };
}
scalar!(u8);
scalar!(u32);

fn scan<T: Item, A: Storage>(
    case: &Study,
    op: Op,
    mask: Vec<bool>,
    limits: BlockCapacityLimits,
    alloc: A,
    window: &mut impl Window,
) -> (usize, usize) {
    let mut h = Hive::try_new_in(alloc, limits).unwrap();
    let n = case.items;
    h.reserve(n);
    let fill = |h: &mut Hive<T, A>, base: usize| {
        for i in base..base + n {
            h.insert(T::new(i as u64));
        }
    };
    let prepare = |h: &mut Hive<T, A>| {
        fill(h, 0);
        if case.removed != 0 {
            let mut i = 0;
            h.retain(|_| {
                i += 1;
                !mask[i - 1]
            });
        }
    };
    let expected_value = |i: usize| {
        if std::mem::size_of::<T>() == 1 {
            i as u8 as u64
        } else {
            i as u64
        }
    };
    let expected = || (0..n).filter(|&i| !mask[i]).map(expected_value);
    if op != Op::Cycle {
        prepare(&mut h);
        assert!(h.iter().map(Item::read).eq(expected()));
    }
    let mut sum = 0;
    window.measure(|| {
        if op == Op::Cycle {
            prepare(&mut h);
        }
        let h = black_box(&mut h);
        match op {
            Op::Each | Op::Cycle => h.iter().for_each(|v| sum += v.read()),
            Op::Skip => sum = h.iter().skip(black_box(skip(n))).map(Item::read).sum(),
            Op::Clear => (),
        }
        if matches!(op, Op::Clear | Op::Cycle) {
            h.clear();
        }
        if op == Op::Cycle {
            fill(h, n);
        }
        black_box(sum);
    });
    match op {
        Op::Clear => assert!(h.is_empty()),
        Op::Skip => assert_eq!(sum, expected().skip(skip(n)).sum::<u64>()),
        Op::Each | Op::Cycle => assert_eq!(sum, expected().sum::<u64>()),
    }
    if op == Op::Cycle {
        assert!(h.iter().map(Item::read).eq((n..2 * n).map(expected_value)));
    }
    (h.len(), h.capacity())
}

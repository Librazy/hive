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
    Batches,
    Random,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Width {
    Usize,
    U8,
    U16,
    U32,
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
    Keep,
    All,
    Whole,
    Fragmented,
}

#[derive(Clone, Copy)]
enum Task {
    Scan(Op, Kind, Layout, usize),
    Erase(Order, Access, Width),
    Filter(Filter, Removal, Width),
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
                for access in [Access::Raw, Access::Handle, Access::Pinned] {
                    cases.push(erase_case(Width::Usize, access, order, items, slots));
                }
            }
        }
    }
    for filter in [Filter::Retain, Filter::Mutate, Filter::Unique] {
        for removal in [Removal::Sparse, Removal::Dense, Removal::Cluster] {
            cases.push(filter_case(filter, removal, 8192, Width::Usize));
        }
    }
    cases
}

/// The historical scanner comparisons keep their original inventory. Only
/// the cross-revision baseline includes the additional #39 and #46 cases.
pub fn baseline_cases() -> Vec<Study> {
    let mut cases = cases();
    for groups in [64, 128, 256, 512] {
        for width in [Width::U8, Width::U16, Width::U32] {
            for order in [
                Order::Forward,
                Order::FirstForward,
                Order::FirstReverse,
                Order::Alternate,
                Order::Batches,
                Order::Random,
            ] {
                for access in [Access::Raw, Access::Handle, Access::Pinned] {
                    // Compare the three APIs on u16, and isolate the effect
                    // of element width with the same raw erasure order.
                    if access != Access::Raw && width != Width::U16 {
                        continue;
                    }
                    cases.push(erase_case(width, access, order, groups * 4, 4));
                }
            }
        }
    }
    // Repeat the long sequential sweep from #39 without multiplying
    // every access/width combination by another four sizes.
    for groups in [1024, 2048, 4096, 8192] {
        for order in [
            Order::FirstForward,
            Order::FirstReverse,
            Order::Alternate,
            Order::Batches,
        ] {
            cases.push(erase_case(Width::U32, Access::Raw, order, groups * 4, 4));
        }
    }
    // Reproduce the compact-index cap under default growth. Match the
    // group geometry separately to distinguish layout from search cost.
    for width in [Width::U8, Width::U16, Width::U32] {
        for slots in [0, 255] {
            cases.push(erase_case(
                width,
                Access::Raw,
                Order::Random,
                200_000,
                slots,
            ));
        }
    }
    for op in [Filter::Retain, Filter::Mutate, Filter::Unique] {
        for removal in [
            Removal::Keep,
            Removal::All,
            Removal::Whole,
            Removal::Fragmented,
            Removal::Sparse,
            Removal::Dense,
            Removal::Cluster,
        ] {
            cases.push(filter_case(op, removal, 8192, Width::U32));
        }
        for items in [1024, 65_536, 1_000_000] {
            cases.push(filter_case(op, Removal::All, items, Width::U32));
        }
    }
    cases
}

fn erase_case(width: Width, access: Access, order: Order, items: usize, slots: usize) -> Study {
    let groups = if slots == 0 { 0 } else { items.div_ceil(slots) };
    let removed = match order {
        Order::Alternate => items / 2,
        Order::FirstForward | Order::FirstReverse => groups,
        _ => items,
    };
    let suffix = match width {
        Width::Usize => format!("g{groups}_k{slots}"),
        _ if slots == 0 => format!("{width:?}_natural_n{items}"),
        _ if !items.is_multiple_of(slots) => format!("{width:?}_k{slots}_n{items}"),
        _ => format!("{width:?}_g{groups}_k{slots}"),
    };
    Study {
        name: format!("erase_{access:?}_{order:?}_{suffix}").to_lowercase(),
        slots,
        items,
        operations: removed,
        removed,
        task: Task::Erase(order, access, width),
    }
}

fn filter_case(op: Filter, removal: Removal, items: usize, width: Width) -> Study {
    let operations = if removal == Removal::Fragmented {
        items * 3 / 4
    } else {
        items
    };
    let removed = match removal {
        Removal::Keep => 0,
        Removal::All => items - usize::from(op == Filter::Unique),
        Removal::Sparse | Removal::Cluster => items / 16,
        Removal::Dense => items * 15 / 16,
        Removal::Whole | Removal::Fragmented => operations / 2,
    };
    let suffix = if width == Width::U32 {
        format!("_u32_n{items}")
    } else {
        String::new()
    };
    Study {
        name: format!("filter_{op:?}_{removal:?}{suffix}").to_lowercase(),
        task: Task::Filter(op, removal, width),
        items,
        slots: 256,
        operations,
        removed,
    }
}

pub(crate) fn shuffle<T>(indices: &mut [T], seed: &mut u64) {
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

impl Removal {
    fn is_live(self, i: usize) -> bool {
        self != Self::Fragmented || i % 4 != 1
    }

    fn reject(self, i: usize, op: Filter) -> bool {
        match self {
            Self::Sparse => i % 16 == 15,
            Self::Dense => i % 16 != 0,
            Self::Cluster => i % 256 >= 240,
            Self::Keep => false,
            // One constant-key run always keeps its first element.
            Self::All => op != Filter::Unique || i != 0,
            Self::Whole => i / 256 % 2 == 1,
            Self::Fragmented => i % 8 >= 4,
        }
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
            Task::Filter(op, removal, width) => match width {
                Width::Usize => self.filter(alloc, window, op, removal, |i| i, |v| v),
                Width::U32 => self.filter(alloc, window, op, removal, |i| i as u32, |v| v as usize),
                _ => unreachable!(),
            },
            Task::Erase(order, access, width) => match width {
                Width::Usize => self.erase(alloc, window, order, access, |i| i),
                Width::U8 => self.erase(alloc, window, order, access, |i| i as u8),
                Width::U16 => self.erase(alloc, window, order, access, |i| i as u16),
                Width::U32 => self.erase(alloc, window, order, access, |i| i as u32),
            },
        }
    }

    fn filter<T: Copy + Eq, A: Storage>(
        &self,
        alloc: A,
        window: &mut impl Window,
        op: Filter,
        removal: Removal,
        make: impl Fn(usize) -> T,
        index: impl Fn(T) -> usize,
    ) -> (usize, usize) {
        let slots = self.slots as u16;
        let mut h = Hive::try_new_in(alloc, BlockCapacityLimits::new(slots, slots)).unwrap();
        // Only kept positions start a new run. Setup holes must never
        // supply the key of a run that survives the setup pass.
        let mut key = 0;
        for i in 0..self.items {
            if removal.is_live(i) && !removal.reject(i, op) {
                key = i;
            }
            h.insert(make(if op == Filter::Unique { key } else { i }));
        }
        if removal == Removal::Fragmented {
            let mut positions = 0..self.items;
            h.retain(|_| removal.is_live(positions.next().unwrap()));
        }
        assert_eq!(h.len(), self.operations);
        let mut removed = 0;
        window.measure(|| {
            let h = black_box(&mut h);
            match op {
                Filter::Retain if removal == Removal::All => h.retain(|_| false),
                Filter::Retain if removal == Removal::Keep => h.retain(|_| true),
                Filter::Retain => h.retain(|&v| !removal.reject(index(v), op)),
                Filter::Mutate => h.retain_mut(|v| {
                    let i = index(*v);
                    *v = make(i + 1);
                    !removal.reject(i, op)
                }),
                Filter::Unique => removed = h.unique_by(|x, y| x == y),
            }
        });
        if op == Filter::Unique {
            assert_eq!(removed, self.removed);
        }
        let delta = usize::from(op == Filter::Mutate);
        assert_eq!(h.len(), self.operations - self.removed);
        assert!(h.iter().copied().eq((0..self.items)
            .filter(|&i| removal.is_live(i) && !removal.reject(i, op))
            .map(|i| make(i + delta))));
        (h.len(), h.capacity())
    }

    fn erase<T: Copy + Eq + Unpin, A: Storage>(
        &self,
        alloc: A,
        window: &mut impl Window,
        order: Order,
        access: Access,
        make: impl Fn(usize) -> T,
    ) -> (usize, usize) {
        let slots = self.slots as u16;
        let limits = BlockCapacityLimits::new(slots, slots);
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
            Order::Batches => {
                for pair in ids.chunks_mut(2 * self.slots) {
                    pair.reverse();
                }
            }
            Order::Random => shuffle(&mut ids, &mut { SEED }),
        }
        assert_eq!(ids.len(), self.operations);
        match access {
            Access::Raw => {
                let mut h = if slots == 0 {
                    Hive::new_in(alloc)
                } else {
                    Hive::try_new_in(alloc, limits).unwrap()
                };
                let ptrs = (0..self.items).map(|i| h.insert_raw(make(i))).collect();
                erase_ordered(ptrs, ids, window, |ptr| {
                    // SAFETY: The permutation consumes each fresh slot at most once.
                    unsafe { h.erase_raw(ptr) };
                });
                self.verify_erase(&h, order, make)
            }
            Access::Handle => {
                let mut h = Hive::try_new_in(alloc, limits).unwrap();
                let mut view = h.stable_access();
                let handles = (0..self.items).map(|i| view.insert(make(i))).collect();
                erase_ordered(handles, ids, window, |handle| view.erase(handle).unwrap());
                self.verify_erase(&h, order, make)
            }
            Access::Pinned => {
                let mut h = PinnedHive::try_new(limits).unwrap();
                let mut view = h.pinned_access();
                let mut handles = Vec::with_capacity(self.items);
                A::global_hive(|| handles.extend((0..self.items).map(|i| view.insert(make(i)))));
                erase_ordered(handles, ids, window, |handle| {
                    A::global_hive(|| view.erase(handle).unwrap())
                });
                self.verify_erase(&h.into_hive(), order, make)
            }
        }
    }

    fn verify_erase<T: Copy + Eq, A: Storage>(
        &self,
        h: &Hive<T, A>,
        order: Order,
        make: impl Fn(usize) -> T,
    ) -> (usize, usize) {
        assert_eq!(h.len(), self.items - self.removed);
        assert!(h.iter().copied().eq((0..self.items)
            .filter(|i| match order {
                Order::Alternate => i / self.slots % 2 == 0,
                Order::FirstForward | Order::FirstReverse => i % self.slots != 0,
                _ => false,
            })
            .map(&make)));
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

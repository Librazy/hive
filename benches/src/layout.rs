//! Group lifecycle and access at fixed limits and with adaptive growth.
use super::{study::Window, BlockCapacityLimits, Global, Hive, Storage};
use std::hint::black_box;
use std::mem::{align_of, size_of};

pub const ITEMS: usize = 4096 + 17;
const JUMPS: usize = 64;

#[derive(Clone, Copy, Debug)]
enum Kind {
    Zst,
    U8,
    U16,
    U32,
    Odd,
    Aligned,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Grow,
    Reserve,
    Append,
    Refill,
    Trim,
    Drop,
    Each,
    Holes,
    Nth,
    NthHoles,
}

pub struct Case {
    pub name: String,
    pub slots: u16,
    kind: Kind,
    op: Op,
}

pub struct State {
    pub element_bytes: usize,
    pub alignment: usize,
    pub live_before: usize,
    pub capacity_before: usize,
    pub live_after: usize,
    pub capacity_after: usize,
}

pub fn cases() -> Vec<Case> {
    let mut cases = Vec::new();
    for kind in [
        Kind::Zst,
        Kind::U8,
        Kind::U16,
        Kind::U32,
        Kind::Odd,
        Kind::Aligned,
    ] {
        for (slots, policy) in [(128, "k128"), (0, "natural")] {
            for op in [
                Op::Grow,
                Op::Reserve,
                Op::Append,
                Op::Refill,
                Op::Trim,
                Op::Drop,
                Op::Each,
                Op::Holes,
                Op::Nth,
                Op::NthHoles,
            ] {
                cases.push(Case {
                    name: format!("layout_{op:?}_{kind:?}_{policy}").to_lowercase(),
                    slots,
                    kind,
                    op,
                });
            }
        }
    }
    cases
}

#[repr(align(64))]
struct Aligned(u64);

impl Case {
    pub fn operations(&self) -> usize {
        match self.op {
            Op::Nth | Op::NthHoles => JUMPS,
            Op::Holes => ITEMS - ITEMS.div_ceil(16),
            // One call per batch. Natural and fixed limits can release
            // different numbers of groups for the same requested count.
            Op::Reserve | Op::Trim | Op::Drop => 1,
            _ => ITEMS,
        }
    }

    pub fn run(&self, window: &mut impl Window) {
        self.run_in(Global, window);
    }

    pub fn run_in<A: Storage>(&self, alloc: A, window: &mut impl Window) -> State {
        match self.kind {
            Kind::Zst => self.batch(
                alloc,
                window,
                |_| (),
                |v| {
                    black_box(v);
                    1
                },
            ),
            Kind::U8 => self.batch(alloc, window, |i| i as u8, |v| *v as u64),
            Kind::U16 => self.batch(alloc, window, |i| i as u16, |v| *v as u64),
            Kind::U32 => self.batch(alloc, window, |i| i as u32, |v| *v as u64),
            Kind::Odd => self.batch(alloc, window, |i| [i as u8; 5], |v| v[0] as u64),
            Kind::Aligned => self.batch(alloc, window, |i| Aligned(i as u64), |v| v.0),
        }
    }

    fn batch<T, A: Storage>(
        &self,
        alloc: A,
        window: &mut impl Window,
        make: impl Fn(usize) -> T,
        read: impl Fn(&T) -> u64,
    ) -> State {
        let mut h = if self.slots == 0 {
            Hive::new_in(alloc)
        } else {
            Hive::try_new_in(alloc, BlockCapacityLimits::new(self.slots, self.slots)).unwrap()
        };
        let fill = |h: &mut Hive<T, A>, offset| {
            for i in 0..ITEMS {
                h.insert(make(i + offset));
            }
        };
        match self.op {
            Op::Grow | Op::Reserve => (),
            Op::Append => h.reserve(ITEMS),
            _ => fill(&mut h, 0),
        }
        let filled_capacity = h.capacity();
        let holes = matches!(self.op, Op::Holes | Op::NthHoles);
        if holes {
            let mut indices = 0..ITEMS;
            h.retain(|_| indices.next().unwrap() % 16 != 0);
            assert_eq!(indices.len(), 0);
        }
        if self.op == Op::Trim {
            h.reserve(ITEMS);
            assert!(h.capacity() > filled_capacity);
        }
        let mut state = State {
            element_bytes: size_of::<T>(),
            alignment: align_of::<T>(),
            live_before: h.len(),
            capacity_before: h.capacity(),
            live_after: 0,
            capacity_after: 0,
        };
        if self.op == Op::Drop {
            window.measure(|| drop(black_box(h)));
            return state;
        }

        // Sample the middle of each of 64 equal intervals across the live set.
        let jump = |i| (2 * i + 1) * state.live_before / (2 * JUMPS);
        let mut sum = 0;
        window.measure(|| {
            let h = black_box(&mut h);
            match self.op {
                Op::Grow | Op::Append => fill(h, 0),
                Op::Reserve => h.reserve(ITEMS),
                Op::Refill => {
                    h.clear();
                    fill(h, ITEMS);
                }
                Op::Trim => h.trim_capacity(),
                Op::Each | Op::Holes => h.iter().for_each(|v| sum += read(v)),
                Op::Nth | Op::NthHoles => {
                    for i in 0..JUMPS {
                        sum += read(h.iter().nth(black_box(jump(i))).unwrap());
                    }
                }
                Op::Drop => unreachable!(),
            }
            black_box(sum);
        });
        state.live_after = h.len();
        state.capacity_after = h.capacity();
        assert!(state.capacity_after >= ITEMS);
        if !matches!(self.op, Op::Grow | Op::Reserve) {
            assert_eq!(state.capacity_after, filled_capacity);
        }
        if self.op == Op::Reserve {
            assert!(h.is_empty());
            return state;
        }
        let offset = if self.op == Op::Refill { ITEMS } else { 0 };
        let expected = || {
            (0..ITEMS)
                .filter(|i| !holes || i % 16 != 0)
                .map(|i| read(&make(i + offset)))
        };
        assert!(h.iter().map(&read).eq(expected()));
        match self.op {
            Op::Each | Op::Holes => assert_eq!(sum, expected().sum::<u64>()),
            Op::Nth | Op::NthHoles => {
                let values: Vec<_> = expected().collect();
                assert_eq!(sum, (0..JUMPS).map(|i| values[jump(i)]).sum::<u64>());
            }
            _ => (),
        }
        state
    }
}

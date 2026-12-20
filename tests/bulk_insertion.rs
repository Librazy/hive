use hive::{BlockCapacityLimits, Hive};
use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;

#[test]
fn bulk_matches_scalar_across_holes_tail_and_growth() {
    fn fragmented() -> Hive<u8> {
        let mut h = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
        for i in 0..28 {
            h.insert(i);
        }
        // Multiple runs in one block, a whole reserved block and a partial tail.
        h.retain(|&i| matches!(i, 3 | 7 | 16 | 18 | 23 | 27));
        h
    }

    for n in 0..=32 {
        let mut bulk = fragmented();
        let mut scalar = fragmented();
        bulk.insert_many(100..100 + n);
        for i in 100..100 + n {
            scalar.insert(i);
        }
        assert_eq!(bulk.capacity(), scalar.capacity());
        assert_eq!(bulk.len(), scalar.len());
        assert!(bulk.iter().eq(scalar.iter()));
        assert!(bulk.iter().rev().eq(scalar.iter().rev()));

        // Merge adjacent holes, then consume any partially filled runs.
        bulk.retain(|&i| i != 3 && i != 18);
        scalar.retain(|&i| i != 3 && i != 18);
        bulk.extend(150..180);
        for i in 150..180 {
            scalar.insert(i);
        }
        assert!(bulk.iter().eq(scalar.iter()));
    }
}

#[test]
fn insert_many_ignores_size_hint_and_stops_at_first_none() {
    struct Input(u32);
    impl Iterator for Input {
        type Item = u32;

        fn next(&mut self) -> Option<u32> {
            self.0 += 1;
            (self.0 != 6).then_some(self.0)
        }

        fn size_hint(&self) -> (usize, Option<usize>) {
            panic!("insert_many must not pre-reserve")
        }
    }

    let mut h = Hive::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
    let mut input = Input(0);
    h.insert_many(&mut input);
    assert!(h.iter().copied().eq(1..=5));
    assert_eq!(input.next(), Some(7));
}

#[test]
fn iterator_panic_commits_only_initialized_slots() {
    for stop in 0..=16 {
        let owner = Rc::new(());
        let mut h = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
        for i in 0..10 {
            h.insert((i, owner.clone()));
        }
        h.retain(|&(i, _)| matches!(i, 3 | 7 | 8 | 9));
        let result = catch_unwind(AssertUnwindSafe(|| {
            h.extend((0..=stop).map(|i| {
                assert_ne!(i, stop);
                (100 + i, owner.clone())
            }));
        }));
        assert!(result.is_err());
        assert_eq!(h.len(), 4 + stop);
        let mut values: Vec<_> = h.iter().rev().map(|v| v.0).collect();
        values.sort_unstable();
        assert!(values
            .into_iter()
            .eq([3, 7, 8, 9].into_iter().chain(100..100 + stop)));
        h.insert_many((0..16).map(|i| (200 + i, owner.clone())));
        assert_eq!(h.iter().filter(|v| v.0 >= 200).count(), 16);
        drop(h);
        assert_eq!(Rc::strong_count(&owner), 1);
    }
}

#[test]
fn bulk_fills_zero_sized_slots() {
    let mut h: Hive<()> = std::iter::repeat_n((), 300).collect();
    let mut index = 0;
    h.retain(|_| {
        index += 1;
        index % 5 == 0
    });
    h.extend(std::iter::repeat_n((), 241));
    assert_eq!(h.len(), 301);
    assert_eq!(h.iter().map(|_| 1).sum::<usize>(), 301);
}

#[test]
fn assign_matches_scalar_with_fragmented_input() {
    fn check<T: Clone + PartialEq>(old: T, new: T) {
        let fragmented = || {
            let mut hive = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
            hive.extend(std::iter::repeat_with(|| old.clone()).take(36));
            let mut index = 0;
            hive.retain(|_| {
                let keep = matches!(index, 1 | 3 | 19 | 22 | 32 | 35);
                index += 1;
                keep
            });
            hive
        };

        for len in [0, 3, 6, 8, 9, 36, 40, 41, 65] {
            let mut bulk = fragmented();
            let mut scalar = fragmented();
            bulk.assign(len, new.clone());
            scalar.clear();
            scalar.reserve(len);
            for _ in 0..len {
                scalar.insert(new.clone());
            }

            assert_eq!(bulk.capacity(), scalar.capacity());
            assert_eq!(bulk.len(), len);
            assert!(bulk.iter().eq(scalar.iter()));
            assert!(bulk.iter().rev().eq(scalar.iter().rev()));
        }
    }

    check(1u8, 2u8);
    check((), ());
}

#[test]
fn assign_clones_each_value_and_keeps_only_the_initialized_prefix_on_panic() {
    struct Item {
        clones: Rc<Cell<usize>>,
        panic_at: usize,
        ordinal: usize,
    }

    impl Clone for Item {
        fn clone(&self) -> Self {
            let ordinal = self.clones.get() + 1;
            self.clones.set(ordinal);
            assert_ne!(ordinal, self.panic_at, "clone panicked");
            Self {
                clones: self.clones.clone(),
                panic_at: self.panic_at,
                ordinal,
            }
        }
    }

    for len in [0, 17] {
        for panic_at in 1..=len + 1 {
            let clones = Rc::new(Cell::new(0));
            let item = || Item {
                clones: clones.clone(),
                panic_at,
                ordinal: 0,
            };
            let mut hive = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
            hive.extend(std::iter::repeat_with(item).take(11));
            let result = catch_unwind(AssertUnwindSafe(|| hive.assign(len, item())));

            let initialized = len.min(panic_at - 1);
            assert_eq!(result.is_err(), panic_at <= len);
            assert_eq!(clones.get(), len.min(panic_at));
            assert_eq!(hive.len(), initialized);
            assert!(hive.iter().map(|item| item.ordinal).eq(1..=initialized));
            assert_eq!(Rc::strong_count(&clones), initialized + 1);

            hive.insert(item());
            assert!(hive
                .iter()
                .map(|item| item.ordinal)
                .eq((1..=initialized).chain([0])));
            drop(hive);
            assert_eq!(Rc::strong_count(&clones), 1);
        }
    }
}

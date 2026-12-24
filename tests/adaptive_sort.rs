use hive::{BlockCapacityLimits, Hive};
use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};

#[test]
fn stable_sort_preserves_live_slots_and_erased_runs() {
    fn check<const N: usize>() {
        let mut h = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
        let slots: Vec<_> = (0..29u8)
            .map(|id| {
                let mut value = [id; N];
                value[0] = id % 3;
                h.insert_raw(value)
            })
            .collect();
        // Leading, interior and trailing runs, a dense block and a partial tail.
        for i in [0, 1, 4, 6, 7, 17, 18, 24, 27] {
            unsafe { h.erase_raw(slots[i]) };
        }
        let live: Vec<_> = h.iter().map(std::ptr::from_ref).collect();
        let mut expected: Vec<_> = h.iter().copied().collect();
        expected.sort_by_key(|v| v[0]);
        h.sort_by(|a, b| a[0].cmp(&b[0]));
        assert!(h.iter().eq(&expected));
        assert!(h.iter().map(std::ptr::from_ref).eq(live));
        assert!(h.get_raw(slots[27]).is_none());
        assert_eq!(h.insert_raw([42; N]), slots[27]);
    }
    check::<2>(); // compact skipfield
    check::<3>(); // four-byte slot
    check::<8>();
    check::<33>(); // indirect sort with slot padding
    check::<64>(); // indirect sort
}

#[test]
fn byte_sort_skips_slot_padding() {
    let mut h: Hive<_> = (0..101u8).rev().collect();
    h.sort();
    assert!(h.iter().copied().eq(0..101));
}

#[test]
fn zero_sized_values_drop_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROPS: AtomicUsize = AtomicUsize::new(0);
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    struct Zst;
    impl Drop for Zst {
        fn drop(&mut self) {
            DROPS.fetch_add(1, Ordering::Relaxed);
        }
    }
    let mut h: Hive<_> = (0..10).map(|_| Zst).collect();
    h.sort();
    assert_eq!(h.len(), 10);
    assert_eq!(DROPS.load(Ordering::Relaxed), 0);
    drop(h);
    assert_eq!(DROPS.load(Ordering::Relaxed), 10);
}

#[test]
fn non_copy_values_and_comparator_writes_survive_unwind() {
    use std::borrow::Borrow;

    struct Item<'a> {
        id: usize,
        visits: Cell<usize>,
        drops: &'a Cell<usize>,
    }
    impl Drop for Item<'_> {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
        }
    }

    fn check<'a, T: Borrow<Item<'a>>>(drops: &'a Cell<usize>, wrap: impl Fn(Item<'a>) -> T) {
        let mut h = Hive::try_new(BlockCapacityLimits::new(7, 7)).unwrap();
        let slots: Vec<_> = (0..80)
            .map(|i| {
                h.insert_raw(wrap(Item {
                    id: i * 37 % 80,
                    visits: Cell::new(0),
                    drops,
                }))
            })
            .collect();
        unsafe { h.erase_raw(slots[8]) };
        let mut expected: Vec<_> = h.iter().map(|v| v.borrow().id).collect();
        expected.sort();
        let mut calls = 0;
        let result = catch_unwind(AssertUnwindSafe(|| {
            h.sort_by(|a, b| {
                let (a, b) = (a.borrow(), b.borrow());
                a.visits.set(a.visits.get() + 1);
                calls += 1;
                assert_ne!(calls, 50);
                a.id.cmp(&b.id)
            });
        }));
        assert!(result.is_err());
        assert_eq!(calls, 50);
        assert_eq!(drops.get(), 1);
        assert_eq!(
            h.iter().map(|v| v.borrow().visits.get()).sum::<usize>(),
            calls
        );
        h.sort_by(|a, b| a.borrow().id.cmp(&b.borrow().id));
        assert!(h.iter().map(|v| v.borrow().id).eq(expected));
        drop(h);
        assert_eq!(drops.get(), 80);
    }

    check(&Cell::new(0), Box::new); // small-value path
    check(&Cell::new(0), core::convert::identity); // indirect path
}

#[test]
fn indirect_sort_rotates_cycles_of_large_aligned_values() {
    #[repr(align(64))]
    struct Item<'a> {
        key: u8,
        payload: [u8; 1024],
        drops: &'a Cell<usize>,
    }

    impl Drop for Item<'_> {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
        }
    }

    // Two swaps, one longer cycle and one value already in place.
    let keys = [1, 0, 3, 2, 5, 6, 7, 8, 4, 9];
    let drops = Cell::new(0);
    let mut hive = Hive::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
    let slots: Vec<_> = keys
        .into_iter()
        .map(|key| {
            hive.insert_raw(Item {
                key,
                payload: [key; 1024],
                drops: &drops,
            })
        })
        .collect();

    hive.sort_by(|a, b| a.key.cmp(&b.key));
    assert!(hive.iter().map(|item| item.key).eq(0..keys.len() as u8));
    assert!(hive.iter().map(std::ptr::from_ref).eq(slots));
    assert!(hive.iter().all(|item| item.payload == [item.key; 1024]));
    assert_eq!(drops.get(), 0);
    drop(hive);
    assert_eq!(drops.get(), keys.len());
}

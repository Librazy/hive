use hive::{BlockCapacityLimits, Hive};
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};

fn check_jumps(h: &mut Hive<u8>, expected: &[u8]) {
    for n in (0..=expected.len()).chain([usize::MAX]) {
        let mut iter = h.iter();
        let mut reference = expected.iter();
        assert_eq!(iter.nth(n), reference.nth(n));
        assert_eq!(iter.len(), reference.len());
        assert_eq!(iter.nth_back(2), reference.nth_back(2));
        assert!(iter.eq(reference));

        let mut iter = h.iter_mut();
        let mut reference = expected.iter().copied();
        assert_eq!(iter.nth_back(n).map(|x| *x), reference.nth_back(n));
        assert_eq!(iter.len(), reference.len());
        assert_eq!(iter.nth(2).map(|x| *x), reference.nth(2));
        assert!(iter.map(|x| *x).eq(reference));
    }
}

#[test]
fn jumps_and_suffix_lengths_match_slice_iterators() {
    let mut h = Hive::try_new(BlockCapacityLimits::new(7, 7)).unwrap();
    check_jumps(&mut h, &[]);
    let pointers: Vec<_> = (0..40u8).map(|x| h.insert(x)).collect();
    let mut expected: Vec<_> = (0..40u8).collect();
    check_jumps(&mut h, &expected);

    // Holes at both edges, interior runs, an empty group and a partial tail.
    for i in [
        0, 1, 5, 6, 9, 14, 15, 16, 17, 18, 19, 20, 28, 29, 34, 36, 39,
    ] {
        unsafe { h.erase(pointers[i]) };
        expected.retain(|&x| x != i as u8);
    }
    check_jumps(&mut h, &expected);
    for (i, &value) in expected.iter().enumerate() {
        let p = pointers[value as usize];
        let mut iter = unsafe { h.iter_from(p) }.unwrap();
        let mut reference = expected[i..].iter();
        assert_eq!(iter.len(), reference.len());
        assert_eq!(iter.nth(6), reference.nth(6));
        assert_eq!(iter.nth_back(3), reference.nth_back(3));
        assert!(iter.eq(reference));

        let mut iter = unsafe { h.iter_mut_from(p) }.unwrap();
        assert_eq!(iter.len(), expected.len() - i);
        assert_eq!(iter.nth_back(iter.len() - 1).map(|v| *v), Some(value));
        assert_eq!(iter.next(), None);
    }

    let mut it = h.into_iter();
    let mut reference = expected.into_iter();
    assert_eq!(it.nth(4), reference.nth(4));
    assert_eq!(it.nth_back(7), reference.nth_back(7));
    assert!(it.eq(reference));
}

#[test]
fn mutable_jumps_across_spliced_blocks_yield_disjoint_slots() {
    let limits = BlockCapacityLimits::new(6, 6);
    let mut h = Hive::try_new(limits).unwrap();
    let mut other = Hive::try_new(limits).unwrap();
    let start = h.insert(0u32);
    h.extend(1..9);
    other.extend(9..35);
    h.splice(&mut other).unwrap();

    let mut iter = unsafe { h.iter_mut_from(start) }.unwrap();
    assert_eq!(iter.len(), 35);
    let first = iter.next().unwrap();
    let last = iter.next_back().unwrap();
    let a = iter.nth(8).unwrap();
    let b = iter.nth_back(20).unwrap();
    let c = iter.nth_back(2).unwrap();
    assert_eq!(iter.next(), None);
    assert_eq!((*first, *last, *a, *b, *c), (0, 34, 9, 13, 10));
    *a += *first + *b + *c + *last;
    assert_eq!(h.iter().nth(9), Some(&66));
}

#[test]
fn zero_sized_jumps_exhaust_even_on_overshoot() {
    let mut h = Hive::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
    h.extend([(); 25]);
    let mut it = h.into_iter();
    assert_eq!(it.nth_back(9), Some(()));
    assert_eq!(it.nth(10), Some(()));
    assert_eq!(it.len(), 4);
    assert_eq!(it.nth_back(usize::MAX), None);
    assert_eq!(it.len(), 0);
    assert_eq!(it.next(), None);
}

#[test]
fn consuming_jumps_drop_in_order_and_resume_after_a_destructor_panics() {
    struct Item<'a>(usize, &'a RefCell<Vec<usize>>);
    impl Drop for Item<'_> {
        fn drop(&mut self) {
            self.1.borrow_mut().push(self.0);
            assert_ne!(self.0, 2);
        }
    }

    let log = RefCell::new(Vec::new());
    let h: Hive<_> = (0..10).map(|i| Item(i, &log)).collect();
    let mut it = h.into_iter();
    assert!(catch_unwind(AssertUnwindSafe(|| it.nth(5))).is_err());
    assert_eq!(it.len(), 7);
    assert_eq!(it.nth_back(2).unwrap().0, 7);
    assert_eq!(it.next().unwrap().0, 3);
    assert!(it.nth(usize::MAX).is_none());
    assert_eq!(*log.borrow(), [0, 1, 2, 9, 8, 7, 3, 4, 5, 6]);
}

use hive::{BlockCapacityLimits, Hive};
use std::panic::{catch_unwind, AssertUnwindSafe};

#[test]
fn recycled_prefix_is_clean_after_reserve_growth() {
    fn check<T: Copy + Default + From<u8> + PartialEq + std::fmt::Debug>() {
        let mut hive = Hive::<T>::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
        let old: Vec<_> = (0..6).map(|x| hive.insert_raw(T::from(x))).collect();
        hive.clear();
        // Promote a fresh group ahead of the dirty, partially used reserve.
        hive.reserve(16);
        assert_eq!(hive.iter().next_back(), None);
        for x in 0..10 {
            hive.insert_with(|v| *v = T::from(x));
        }
        // These addresses belong to the old group, past its new logical end.
        for &slot in &old[2..] {
            assert!(hive.get_raw(slot).is_none());
        }
        hive.extend((10..16).map(T::from));
        assert_eq!(hive.capacity(), 16);
        assert!(hive.iter().rev().copied().eq((0..16).rev().map(T::from)));
    }
    check::<u8>();
    check::<u32>();
}

#[test]
fn failed_default_keeps_a_recycled_group_empty() {
    #[derive(Debug, PartialEq)]
    struct Value(u32);
    impl Default for Value {
        fn default() -> Self {
            panic!("initialization failed")
        }
    }
    let mut hive = Hive::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
    hive.extend((0..7).map(Value));
    hive.clear();
    for start in [0, 4] {
        assert!(catch_unwind(AssertUnwindSafe(|| hive.insert_with_raw(|_| {}))).is_err());
        assert_eq!(hive.len(), start);
        hive.extend((start..start + 4).map(|i| Value(i as u32)));
    }
    assert_eq!(hive.capacity(), 8);
    assert!(hive.into_iter().eq((0..8).map(Value)));
}

#[test]
fn spliced_partial_tails_keep_their_own_boundaries() {
    let limits = BlockCapacityLimits::new(8, 8);
    let mut dst = Hive::try_new(limits).unwrap();
    let mut src = Hive::try_new(limits).unwrap();
    dst.extend(0..5u32);
    dst.retain(|&x| x < 3);
    let slots: Vec<_> = (10..24).map(|x| src.insert_raw(x)).collect();
    src.retain(|&x| !matches!(x, 12 | 21 | 23));
    dst.splice(&mut src).unwrap();
    for i in [0, 3, 8, 10] {
        let expected: Vec<_> = (10 + i as u32..24)
            .filter(|x| !matches!(x, 12 | 21 | 23))
            .collect();
        let suffix = dst.iter_from_raw(slots[i]).unwrap();
        assert_eq!(suffix.len(), expected.len());
        assert!(suffix.eq(expected.iter()));
        let suffix = dst.iter_mut_from_raw(slots[i]).unwrap();
        assert!(suffix.rev().map(|v| *v).eq(expected.into_iter().rev()));
    }
    dst.retain(|&x| x < 10);
    dst.extend(3..9);
    assert!(dst.into_iter().rev().eq((0..9).rev()));
}

#[test]
fn mixed_ends_keep_distinct_writable_slots_with_padding() {
    fn check<const N: usize>() {
        let mut hive = Hive::try_new(BlockCapacityLimits::new(5, 5)).unwrap();
        let slots: Vec<_> = (0..14u8).map(|x| hive.insert_raw([x; N])).collect();
        for i in [0, 3, 4, 5, 7, 10, 13] {
            unsafe { hive.erase_raw(slots[i]) };
        }
        // The lookup address comes from a shared reference. The mutable
        // cursor must take its provenance from the group's allocation.
        let start = hive.iter().next().unwrap() as *const _;
        let mut iter = hive.iter_mut_from_raw(start).unwrap();
        let mut refs = Vec::new();
        while let Some(x) = iter.next() {
            refs.push(x);
            if let Some(y) = iter.next_back() {
                refs.push(y);
            }
        }
        for (x, i) in refs.into_iter().zip([1, 12, 2, 11, 6, 9, 8]) {
            assert_eq!(*x, [i; N]);
            *x = [i + 20; N];
        }
        let mut owned = hive.into_iter();
        assert_eq!(owned.next_back(), Some([32; N]));
        assert_eq!(owned.next(), Some([21; N]));
        assert!(owned.eq([22, 26, 28, 29, 31].map(|i| [i; N])));
    }
    check::<1>();
    check::<5>();
}

#[test]
fn over_aligned_zero_sized_elements_keep_distinct_addresses() {
    #[repr(align(64))]
    struct Zst;
    let mut hive = Hive::try_new(BlockCapacityLimits::new(3, 3)).unwrap();
    let slots: Vec<_> = (0..8).map(|_| hive.insert_raw(Zst)).collect();
    unsafe { hive.erase_raw(slots[2]) };
    let refs: Vec<_> = hive.iter_mut().rev().collect();
    assert_eq!(refs.len(), 7);
    for (x, i) in refs.into_iter().zip([7, 6, 5, 4, 3, 1, 0]) {
        assert_eq!(x as *const _, slots[i]);
        assert!(slots[i].is_aligned());
    }
}

#[test]
fn aligned_payloads_survive_holes_reuse_and_reservation() {
    #[repr(align(64))]
    struct Aligned(u32);

    // Each group needs padding between its nine u16 entries and slot zero.
    let mut hive = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    hive.reserve(16);
    let slots: Vec<_> = (0..16).map(|i| hive.insert_raw(Aligned(i))).collect();
    assert!(slots.iter().all(|p| p.is_aligned()));
    hive.retain(|v| v.0 % 2 == 0);
    for i in 0..8 {
        let p = hive.insert_raw(Aligned(16 + i));
        assert!(p.is_aligned());
        assert!(slots.iter().skip(1).step_by(2).any(|&old| old == p));
    }
    for i in (0..16).step_by(2) {
        assert_eq!(hive.get_raw(slots[i]).unwrap().0, i as u32);
    }
    hive.clear();
    hive.extend((0..16).map(Aligned));
    assert_eq!(hive.capacity(), 16);
    assert!(hive.into_iter().map(|v| v.0).eq(0..16));
}

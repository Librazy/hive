use hive::{BlockCapacityLimits, Hive};

#[test]
#[cfg(not(miri))]
fn reshape_moves_large_elements_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            const N: usize = 3 * 1024 * 1024;
            let mut hive = Hive::<[u8; N]>::try_new(BlockCapacityLimits::new(5, 5)).unwrap();
            unsafe {
                hive.insert_with_uninit_raw(|slot| slot.as_mut_ptr().write_bytes(7, 1));
            }
            hive.reshape(BlockCapacityLimits::new(4, 4)).unwrap();
            hive.reshape(BlockCapacityLimits::new(3, 4)).unwrap();
            hive.shrink_to_fit();
            assert_eq!(hive.capacity(), 3);
            let value = hive.iter().next().unwrap();
            assert_eq!((value[0], value[N - 1]), (7, 7));
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn reshape_transfers_sparse_owners_once() {
    use std::rc::Rc;
    let owner = Rc::new(());
    let mut hive = Hive::try_new(BlockCapacityLimits::new(3, 3)).unwrap();
    hive.extend((0..9).map(|i| (i, owner.clone())));
    hive.retain(|(i, _)| i % 2 == 0);
    hive.reshape(BlockCapacityLimits::new(4, 4)).unwrap();
    assert!(hive.iter().map(|v| v.0).eq((0..9).step_by(2)));
    assert_eq!(Rc::strong_count(&owner), 6);
    drop(hive);
    assert_eq!(Rc::strong_count(&owner), 1);
}

#[test]
fn reshape_fills_surviving_holes_and_partial_tail_before_growth() {
    for small in [3, 4] {
        let mut h = Hive::try_new(BlockCapacityLimits::new(3, 10)).unwrap();
        for (cap, start, count) in [(small, 0, small), (8, 10, 8), (10, 20, 10), (8, 30, 6)] {
            let mut part = Hive::try_new(BlockCapacityLimits::new(cap, cap)).unwrap();
            part.extend(start..start + count);
            h.splice(&mut part).unwrap();
        }
        h.retain(|v| !matches!(*v, 10 | 13 | 20 | 22 | 29 | 33));
        let stable: Vec<_> = h
            .iter()
            .filter(|v| matches!(**v, 10..20 | 30..))
            .map(|v| (v as *const _, *v))
            .collect();
        let mut expected: Vec<_> = h.iter().copied().collect();
        let old = h.iter().find(|v| **v == 21).unwrap() as *const _;
        assert_eq!(h.get_raw(old), Some(&21));
        h.reshape(BlockCapacityLimits::new(8, 8)).unwrap();
        assert_eq!(h.capacity(), 24);
        for (ptr, value) in stable {
            assert_eq!(h.get_raw(ptr), Some(&value));
        }
        let mut actual: Vec<_> = h.iter().rev().copied().collect();
        actual.sort_unstable();
        assert_eq!(actual, expected);
        for v in 40..40 + (24 - h.len()) as u16 {
            h.insert(v);
            expected.push(v);
        }
        assert_eq!(h.capacity(), 24);
        let mut actual: Vec<_> = h.iter().copied().collect();
        actual.sort_unstable();
        assert_eq!(actual, expected);
    }
}

#[test]
fn reshape_reuses_compatible_reserves() {
    let mut h = Hive::try_new(BlockCapacityLimits::new(4, 8)).unwrap();
    h.reserve(16);
    h.insert(1);
    let mut small = Hive::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
    small.extend(2..6);
    h.splice(&mut small).unwrap();
    h.reshape(BlockCapacityLimits::new(8, 8)).unwrap();
    assert_eq!(h.capacity(), 16);
    assert_eq!(h.len(), 5);
    h.extend(6..17);
    assert_eq!(h.capacity(), 16);
}

#[test]
fn splice_keeps_erasure_order_across_tail_removal_and_clear() {
    let limits = BlockCapacityLimits::new(4, 4);
    let mut h = Hive::try_new(limits).unwrap();
    for _ in 0..2 {
        let mut holes = Vec::new();
        for i in 0..3 {
            let mut part = Hive::try_new(limits).unwrap();
            part.reserve(12);
            part.extend(0..4);
            holes.push(part.iter().nth(1).unwrap() as *const _);
            part.retain(|v| *v != 1);
            h.splice(&mut part).unwrap();
            assert_eq!(part.capacity(), 8);
            if i == 1 {
                assert_eq!(h.insert_raw(9), holes[0]);
                assert_eq!(h.insert_raw(9), holes[1]);
            }
        }
        assert_eq!(h.insert_raw(9), holes[2]);
        h.retain(|v| *v != 9);
        h.clear();
    }
}

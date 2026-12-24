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

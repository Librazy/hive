use hive::{BlockCapacityLimits, Hive};
use std::rc::Rc;

#[test]
fn shrink_packs_sparse_blocks_and_preserves_ownership() {
    let owner = Rc::new(());
    let mut hive = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    hive.extend((0..80).map(|i| (i, owner.clone())));
    hive.retain(|(i, _)| i % 8 == 0);
    assert_eq!(hive.capacity(), 80);
    hive.shrink_to_fit();
    assert_eq!(hive.capacity(), 16);
    assert!(hive.iter().map(|v| v.0).eq((0..80).step_by(8)));
    assert_eq!(Rc::strong_count(&owner), 11);
    drop(hive);
    assert_eq!(Rc::strong_count(&owner), 1);
}

#[test]
fn shrink_redistributes_a_short_final_block() {
    let mut hive = Hive::try_new(BlockCapacityLimits::new(6, 10)).unwrap();
    hive.reserve(20);
    hive.extend(0..13);
    hive.shrink_to_fit();
    assert_eq!(hive.capacity(), 13);
    assert!(hive.iter().copied().eq(0..13));
    let first = hive.iter().next().unwrap() as *const _;
    hive.shrink_to_fit();
    assert_eq!(first, hive.iter().next().unwrap() as *const _);
}

#[test]
fn shrink_preserves_a_partially_filled_minimum_block() {
    let mut hive = Hive::try_new(BlockCapacityLimits::new(6, 10)).unwrap();
    let ptr = hive.insert_raw(7);
    hive.reserve(30);
    hive.shrink_to_fit();
    assert_eq!(hive.capacity(), 6);
    assert_eq!(ptr, hive.iter().next().unwrap() as *const _);
}

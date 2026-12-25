use hive::{BlockCapacityLimits, Hive};

#[test]
fn trim_releases_empty_preallocated_head() {
    let mut hive = Hive::<u32>::with_capacity(4096);
    hive.trim_capacity();
    assert_eq!(hive.capacity(), 0);
    hive.insert(42);
    assert_eq!(hive.iter().next(), Some(&42));
}

#[test]
fn trim_to_releases_whole_empty_groups_until_at_or_below_target() {
    for (target, expected) in [(0, 0), (2, 0), (4, 4), (7, 4), (12, 12)] {
        let mut hive = Hive::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
        hive.reserve(12);
        hive.trim_capacity_to(target);
        assert_eq!(hive.capacity(), expected);
        assert!(hive.iter().next_back().is_none());
        hive.extend(0..8);
        assert!(hive.into_iter().eq(0..8));
    }
}

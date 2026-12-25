use hive::{BlockCapacityLimits, Hive};

#[test]
fn incremental_reserve_and_extend_follow_geometric_growth() {
    for batch in [1, 4] {
        let mut hive = Hive::try_new(BlockCapacityLimits::new(4, 64)).unwrap();
        let mut capacities = Vec::new();
        for i in (0..256).step_by(batch) {
            let before = hive.capacity();
            if batch == 1 {
                hive.reserve(1);
                hive.insert(i);
            } else {
                hive.extend(i..i + batch);
            }
            if hive.capacity() != before {
                capacities.push(hive.capacity());
            }
        }
        assert_eq!(capacities, [4, 8, 16, 32, 64, 128, 192, 256]);
        assert!(hive.into_iter().eq(0..256));
    }
}

#[test]
fn initial_reservation_does_not_round_up_to_a_full_final_block() {
    let mut hive = Hive::<u64>::try_new(BlockCapacityLimits::new(4, 64)).unwrap();
    hive.reserve(135);
    assert_eq!(hive.capacity(), 135);
}

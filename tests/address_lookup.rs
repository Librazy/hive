use hive::{BlockCapacityLimits, Hive};
use std::ptr;

fn assert_miss<T>(hive: &mut Hive<T>, key: *const T) {
    assert!(hive.get_raw(key).is_none());
    assert!(hive.get_raw_mut(key).is_none());
    assert!(hive.iter_from_raw(key).is_none());
    assert!(hive.iter_mut_from_raw(key).is_none());
}

#[test]
fn only_exact_live_slot_addresses_match() {
    let mut hive = Hive::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
    let slots = [10u32, 20, 30].map(|v| hive.insert_raw(v));
    let mut other = Hive::new();
    let foreign = other.insert_raw(10);
    let dangling = {
        let value = Box::new(20);
        ptr::from_ref(&*value)
    };

    for key in [
        ptr::null(),
        foreign,
        dangling,
        ptr::without_provenance(usize::MAX),
        slots[0].wrapping_byte_add(1),
        slots[2].wrapping_add(1), // unconstructed tail
    ] {
        assert_miss(&mut hive, key);
    }

    hive.retain(|&v| v != 20);
    assert_miss(&mut hive, slots[1]);
    assert_eq!(hive.insert_raw(40), slots[1]);
    assert_eq!(hive.get_raw(slots[1]), Some(&40));
    hive.clear();
    hive.trim_capacity();
    assert_miss(&mut hive, slots[1]);
}

#[test]
fn provenance_free_key_borrows_a_live_suffix_across_blocks() {
    let mut hive = Hive::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
    hive.extend(0..10);
    let address = ptr::from_ref(hive.iter().nth(2).unwrap()).addr();
    let key = ptr::without_provenance(address);
    hive.retain(|&v| v != 3 && v != 6);

    assert_eq!(hive.get_raw(key), Some(&2));
    *hive.get_raw_mut(key).unwrap() = 20;
    assert!(hive
        .iter_from_raw(key)
        .unwrap()
        .copied()
        .eq([20, 4, 5, 7, 8, 9]));

    let mut suffix = hive.iter_mut_from_raw(key).unwrap();
    assert_eq!(suffix.len(), 6);
    let first = suffix.next().unwrap();
    let last = suffix.next_back().unwrap();
    *first += *last;
    *last = 90;
    assert!(hive.iter().copied().eq([0, 1, 29, 4, 5, 7, 8, 90]));
}

#[test]
fn zero_sized_slots_have_distinct_address_keys() {
    let mut hive = Hive::new();
    let first = hive.insert_raw(());
    let second = hive.insert_raw(());
    assert_ne!(first, second);
    assert_eq!(hive.iter_from_raw(first).unwrap().len(), 2);
    assert_eq!(hive.iter_mut_from_raw(second).unwrap().len(), 1);
    assert_miss(&mut hive, first.wrapping_byte_add(1));
}

use hive::{BlockCapacityLimits, Hive};

#[test]
fn default_blocks_scale_down_for_large_slots() {
    assert_eq!(Hive::<u64>::block_capacity_default_limits().max, 8192);
    let large = Hive::<[u8; 8192]>::block_capacity_default_limits();
    assert!(large.max >= large.min);
    assert!(usize::from(large.max) * 8192 <= 4 * 1024 * 1024);
    let huge = Hive::<[u8; 524288]>::block_capacity_default_limits();
    assert!(Hive::<[u8; 524288]>::try_new(huge).is_ok());
    assert_eq!(Hive::<u64>::new().max_size(), isize::MAX as usize / 10);
}

#[test]
fn hard_limit_accounts_for_layout_padding_and_sentinel() {
    #[repr(align(65536))]
    struct Aligned {
        _byte: u8,
    }
    let max = Hive::<Aligned>::block_capacity_hard_limits().max;
    // On 32-bit, 32,766 slots leave just two bytes for the header
    // after reserving space for the skipfield and its sentinel.
    #[cfg(target_pointer_width = "32")]
    assert_eq!(max, 32_765);
    #[cfg(target_pointer_width = "64")]
    assert_eq!(max, u16::MAX);
    assert!(Hive::<Aligned>::try_new(BlockCapacityLimits::new(max, max)).is_ok());
    if max < u16::MAX {
        assert!(Hive::<Aligned>::try_new(BlockCapacityLimits::new(3, max + 1)).is_err());
    }
}

#[cfg(target_pointer_width = "32")]
#[test]
fn hard_limit_includes_the_group_header() {
    // Three slots and four u16 entries alone fit with five bytes to spare.
    // The header makes even the minimum capacity impossible.
    type Huge = [u8; 715_827_878];
    assert_eq!(Hive::<Huge>::block_capacity_hard_limits().max, 2);
    assert!(Hive::<Huge>::try_new(BlockCapacityLimits::new(3, 3)).is_err());
}

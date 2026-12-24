use hive::{BlockCapacityLimits, Element, Hive};
use std::cell::Cell;
use std::mem::size_of;
use std::panic::{catch_unwind, AssertUnwindSafe};

#[test]
fn handles_are_one_pointer_and_foreign_erasure_returns_ownership() {
    #[repr(align(64))]
    struct Zst;
    assert_eq!(size_of::<Element<'_, String>>(), size_of::<*mut String>());
    assert_eq!(size_of::<Option<Element<'_, Zst>>>(), size_of::<*mut Zst>());

    let mut a = Hive::new();
    let mut b = Hive::new();
    let mut left = a.stable_access();
    let mut right = b.stable_access();
    let mut first = left.insert(Zst);
    let second = right.insert(Zst);
    let address = first.as_mut_ptr();
    assert!(address.is_aligned());
    assert_ne!(first.as_ptr(), second.as_ptr());
    let returned = right.erase(first).unwrap_err();
    assert_eq!(returned.as_ptr(), address);
    assert_eq!(right.len(), 1);
    left.erase(returned).unwrap();
    assert!(left.is_empty());
    right.erase(second).unwrap();
}

#[test]
fn live_borrows_survive_reuse_bulk_growth_and_trimming() {
    fn check<const N: usize>() {
        let limits = BlockCapacityLimits::new(8, 8);
        let mut h = Hive::try_new(limits).unwrap();
        h.extend((0..28u8).map(|i| [i; N]));
        h.retain(|v| matches!(v[0], 3 | 7 | 16 | 18 | 23 | 27));
        let mut v = h.stable_access();
        assert_eq!(v.block_capacity_limits(), limits);
        let mut a = v.insert([40; N]);
        let address = a.as_ptr();
        let b = v.emplace(|| [50; N]);
        let slot = b.as_ptr();
        let r = &mut *a;
        v.erase(b).unwrap();
        let c = v.insert([60; N]);
        assert_eq!(slot, c.as_ptr());
        let shared = c.into_ref();
        let exclusive = v.insert([10; N]).into_mut();
        v.reserve(48);
        assert!(v.capacity() >= v.len() + 48);
        v.trim_capacity_to(32);
        v.insert_many((0..30).map(|i| [i; N]));
        v.extend((0..50).map(|i| [i; N]));
        v.trim_capacity();
        r[0] += shared[0];
        exclusive[0] += r[0];
        assert_eq!(exclusive[0], 110);
        assert_eq!(a.as_ptr(), address);
        assert_eq!(a[0], 100);
        assert_eq!(h.len(), 89);
    }
    check::<1>();
    check::<3>();
    check::<32>();
}

#[test]
fn early_handle_release_keeps_values_and_raw_erase_targets_only_the_old_slot() {
    let mut h = Hive::new();
    let old = h.insert_raw(String::from("old"));
    let mut view = h.stable_access();
    let mut keep = view.insert_with(|s| s.push_str("keep"));
    let value = keep.as_mut();
    // SAFETY: old is still live and has no handle or outstanding references.
    unsafe { view.erase_raw(old) };
    let new = view.insert(String::from("new"));
    assert_eq!(new.as_ptr(), old);
    value.push_str(new.as_ref());
    assert_eq!(keep.as_ref(), "keepnew");
    // Forgetting the handle must not leak the allocation or the stored string.
    let _forgotten = std::mem::ManuallyDrop::new(new);
    assert!(h.iter().map(String::as_str).eq(["new", "keepnew"]));
    assert_eq!(h.get_raw(old).unwrap(), "new");
}

#[test]
fn bulk_and_callback_panics_leave_earlier_handles_usable() {
    let mut h = Hive::new();
    let mut v = h.stable_access();
    let mut first = v.insert(0);
    let result = catch_unwind(AssertUnwindSafe(|| {
        v.insert_many((1..10).inspect(|&i| {
            assert_ne!(i, 5);
            *first += 1;
        }));
    }));
    assert!(result.is_err());
    assert!(catch_unwind(AssertUnwindSafe(|| {
        v.insert_with(|x| {
            *x = 30;
            panic!("after initialization")
        });
    }))
    .is_err());
    *first += 1;
    assert!(h.iter().copied().eq([5, 1, 2, 3, 4, 30]));
}

#[test]
fn unwinding_erase_releases_only_the_consumed_slot() {
    struct Item<'a>(&'a Cell<usize>, bool);
    impl Drop for Item<'_> {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
            assert!(!self.1);
        }
    }
    let drops = Cell::new(0);
    let mut h = Hive::new();
    let mut view = h.stable_access();
    let a = view.insert(Item(&drops, false));
    let b = view.insert(Item(&drops, true));
    let addr = b.as_ptr();
    assert!(catch_unwind(AssertUnwindSafe(|| view.erase(b))).is_err());
    assert_eq!(view.insert(Item(&drops, false)).as_ptr(), addr);
    assert_eq!(a.0.get(), 1);
    drop(h);
    assert_eq!(drops.get(), 3);
}

#[cfg(feature = "pin-init")]
#[test]
fn fallible_initialization_releases_the_failed_slot() {
    use pin_init::{init_from_closure, InitResult, PinUninit};
    let mut h = Hive::<u32>::new();
    let mut view = h.stable_access();
    let first = view.insert(1);
    let result = view.insert_pin_init(init_from_closure(
        |slot: PinUninit<'_, u32>| -> InitResult<'_, u32, ()> { Err(slot.init_err(())) },
    ));
    assert!(result.is_err());
    assert_eq!(view.len(), 1);
    let next = view.insert_pin_init::<_, ()>(2).unwrap();
    assert_eq!(*first + *next, 3);
}

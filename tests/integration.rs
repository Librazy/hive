#![cfg_attr(hive_allocator_gate, feature(allocator_api))]

use hive::allocator::{AllocError, Allocator, Global};
#[cfg(feature = "std")]
use hive::SyncPool;
use hive::{BlockCapacityLimits, Hive, IncompatibleSplice, Pool};
use std::cell::Cell;
#[cfg(feature = "pin-init")]
use std::convert::Infallible;
#[cfg(feature = "pin-init")]
use std::marker::PhantomPinned;
#[cfg(feature = "pin-init")]
use std::pin::Pin;
#[cfg(feature = "pin-init")]
use std::ptr;
use std::rc::Rc;

#[test]
fn failed_group_allocation_preserves_existing_elements() {
    use std::alloc::{alloc, dealloc, Layout};
    use std::ptr::NonNull;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    // The allocator in the header has stricter alignment than the slots.
    #[repr(align(64))]
    #[derive(Clone)]
    struct FailSecondAllocation {
        allocations: Arc<AtomicUsize>,
        deallocations: Arc<AtomicUsize>,
    }

    unsafe impl Allocator for FailSecondAllocation {
        fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
            assert_eq!(layout.align(), 64);
            if self.allocations.fetch_add(1, Ordering::SeqCst) == 1 {
                return Err(AllocError);
            }

            let ptr = NonNull::new(unsafe { alloc(layout) }).ok_or(AllocError)?;
            Ok(NonNull::slice_from_raw_parts(ptr, layout.size()))
        }

        unsafe fn deallocate(&self, ptr: NonNull<u8>, layout: Layout) {
            self.deallocations.fetch_add(1, Ordering::SeqCst);
            unsafe { dealloc(ptr.as_ptr(), layout) };
        }
    }

    let allocations = Arc::new(AtomicUsize::new(0));
    let deallocations = Arc::new(AtomicUsize::new(0));
    let allocator = FailSecondAllocation {
        allocations: allocations.clone(),
        deallocations: deallocations.clone(),
    };
    let mut hive = Hive::<u32, _>::try_new_in(allocator, BlockCapacityLimits::new(3, 3)).unwrap();
    hive.extend(1..=3);
    assert_eq!(allocations.load(Ordering::SeqCst), 1);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        hive.insert(4);
    }));

    assert!(result.is_err());
    assert_eq!(hive.capacity(), 3);
    assert!(hive.iter().copied().eq(1..=3));
    assert_eq!(deallocations.load(Ordering::SeqCst), 0);
    drop(hive);
    assert_eq!(allocations.load(Ordering::SeqCst), 2);
    assert_eq!(deallocations.load(Ordering::SeqCst), 1);
}

#[cfg(feature = "pin-init")]
use pin_init::{init_from_closure, InitResult, PinUninit};

#[test]
fn test_new_empty() {
    let h: Hive<i32> = Hive::new();
    assert!(h.is_empty());
    assert_eq!(h.len(), 0);
}

#[test]
fn test_insert_one() {
    let mut h = Hive::new();
    h.insert(42);
    assert!(!h.is_empty());
    assert_eq!(h.len(), 1);
}

#[test]
fn test_insert_with_uninit() {
    let mut h = Hive::new();
    let ptr = unsafe {
        h.insert_with_uninit_raw(|slot| {
            slot.write(String::from("hello"));
        })
    };

    assert_eq!(h.len(), 1);
    unsafe {
        assert_eq!(&*ptr, "hello");
    }
}

#[test]
fn test_insert_with_uninit_mut() {
    let mut h = Hive::new();
    let ptr = unsafe {
        h.insert_with_uninit_raw_mut(|slot| {
            slot.write(41);
        })
    };

    unsafe {
        *ptr += 1;
    }
    assert_eq!(h.iter().next(), Some(&42));
}

#[cfg(feature = "pin-init")]
struct NeedPin {
    address: *const NeedPin,
    value: i32,
    _pinned: PhantomPinned,
}

#[cfg(feature = "pin-init")]
impl NeedPin {
    fn new(value: i32) -> impl pin_init::Init<Self, Infallible> {
        init_from_closure(
            move |mut this: PinUninit<'_, Self>| -> InitResult<'_, Self, Infallible> {
                let ptr = this.get_mut().as_mut_ptr();
                unsafe {
                    ptr::addr_of_mut!((*ptr).address).write(ptr);
                    ptr::addr_of_mut!((*ptr).value).write(value);
                    ptr::addr_of_mut!((*ptr)._pinned).write(PhantomPinned);
                    Ok(this.init_ok())
                }
            },
        )
    }

    fn verify(self: Pin<&Self>) {
        assert!(ptr::eq(&*self, self.address));
    }
}

#[cfg(feature = "pin-init")]
impl Drop for NeedPin {
    fn drop(&mut self) {
        assert!(ptr::eq(self, self.address));
    }
}

#[cfg(feature = "pin-init")]
#[test]
fn test_insert_pin_init() {
    let mut h = Hive::new();
    let ptr = h
        .insert_pin_init_raw(init_from_closure(
            |mut slot: PinUninit<'_, i32>| -> InitResult<'_, i32, Infallible> {
                slot.get_mut().write(7);
                unsafe { Ok(slot.init_ok()) }
            },
        ))
        .unwrap();

    assert_eq!(h.len(), 1);
    assert_eq!(unsafe { *ptr }, 7);
}

#[cfg(feature = "pin-init")]
#[test]
fn test_insert_pin_init_mut() {
    let mut h = Hive::new();
    let ptr = h.insert_pin_init_raw_mut::<_, Infallible>(41).unwrap();

    unsafe {
        *ptr += 1;
    }

    assert_eq!(h.iter().next(), Some(&42));
}

#[cfg(feature = "pin-init")]
#[test]
fn test_insert_pin_init_error_leaves_hive_unchanged() {
    let mut h = Hive::new();
    h.insert(1);

    let result = h.insert_pin_init(init_from_closure(
        |this: PinUninit<'_, i32>| -> InitResult<'_, i32, &'static str> {
            Err(this.init_err("failed"))
        },
    ));

    assert_eq!(result, Err("failed"));
    assert_eq!(h.len(), 1);
    assert_eq!(h.iter().copied().collect::<Vec<_>>(), vec![1]);
}

#[cfg(feature = "pin-init")]
#[test]
fn test_insert_pin_init_error_preserves_first_live_slot() {
    let mut hive = Hive::try_new(BlockCapacityLimits::new(3, 3)).unwrap();
    let first = hive.insert_raw(1);
    let second = hive.insert_raw(2);
    hive.insert(3);
    unsafe {
        hive.erase_raw(first);
        hive.erase_raw(second);
    }

    let result = hive.insert_pin_init(init_from_closure(
        |slot: PinUninit<'_, i32>| -> InitResult<'_, i32, &'static str> {
            Err(slot.init_err("failed"))
        },
    ));

    assert_eq!(result, Err("failed"));
    assert_eq!(hive.len(), 1);
    assert_eq!(hive.iter().copied().collect::<Vec<_>>(), [3]);
    assert_eq!(hive.insert_raw(4), first);
    assert_eq!(hive.insert_raw(5), second);
    assert_eq!(hive.iter().copied().collect::<Vec<_>>(), [4, 5, 3]);
}

#[cfg(feature = "pin-init")]
#[test]
fn test_insert_pin_init_error_after_writing_erased_slot() {
    let mut hive = Hive::try_new(BlockCapacityLimits::new(5, 5)).unwrap();
    let slots: Vec<_> = (0..5u64).map(|value| hive.insert_raw(value)).collect();
    unsafe {
        hive.erase_raw(slots[1]);
        hive.erase_raw(slots[3]);
    }

    let error = hive.insert_pin_init(init_from_closure(
        |mut slot: PinUninit<'_, u64>| -> InitResult<'_, u64, &'static str> {
            slot.get_mut().write(0);
            Err(slot.init_err("failed"))
        },
    ));
    assert_eq!(error, Err("failed"));
    assert_eq!(hive.iter().copied().collect::<Vec<_>>(), [0, 2, 4]);
    assert_eq!(hive.insert_raw(30), slots[3]);
    assert_eq!(hive.insert_raw(10), slots[1]);
    assert_eq!(hive.iter().copied().collect::<Vec<_>>(), [0, 10, 2, 30, 4]);
}

#[cfg(all(feature = "pin-init", panic = "unwind", not(miri)))]
#[test]
fn test_pin_initializer_unwind_aborts() {
    const CHILD: &str = "HIVE_TEST_PIN_INIT_UNWIND_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let _ = std::panic::catch_unwind(|| {
            let mut hive = Hive::<i32>::new();
            let _ = hive.insert_pin_init(init_from_closure(
                |_: PinUninit<'_, i32>| -> InitResult<'_, i32, Infallible> {
                    panic!("initializer panic");
                },
            ));
        });
        return;
    }

    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .current_dir(std::env::temp_dir())
        .env(CHILD, "1")
        .args([
            "--exact",
            "test_pin_initializer_unwind_aborts",
            "--nocapture",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("pin initializer unwound"));
}

#[cfg(feature = "pin-init")]
#[test]
fn test_insert_pin_init_reuses_erased_slot() {
    let mut h = Hive::new();
    h.insert(1);
    let erased = h.insert_raw(2);
    h.insert(3);
    unsafe {
        h.erase_raw(erased);
    }

    let inserted = h.insert_pin_init_raw::<_, Infallible>(4).unwrap();

    assert_eq!(inserted, erased);
    let mut vals: Vec<i32> = h.iter().copied().collect();
    vals.sort();
    assert_eq!(vals, vec![1, 3, 4]);
}

#[test]
fn test_emplace() {
    let mut h = Hive::new();
    let ptr = h.emplace_raw(|| String::from("hello"));

    assert_eq!(h.len(), 1);
    assert_eq!(h.get_raw(ptr).unwrap(), "hello");
}

#[test]
fn test_emplace_mut() {
    let mut h = Hive::new();
    let ptr = h.emplace_raw_mut(|| 41);

    unsafe {
        *ptr += 1;
    }

    assert_eq!(h.iter().next(), Some(&42));
}

#[test]
fn test_emplace_panic_leaves_hive_unchanged() {
    let mut h = Hive::new();
    h.insert(1);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        h.emplace_raw(|| -> i32 { panic!("construction failed") });
    }));

    assert!(result.is_err());
    assert_eq!(h.len(), 1);
    assert_eq!(h.iter().copied().collect::<Vec<_>>(), vec![1]);
}

#[test]
fn test_insert_with_default_initialized_slot() {
    let mut h = Hive::new();
    let ptr = h.insert_with_raw(|value: &mut String| {
        value.push_str("built in place");
    });

    assert_eq!(h.len(), 1);
    assert_eq!(h.get_raw(ptr).unwrap(), "built in place");
}

#[test]
fn test_insert_with_mut_default_initialized_slot() {
    let mut h = Hive::new();
    let ptr = h.insert_with_raw_mut(|value: &mut Vec<i32>| {
        value.extend([1, 2, 3]);
    });

    unsafe {
        (*ptr).push(4);
    }

    assert_eq!(h.iter().next().unwrap(), &vec![1, 2, 3, 4]);
}

#[test]
fn test_insert_with_panic_leaves_default_value_inserted() {
    let mut h = Hive::new();

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        h.insert_with(|value: &mut Vec<i32>| {
            value.push(1);
            panic!("initialization failed");
        });
    }));

    assert!(result.is_err());
    assert_eq!(h.len(), 1);
    assert_eq!(h.iter().next().unwrap(), &vec![1]);
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct PanicDefault(i32);

impl Default for PanicDefault {
    fn default() -> Self {
        panic!("default failed")
    }
}

#[test]
fn test_insert_with_default_panic_leaves_empty_hive_unchanged() {
    let mut h = Hive::<PanicDefault>::new();

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        h.insert_with(|_| {});
    }));

    assert!(result.is_err());
    assert_eq!(h.len(), 0);
    assert!(h.is_empty());
}

#[test]
fn test_insert_with_default_panic_leaves_tail_append_unchanged() {
    let mut h = Hive::new();
    h.insert(PanicDefault(1));

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        h.insert_with(|_| {});
    }));

    assert!(result.is_err());
    assert_eq!(h.len(), 1);
    assert_eq!(h.iter().copied().collect::<Vec<_>>(), vec![PanicDefault(1)]);
}

#[test]
fn test_insert_with_default_panic_leaves_erased_slot_reusable() {
    let mut h = Hive::new();
    let erased = h.insert_raw(PanicDefault(1));
    h.insert(PanicDefault(2));

    unsafe {
        h.erase_raw(erased);
    }

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        h.insert_with(|_| {});
    }));

    assert!(result.is_err());
    assert_eq!(h.len(), 1);

    h.insert(PanicDefault(3));
    let mut values = h.iter().copied().collect::<Vec<_>>();
    values.sort();
    assert_eq!(values, vec![PanicDefault(2), PanicDefault(3)]);
}

#[test]
fn test_insert_with_default_panic_leaves_full_tail_unchanged() {
    let mut h = Hive::try_new(BlockCapacityLimits::new(3, 3)).unwrap();
    h.insert(PanicDefault(1));
    h.insert(PanicDefault(2));
    h.insert(PanicDefault(3));

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        h.insert_with(|_| {});
    }));

    assert!(result.is_err());
    assert_eq!(h.len(), 3);
    assert_eq!(
        h.iter().copied().collect::<Vec<_>>(),
        vec![PanicDefault(1), PanicDefault(2), PanicDefault(3),]
    );
}

#[test]
fn test_iter_single() {
    let mut h = Hive::new();
    h.insert(42);
    assert_eq!(h.iter().next(), Some(&42));
}

#[test]
fn test_iter_multiple() {
    let mut h = Hive::new();
    for i in 0..100 {
        h.insert(i);
    }
    let sum: i32 = h.iter().sum();
    assert_eq!(sum, 4950);
}

#[test]
fn test_double_ended_iter() {
    let mut h = Hive::new();
    for i in 0..10 {
        h.insert(i);
    }
    let fwd: Vec<i32> = h.iter().copied().collect();
    assert_eq!(fwd, vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);

    let rev: Vec<i32> = h.iter().rev().copied().collect();
    assert_eq!(rev, vec![9, 8, 7, 6, 5, 4, 3, 2, 1, 0]);

    let mut it = h.iter();
    assert_eq!(it.next(), Some(&0));
    assert_eq!(it.next_back(), Some(&9));
    assert_eq!(it.next(), Some(&1));
    assert_eq!(it.next_back(), Some(&8));
    assert_eq!(it.next(), Some(&2));
    assert_eq!(it.next_back(), Some(&7));
}

#[test]
fn test_next_back_single_element() {
    let mut h = Hive::new();
    h.insert(42);
    assert_eq!(h.iter().next_back(), Some(&42));
}

#[test]
fn test_erase_basic() {
    let mut h = Hive::new();
    let r0 = h.insert_raw(42);
    let _r1 = h.insert_raw(99);
    assert_eq!(h.len(), 2);

    unsafe {
        h.erase_raw(r0);
    }
    assert_eq!(h.len(), 1);

    let vals: Vec<i32> = h.iter().copied().collect();
    assert_eq!(vals, vec![99]);
}

#[test]
fn test_erase_from_middle() {
    let mut h = Hive::new();
    h.insert(1);
    let r2 = h.insert_raw(2);
    h.insert(3);

    unsafe {
        h.erase_raw(r2);
    }

    let mut sorted: Vec<i32> = h.iter().copied().collect();
    sorted.sort();
    assert_eq!(sorted, vec![1, 3]);
}

#[test]
fn test_insert_after_erase() {
    let mut h = Hive::new();
    h.insert(1);
    let r2 = h.insert_raw(2);
    h.insert(3);

    unsafe {
        h.erase_raw(r2);
    }
    h.insert(4);

    assert_eq!(h.len(), 3);
    let mut sorted: Vec<i32> = h.iter().copied().collect();
    sorted.sort();
    assert_eq!(sorted, vec![1, 3, 4]);
}

#[test]
fn test_insert_with_uninit_reuses_erased_slot() {
    let mut h = Hive::new();
    h.insert(1);
    let erased = h.insert_raw(2);
    h.insert(3);
    unsafe {
        h.erase_raw(erased);
    }

    let inserted = unsafe {
        h.insert_with_uninit_raw(|slot| {
            slot.write(4);
        })
    };

    assert_eq!(inserted, erased);
    let mut vals: Vec<i32> = h.iter().copied().collect();
    vals.sort();
    assert_eq!(vals, vec![1, 3, 4]);
}

#[test]
fn test_erase_all_one_by_one() {
    let mut h = Hive::new();
    let refs: Vec<*const i32> = (0..100).map(|i| h.insert_raw(i)).collect();

    for r in &refs {
        unsafe {
            h.erase_raw(*r);
        }
    }
    assert!(h.is_empty());
}

#[test]
fn test_insert_after_empty_reuses_reserved_capacity() {
    let mut h = Hive::new();
    let ptr = h.insert_raw(1);
    let cap = h.capacity();
    unsafe {
        h.erase_raw(ptr);
    }
    assert_eq!(h.len(), 0);
    h.insert(2);
    assert_eq!(h.capacity(), cap);
    assert_eq!(h.iter().next(), Some(&2));
}

#[test]
fn test_clear() {
    let mut h = Hive::new();
    for i in 0..50 {
        h.insert(i);
    }
    h.clear();
    assert!(h.is_empty());
    h.insert(42);
    assert_eq!(h.len(), 1);
}

#[test]
fn test_reserve() {
    let mut h: Hive<i32> = Hive::new();
    h.reserve(100);
    assert!(h.capacity() >= 100);
    for i in 0..100 {
        h.insert(i);
    }
    assert_eq!(h.len(), 100);
}

#[test]
fn test_with_capacity() {
    let mut h: Hive<i32> = Hive::with_capacity(200);
    assert!(h.capacity() >= 200);
    for i in 0..200 {
        h.insert(i);
    }
    assert_eq!(h.len(), 200);
}

#[test]
fn test_block_capacity_limit_apis() {
    let defaults = Hive::<i32>::block_capacity_default_limits();
    assert!(defaults.min >= 8);
    assert!(defaults.min <= defaults.max);
    assert_eq!(defaults.max, 8192);
    assert_eq!(Hive::<i32>::block_capacity_hard_limits().min, 3);
    assert_eq!(Hive::<i32>::block_capacity_hard_limits().max, u16::MAX);

    let h = Hive::<i32>::try_new(BlockCapacityLimits::new(4, 16)).unwrap();
    assert_eq!(h.block_capacity_limits(), BlockCapacityLimits::new(4, 16));

    assert!(Hive::<i32>::try_new(BlockCapacityLimits::new(2, 16)).is_err());
    assert!(Hive::<i32>::try_new(BlockCapacityLimits::new(16, 4)).is_err());
    assert!(Hive::<u8>::try_new(BlockCapacityLimits::new(4, 256)).is_err());
    assert_eq!(Hive::<u8>::block_capacity_hard_limits().max, 255);
    assert_eq!(Hive::<u8>::block_capacity_default_limits().max, 255);
    assert_eq!(Hive::<u64>::block_capacity_default_limits().max, 8192);

    assert_eq!(Hive::<[u8; 16]>::block_capacity_hard_limits().max, u16::MAX);
    assert_eq!(Hive::<[u8; 16]>::block_capacity_default_limits().max, 8192);
    assert!(Hive::<[u8; 16]>::try_new(BlockCapacityLimits::new(4, 8192)).is_ok());
}

#[test]
fn reserve_rejects_impossible_counts_before_allocating() {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::{alloc::Layout, ptr::NonNull};

    // Bound the test even if reserve regresses to allocating in a loop.
    #[derive(Clone)]
    struct Reject<'a>(&'a Cell<usize>);
    unsafe impl Allocator for Reject<'_> {
        fn allocate(&self, _: Layout) -> Result<NonNull<[u8]>, AllocError> {
            self.0.set(self.0.get() + 1);
            Err(AllocError)
        }
        unsafe fn deallocate(&self, _: NonNull<u8>, _: Layout) {
            unreachable!()
        }
    }
    let calls = Cell::new(0);
    let mut hive = Hive::<u64, _>::new_in(Reject(&calls));
    for n in [usize::MAX, hive.max_size() + 1] {
        assert!(catch_unwind(AssertUnwindSafe(|| hive.reserve(n))).is_err());
        assert_eq!(hive.capacity(), 0);
    }
    assert_eq!(calls.get(), 0);
}

#[test]
fn test_max_size_and_allocator_access() {
    let h: Hive<i32> = Hive::new();
    assert!(h.max_size() > 0);
    let _ = h.get_allocator();
}

#[test]
fn test_reshape_updates_limits_and_preserves_values() {
    let mut h = Hive::<i32>::try_new(BlockCapacityLimits::new(4, 16)).unwrap();
    for i in 0..40 {
        h.insert(i);
    }

    h.reshape(BlockCapacityLimits::new(8, 32)).unwrap();
    assert_eq!(h.block_capacity_limits(), BlockCapacityLimits::new(8, 32));
    assert_eq!(h.len(), 40);

    let mut vals: Vec<i32> = h.iter().copied().collect();
    vals.sort();
    assert_eq!(vals, (0..40).collect::<Vec<_>>());
}

#[test]
fn test_reshape_rejects_invalid_limits() {
    let mut h = Hive::<i32>::new();
    assert!(h.reshape(BlockCapacityLimits::new(1, 8)).is_err());
    assert_eq!(
        h.block_capacity_limits(),
        Hive::<i32>::block_capacity_default_limits()
    );
}

#[test]
fn test_large_reserve_uses_max_capacity_blocks() {
    let mut h: Hive<i32> = Hive::new();
    h.reserve(70_000);
    assert!(h.capacity() >= 70_000);
    assert!(h.capacity() < 80_000);
}

#[test]
fn test_clone() {
    let mut h = Hive::new();
    for i in 0..50 {
        h.insert(i);
    }
    let h2 = h.clone();
    assert_eq!(h.len(), h2.len());
    let mut v1: Vec<i32> = h.iter().copied().collect();
    let mut v2: Vec<i32> = h2.iter().copied().collect();
    v1.sort();
    v2.sort();
    assert_eq!(v1, v2);
}

#[test]
fn test_from_iterator() {
    let h: Hive<i32> = (0..50).collect();
    assert_eq!(h.len(), 50);
    let mut v: Vec<i32> = h.iter().copied().collect();
    v.sort();
    assert_eq!(v, (0..50).collect::<Vec<_>>());
}

#[test]
fn test_extend() {
    let mut h = Hive::new();
    h.extend(0..30);
    assert_eq!(h.len(), 30);
    h.extend(30..60);
    assert_eq!(h.len(), 60);
}

#[test]
fn test_retain_even() {
    let mut h = Hive::new();
    for i in 0..20 {
        h.insert(i);
    }
    h.retain(|&x| x % 2 == 0);
    let vals: Vec<i32> = h.iter().copied().collect();
    for v in &vals {
        assert!(v % 2 == 0);
    }
}

#[test]
fn test_retain_all() {
    let mut h = Hive::new();
    for i in 0..50 {
        h.insert(i);
    }
    h.retain(|_| true);
    assert_eq!(h.len(), 50);
}

#[test]
fn test_retain_none() {
    let mut h = Hive::new();
    for i in 0..50 {
        h.insert(i);
    }
    h.retain(|_| false);
    assert!(h.is_empty());
}

#[test]
fn test_sort() {
    let mut h = Hive::new();
    for i in (0..100).rev() {
        h.insert(i);
    }
    h.sort();
    let vals: Vec<i32> = h.iter().copied().collect();
    for w in vals.windows(2) {
        assert!(w[0] <= w[1]);
    }
}

#[test]
fn test_sort_preserves_element_locations() {
    let mut h = Hive::new();
    let p1 = h.insert_raw(3) as *mut i32;
    let p2 = h.insert_raw(1) as *mut i32;
    let p3 = h.insert_raw(2) as *mut i32;
    let ptrs = [p1, p2, p3];

    h.sort();

    let live_ptrs: Vec<*const i32> = h.iter().map(|v| v as *const i32).collect();
    for ptr in ptrs {
        assert!(live_ptrs.contains(&(ptr as *const i32)));
    }
    assert_eq!(h.iter().copied().collect::<Vec<_>>(), vec![1, 2, 3]);
}

#[test]
fn test_sort_by_desc() {
    let mut h = Hive::new();
    for i in 0..100 {
        h.insert(i);
    }
    h.sort_by(|a, b| b.cmp(a));
    let vals: Vec<i32> = h.iter().copied().collect();
    for w in vals.windows(2) {
        assert!(w[0] >= w[1]);
    }
}

#[test]
fn test_sort_by_panic_leaves_hive_valid() {
    let drops = Rc::new(Cell::new(0));

    #[derive(Debug)]
    struct Tracked {
        value: i32,
        drops: Rc<Cell<usize>>,
    }

    impl Drop for Tracked {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
        }
    }

    let mut h = Hive::new();
    let ptrs: Vec<*const Tracked> = (0..16)
        .rev()
        .map(|value| {
            h.insert_raw(Tracked {
                value,
                drops: drops.clone(),
            })
        })
        .collect();

    let mut comparisons = 0;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        h.sort_by(|a, b| {
            comparisons += 1;
            if comparisons == 5 {
                panic!("comparator failed");
            }
            a.value.cmp(&b.value)
        });
    }));

    assert!(result.is_err());
    assert_eq!(h.len(), 16);
    assert_eq!(drops.get(), 0);
    for ptr in ptrs {
        assert!(h.get_raw(ptr).is_some());
    }
    let mut vals: Vec<i32> = h.iter().map(|v| v.value).collect();
    vals.sort();
    assert_eq!(vals, (0..16).collect::<Vec<_>>());

    drop(h);
    assert_eq!(drops.get(), 16);
}

#[test]
fn test_stable_references() {
    let mut h = Hive::new();
    let r1 = h.insert_raw(10);
    let r2 = h.insert_raw(20);
    let r3 = h.insert_raw(30);

    for i in 0..1000 {
        h.insert(i);
    }

    unsafe {
        assert_eq!(*r1, 10);
        assert_eq!(*r2, 20);
        assert_eq!(*r3, 30);
    }
}

#[test]
fn test_iter_mut() {
    let mut h = Hive::new();
    for i in 0..10 {
        h.insert(i);
    }
    for val in h.iter_mut() {
        *val *= 2;
    }
    let mut vals: Vec<i32> = h.iter().copied().collect();
    vals.sort();
    assert_eq!(vals, vec![0, 2, 4, 6, 8, 10, 12, 14, 16, 18]);
}

#[test]
fn test_into_iter() {
    let mut h = Hive::new();
    for i in 0..50 {
        h.insert(i);
    }
    let vals: Vec<i32> = h.into_iter().collect();
    assert_eq!(vals.len(), 50);
}

#[test]
fn test_into_iter_drops_remaining_elements() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_COUNT: AtomicUsize = AtomicUsize::new(0);

    struct DropCounter;
    impl Drop for DropCounter {
        fn drop(&mut self) {
            DROP_COUNT.fetch_add(1, Ordering::SeqCst);
        }
    }

    DROP_COUNT.store(0, Ordering::SeqCst);
    {
        let mut h = Hive::new();
        for _ in 0..10 {
            h.insert(DropCounter);
        }
        let mut iter = h.into_iter();
        let _ = iter.next();
    }
    assert_eq!(DROP_COUNT.load(Ordering::SeqCst), 10);
}

#[test]
fn test_exact_size() {
    let mut h = Hive::new();
    for i in 0..30 {
        h.insert(i);
    }
    assert_eq!(h.iter().len(), 30);
}

#[test]
fn test_drop_non_trivial() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROP_COUNT: AtomicUsize = AtomicUsize::new(0);

    #[derive(Debug)]
    struct DropCounter {
        _val: i32,
    }
    impl Drop for DropCounter {
        fn drop(&mut self) {
            DROP_COUNT.fetch_add(1, Ordering::SeqCst);
        }
    }

    DROP_COUNT.store(0, Ordering::SeqCst);
    {
        let mut h: Hive<DropCounter> = Hive::new();
        for i in 0..100 {
            h.insert(DropCounter { _val: i });
        }
    }
    assert_eq!(DROP_COUNT.load(Ordering::SeqCst), 100);
}

#[test]
fn test_stress_insert_erase() {
    for _ in 0..10 {
        let mut h = Hive::new();
        let mut refs = Vec::new();

        for i in 0..2000 {
            let r = h.insert_raw(i);
            refs.push(r);
        }

        for r in &refs {
            unsafe {
                h.erase_raw(*r);
            }
        }
        assert!(h.is_empty());
    }
}

#[test]
fn test_alternating_erase() {
    let mut h = Hive::new();
    let refs: Vec<*const i32> = (0..500).map(|i| h.insert_raw(i)).collect();

    for i in (0..500).step_by(2) {
        unsafe {
            h.erase_raw(refs[i]);
        }
    }

    assert_eq!(h.len(), 250);
    let mut vals: Vec<i32> = h.iter().copied().collect();
    vals.sort();
    let expected: Vec<i32> = (1..500).step_by(2).collect();
    assert_eq!(vals, expected);
}

#[test]
fn test_erase_and_reinsert_reuse() {
    let mut h = Hive::new();
    let refs: Vec<*const i32> = (0..200).map(|i| h.insert_raw(i)).collect();

    // Erase every 3rd
    for i in (0..200).step_by(3) {
        unsafe {
            h.erase_raw(refs[i]);
        }
    }

    // Re-insert new values (should reuse erased slots)
    for i in 1000..1100 {
        h.insert(i);
    }

    use std::collections::HashSet;
    let vals: HashSet<i32> = h.iter().copied().collect();
    for i in 0..200 {
        if i % 3 != 0 {
            assert!(vals.contains(&i), "missing {i}");
        }
    }
    for i in 1000..1100 {
        assert!(vals.contains(&i), "missing {i}");
    }
}

#[test]
fn test_reinsert_inside_merged_skipblock() {
    let mut h = Hive::new();
    let refs: Vec<*const i32> = (0..8).map(|i| h.insert_raw(i)).collect();

    unsafe {
        h.erase_raw(refs[2]);
    }
    unsafe {
        h.erase_raw(refs[4]);
    }
    unsafe {
        h.erase_raw(refs[3]);
    }

    h.insert(100);
    h.insert(101);

    let mut vals: Vec<i32> = h.iter().copied().collect();
    vals.sort();
    assert_eq!(vals, vec![0, 1, 5, 6, 7, 100, 101]);
}

#[test]
fn test_small_type_u8() {
    let mut h = Hive::new();
    for i in 0u8..100 {
        h.insert(i);
    }
    assert_eq!(h.len(), 100);
    let mut vals: Vec<u8> = h.iter().copied().collect();
    vals.sort();
    assert_eq!(vals, (0u8..100).collect::<Vec<_>>());
}

#[test]
fn test_small_type_reuse_near_u8_capacity_limit() {
    let mut h = Hive::try_new(BlockCapacityLimits::new(255, 255)).unwrap();
    let refs: Vec<*const u8> = (0..255).map(|i| h.insert_raw(i as u8)).collect();

    for &ptr in refs.iter().skip(100) {
        unsafe {
            h.erase_raw(ptr);
        }
    }

    let reused: Vec<*const u8> = (0..155).map(|i| h.insert_raw(i as u8)).collect();

    assert_eq!(reused.first().copied(), Some(refs[100]));
    assert_eq!(reused.last().copied(), Some(refs[254]));
    assert_eq!(h.len(), 255);
}

#[test]
fn test_rev_iter() {
    let mut h = Hive::new();
    for i in 0..5 {
        h.insert(i);
    }
    let rev: Vec<i32> = h.iter().rev().copied().collect();
    assert_eq!(rev, vec![4, 3, 2, 1, 0]);
}

#[test]
fn test_nth() {
    let mut h = Hive::new();
    for i in 0..100 {
        h.insert(i);
    }
    assert_eq!(h.iter().copied().nth(50), Some(50));
    assert_eq!(h.iter().copied().nth(99), Some(99));
    assert_eq!(h.iter().copied().nth(100), None);
}

#[test]
fn test_fused() {
    let mut h = Hive::new();
    h.insert(1);
    let mut it = h.iter();
    assert_eq!(it.next(), Some(&1));
    for _ in 0..5 {
        assert_eq!(it.next(), None);
    }
}

#[test]
fn test_last() {
    let mut h = Hive::new();
    h.insert(1);
    h.insert(2);
    h.insert(3);
    assert_eq!(h.iter().next_back(), Some(&3));
}

#[test]
fn test_default() {
    let h: Hive<i32> = Default::default();
    assert!(h.is_empty());
}

#[test]
fn test_debug() {
    let mut h = Hive::new();
    h.insert(1);
    h.insert(2);
    let s = format!("{h:?}");
    assert!(s.contains('1'));
    assert!(s.contains('2'));
}

#[test]
fn test_trim_capacity() {
    let mut h: Hive<i32> = Hive::new();
    h.reserve(500);
    let cap_before = h.capacity();
    h.trim_capacity();
    assert!(h.capacity() <= cap_before);
}

#[test]
fn test_trim_capacity_to() {
    let mut h: Hive<i32> = Hive::new();
    h.reserve(500);
    let cap_before = h.capacity();
    h.trim_capacity_to(100);
    assert!(h.capacity() <= cap_before);
    assert!(h.capacity() >= 100 || h.capacity() == 0);
}

#[test]
fn test_trim_capacity_to_at_or_below_len() {
    for target in [0, 1] {
        let mut hive = Hive::try_new(BlockCapacityLimits::new(3, 3)).unwrap();
        hive.reserve(12);
        let ptr = hive.insert_raw(7);
        hive.trim_capacity_to(target);
        assert_eq!(hive.capacity(), 3);
        assert_eq!(hive.get_raw(ptr), Some(&7));
    }
}

#[test]
fn test_reshape_empty_preallocated_hive_applies_new_limits() {
    let limits = BlockCapacityLimits::new(3, 3);
    let mut source = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    source.reserve(8);
    source.reshape(limits).unwrap();
    source.insert(42);
    assert_eq!(source.capacity(), 3);

    let mut destination = Hive::try_new(limits).unwrap();
    destination.splice(&mut source).unwrap();
    assert_eq!(destination.iter().copied().collect::<Vec<_>>(), [42]);
}

#[test]
fn test_get_and_iter_from_pointer() {
    let mut h = Hive::new();
    let p1 = h.insert_raw(1);
    let p2 = h.insert_raw(2);
    h.insert(3);

    assert_eq!(h.get_raw(p2), Some(&2));
    assert_eq!(
        h.iter_from_raw(p2).unwrap().copied().collect::<Vec<_>>(),
        vec![2, 3]
    );

    unsafe {
        h.erase_raw(p1);
    }
    assert_eq!(h.get_raw(p1), None);
}

#[test]
fn test_get_mut_and_iter_mut_from_pointer() {
    let mut h = Hive::new();
    h.insert(1);
    let p2 = h.insert_raw(2);
    h.insert(3);

    *h.get_raw_mut(p2).unwrap() = 20;
    for value in h.iter_mut_from_raw(p2).unwrap() {
        *value += 1;
    }

    assert_eq!(h.iter().copied().collect::<Vec<_>>(), vec![1, 21, 4]);
}

#[test]
fn test_lookup_rejects_unconstructed_slots_after_group_reuse() {
    let mut hive = Hive::try_new(BlockCapacityLimits::new(3, 3)).unwrap();
    let first = hive.insert_raw(1);
    let second = hive.insert_raw(2);
    hive.clear();
    assert_eq!(hive.insert_raw(3), first);
    assert_eq!(hive.get_raw(first), Some(&3));
    assert_eq!(hive.get_raw(second), None);
    assert_eq!(hive.get_raw_mut(second), None);
    assert!(hive.iter_from_raw(second).is_none());
    assert!(hive.iter_mut_from_raw(second).is_none());
    assert_eq!(hive.insert_raw(4), second);
    assert_eq!(hive.get_raw(second), Some(&4));
}

#[test]
fn test_assign_and_assign_from_iter() {
    let mut h = Hive::new();
    h.extend(0..10);
    h.assign(3, 7);
    assert_eq!(h.iter().copied().collect::<Vec<_>>(), vec![7, 7, 7]);

    h.assign_from_iter([1, 2, 3, 4]);
    assert_eq!(h.iter().copied().collect::<Vec<_>>(), vec![1, 2, 3, 4]);
}

#[test]
fn test_insert_many() {
    let mut h = Hive::new();
    h.insert(1);
    h.insert_many([2, 3, 4]);
    assert_eq!(h.iter().copied().collect::<Vec<_>>(), vec![1, 2, 3, 4]);
}

#[test]
fn test_unique() {
    let mut h = Hive::new();
    h.extend([1, 1, 2, 2, 2, 3, 1, 1]);
    assert_eq!(h.unique(), 4);
    assert_eq!(h.iter().copied().collect::<Vec<_>>(), vec![1, 2, 3, 1]);
}

#[test]
fn test_unique_by() {
    let mut h = Hive::new();
    h.extend([1, 3, 4, 6, 7]);
    assert_eq!(h.unique_by(|a, b| a % 2 == b % 2), 2);
    assert_eq!(h.iter().copied().collect::<Vec<_>>(), vec![1, 4, 7]);
}

#[test]
fn test_pool_insert_returns_mutable_guard() {
    let pool = Pool::new();
    let mut value = pool.insert(41);

    *value += 1;

    assert_eq!(*value, 42);
    assert_eq!(pool.len(), 1);
    assert!(!pool.is_empty());
}

#[test]
fn test_pool_emplace_returns_mutable_guard() {
    let pool = Pool::new();
    let mut value = pool.emplace(|| String::from("hello"));

    value.push_str(" pool");

    assert_eq!(&*value, "hello pool");
    assert_eq!(pool.len(), 1);
}

#[test]
fn test_pool_emplace_panic_leaves_pool_unchanged() {
    let pool = Pool::new();
    let value = pool.insert(1);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pool.emplace(|| -> i32 { panic!("construction failed") });
    }));

    assert!(result.is_err());
    assert_eq!(*value, 1);
    assert_eq!(pool.len(), 1);
}

#[test]
fn test_pool_insert_with_default_initialized_slot() {
    let pool = Pool::new();
    let value = pool.insert_with(|value: &mut String| {
        value.push_str("pool value");
    });

    assert_eq!(&*value, "pool value");
    assert_eq!(pool.len(), 1);
}

#[test]
fn test_pool_insert_with_panic_erases_default_value() {
    let pool = Pool::new();
    let value = pool.insert(1);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pool.insert_with(|candidate: &mut i32| {
            *candidate = 2;
            panic!("initialization failed");
        });
    }));

    assert!(result.is_err());
    assert_eq!(*value, 1);
    assert_eq!(pool.len(), 1);
}

#[test]
fn test_pool_allows_multiple_live_guards_and_insertions() {
    let pool = Pool::new();
    let mut first = pool.insert(String::from("first"));
    let mut second = pool.insert(String::from("second"));

    first.push_str(" value");
    second.push_str(" value");
    let third = pool.insert(String::from("third"));

    assert_eq!(&*first, "first value");
    assert_eq!(&*second, "second value");
    assert_eq!(&*third, "third");
    assert_eq!(pool.len(), 3);
}

#[test]
fn test_pool_guard_erases_on_drop() {
    let pool = Pool::new();
    let first = pool.insert(1);
    let second = pool.insert(2);
    assert_eq!(pool.len(), 2);

    drop(first);
    assert_eq!(pool.len(), 1);

    drop(second);
    assert!(pool.is_empty());
}

#[test]
fn test_pool_reuses_erased_slot() {
    let pool = Pool::with_capacity(1);
    let first = pool.insert(1);
    let first_addr = (&*first) as *const i32 as usize;

    drop(first);
    let second = pool.insert(2);
    let second_addr = (&*second) as *const i32 as usize;

    assert_eq!(*second, 2);
    assert_eq!(first_addr, second_addr);
    assert_eq!(pool.len(), 1);
}

#[cfg(feature = "pin-init")]
#[test]
fn test_pool_insert_pin_init() {
    let pool = Pool::new();
    let guard = pool.insert_pin_init(NeedPin::new(7)).unwrap();

    assert_eq!(pool.len(), 1);
    guard.as_ref().verify();
    assert_eq!(guard.value, 7);
}

#[cfg(feature = "pin-init")]
#[test]
fn test_pool_insert_pin_init_error_leaves_pool_unchanged() {
    let pool = Pool::new();
    let _first = pool.insert(1);

    let result = pool.insert_pin_init(init_from_closure(
        |mut this: PinUninit<'_, i32>| -> InitResult<'_, i32, &'static str> {
            assert_eq!(pool.len(), 1);
            let nested = pool.insert(2);
            assert!(!std::ptr::eq(this.get_mut().as_ptr(), &*nested));
            assert_eq!(pool.len(), 2);
            Err(this.init_err("failed"))
        },
    ));

    match result {
        Err(e) => assert_eq!(e, "failed"),
        Ok(_) => panic!("expected error"),
    }
    assert_eq!(pool.len(), 1);
}

#[cfg(feature = "pin-init")]
#[test]
fn test_pool_insert_pin_init_reuses_erased_slot() {
    let pool = Pool::new();
    let _first = pool.insert(1);
    let erased = pool.insert(2);
    let erased_addr = (&*erased) as *const i32 as usize;
    let _third = pool.insert(3);
    drop(erased);

    let _guard = pool.insert_pin_init::<_, Infallible>(4).unwrap();
    let reused_addr = (&*_guard) as *const i32 as usize;

    assert_eq!(erased_addr, reused_addr);
    assert_eq!(pool.len(), 3);
}

#[test]
fn test_pool_new_in_uses_allocator() {
    let pool = Pool::<i32, Global>::new_in(Global);
    let value = pool.insert(7);

    assert_eq!(*value, 7);
    assert_eq!(pool.len(), 1);
}

#[test]
fn test_pool_with_capacity_in_uses_allocator() {
    let pool = Pool::<i32, Global>::with_capacity_in(10, Global);

    assert!(pool.capacity() >= 10);
}

#[test]
fn test_pool_try_new_in_validates_limits() {
    let pool = Pool::<i32, Global>::try_new_in(Global, BlockCapacityLimits::new(4, 16)).unwrap();
    let value = pool.insert(11);

    assert_eq!(*value, 11);
    assert!(Pool::<i32, Global>::try_new_in(Global, BlockCapacityLimits::new(2, 16)).is_err());
}

#[cfg(feature = "std")]
#[test]
fn test_sync_pool_guard_can_move_to_thread() {
    let pool = SyncPool::new();
    let value = pool.insert(41);

    let value = std::thread::spawn(move || {
        let mut value = value;
        *value += 1;
        assert_eq!(*value, 42);
        value
    })
    .join()
    .unwrap();

    assert_eq!(*value, 42);
    assert_eq!(pool.len(), 1);
    drop(value);
    assert!(pool.is_empty());
}

#[cfg(feature = "std")]
#[test]
fn test_sync_pool_emplace_returns_mutable_guard() {
    let pool = SyncPool::new();
    let value = pool.emplace(|| String::from("hello"));

    let value = std::thread::spawn(move || {
        let mut value = value;
        value.push_str(" sync");
        value
    })
    .join()
    .unwrap();

    assert_eq!(&*value, "hello sync");
    assert_eq!(pool.len(), 1);
}

#[cfg(feature = "std")]
#[test]
fn test_sync_pool_emplace_panic_leaves_pool_unchanged() {
    let pool = SyncPool::new();
    let value = pool.insert(1);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pool.emplace(|| -> i32 { panic!("construction failed") });
    }));

    assert!(result.is_err());
    assert_eq!(*value, 1);
    assert_eq!(pool.len(), 1);
}

#[cfg(feature = "std")]
#[test]
fn test_sync_pool_insert_with_default_initialized_slot() {
    let pool = SyncPool::new();
    let value = pool.insert_with(|value: &mut String| {
        value.push_str("sync value");
    });

    assert_eq!(&*value, "sync value");
    assert_eq!(pool.len(), 1);
}

#[cfg(feature = "std")]
#[test]
fn test_sync_pool_insert_with_panic_erases_default_value() {
    let pool = SyncPool::new();
    let value = pool.insert(1);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pool.insert_with(|candidate: &mut i32| {
            *candidate = 2;
            panic!("initialization failed");
        });
    }));

    assert!(result.is_err());
    assert_eq!(*value, 1);
    assert_eq!(pool.len(), 1);
}

#[cfg(feature = "std")]
#[test]
fn test_sync_pool_concurrent_insert_and_drop() {
    let pool = SyncPool::with_capacity(16);
    let mut threads = Vec::new();

    for thread_id in 0..4 {
        let pool = pool.clone();
        threads.push(std::thread::spawn(move || {
            for i in 0..100 {
                let mut value = pool.insert(thread_id * 100 + i);
                *value += 1;
                assert_eq!(*value, thread_id * 100 + i + 1);
            }
        }));
    }

    for thread in threads {
        thread.join().unwrap();
    }

    assert!(pool.is_empty());
}

#[cfg(feature = "std")]
#[test]
fn test_sync_pool_live_guards_across_threads() {
    let pool = SyncPool::new();
    let mut first = pool.insert(String::from("first"));
    let second = pool.insert(String::from("second"));

    let thread = std::thread::spawn(move || {
        let mut second = second;
        second.push_str(" updated");
        assert_eq!(&*second, "second updated");
        second
    });

    first.push_str(" updated");
    let second = thread.join().unwrap();

    assert_eq!(&*first, "first updated");
    assert_eq!(&*second, "second updated");
    assert_eq!(pool.len(), 2);
}

#[cfg(feature = "std")]
#[test]
fn test_sync_pool_allocator_constructors() {
    let pool = SyncPool::<i32, Global>::with_capacity_in(8, Global);
    assert!(pool.capacity() >= 8);

    let value = pool.insert(5);
    assert_eq!(*value, 5);

    assert!(SyncPool::<i32, Global>::try_new_in(Global, BlockCapacityLimits::new(2, 16)).is_err());
}

#[cfg(feature = "pin-init")]
#[cfg(feature = "std")]
#[test]
fn test_sync_pool_insert_pin_init() {
    let pool = SyncPool::new();
    let guard = pool.insert_pin_init(NeedPin::new(7)).unwrap();

    assert_eq!(pool.len(), 1);
    guard.as_ref().verify();
    assert_eq!(guard.value, 7);
}

#[cfg(feature = "pin-init")]
#[cfg(feature = "std")]
#[test]
fn test_sync_pool_insert_pin_init_error_leaves_pool_unchanged() {
    let pool = SyncPool::new();
    let _first = pool.insert(1);

    let result = pool.insert_pin_init(init_from_closure(
        |mut this: PinUninit<'_, i32>| -> InitResult<'_, i32, &'static str> {
            assert_eq!(pool.len(), 1);
            let nested = pool.insert(2);
            assert!(!std::ptr::eq(this.get_mut().as_ptr(), &*nested));
            assert_eq!(pool.len(), 2);
            Err(this.init_err("failed"))
        },
    ));

    match result {
        Err(e) => assert_eq!(e, "failed"),
        Ok(_) => panic!("expected error"),
    }
    assert_eq!(pool.len(), 1);
}

#[cfg(feature = "pin-init")]
#[cfg(feature = "std")]
#[test]
fn test_sync_pool_insert_pin_init_reuses_erased_slot() {
    let pool = SyncPool::new();
    let _first = pool.insert(1);
    let erased = pool.insert(2);
    let erased_addr = (&*erased) as *const i32 as usize;
    let _third = pool.insert(3);
    drop(erased);

    let _guard = pool.insert_pin_init::<_, Infallible>(4).unwrap();
    let reused_addr = (&*_guard) as *const i32 as usize;

    assert_eq!(erased_addr, reused_addr);
    assert_eq!(pool.len(), 3);
}

#[derive(Clone)]
struct DropCounter(Rc<Cell<usize>>);

impl Drop for DropCounter {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}

#[test]
fn test_pool_drops_elements_exactly_once() {
    let drops = Rc::new(Cell::new(0));
    let pool = Pool::new();
    let first = pool.insert(DropCounter(drops.clone()));
    let second = pool.insert(DropCounter(drops.clone()));

    drop(first);
    assert_eq!(drops.get(), 1);

    drop(second);
    assert_eq!(drops.get(), 2);

    drop(pool);
    assert_eq!(drops.get(), 2);
}

#[test]
fn test_pool_drop_drops_remaining_elements() {
    let drops = Rc::new(Cell::new(0));
    let pool = Pool::new();
    let first = pool.insert(DropCounter(drops.clone()));
    let second = pool.insert(DropCounter(drops.clone()));

    drop(first);
    assert_eq!(drops.get(), 1);

    std::mem::forget(second);
    drop(pool);
    assert_eq!(drops.get(), 2);
}

#[test]
fn test_splice_moves_source_elements() {
    let mut a = Hive::new();
    a.extend([1, 2]);
    let mut b = Hive::new();
    b.extend([3, 4]);

    a.splice(&mut b).unwrap();

    assert!(b.is_empty());
    assert_eq!(a.iter().copied().collect::<Vec<_>>(), vec![1, 2, 3, 4]);
}

#[test]
fn test_splice_preserves_element_pointers() {
    let mut a = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    let a_ptrs: Vec<*const i32> = (0..6).map(|i| a.insert_raw(i)).collect();
    let mut b = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    let b_ptrs: Vec<*const i32> = (10..16).map(|i| b.insert_raw(i)).collect();

    a.splice(&mut b).unwrap();

    assert!(b.is_empty());
    assert_eq!(
        a.iter().copied().collect::<Vec<_>>(),
        vec![0, 1, 2, 3, 4, 5, 10, 11, 12, 13, 14, 15]
    );
    for (i, &ptr) in a_ptrs.iter().enumerate() {
        assert_eq!(unsafe { *ptr }, i as i32);
        assert!(a.get_raw(ptr).is_some());
    }
    for (i, &ptr) in b_ptrs.iter().enumerate() {
        assert_eq!(unsafe { *ptr }, 10 + i as i32);
        assert!(a.get_raw(ptr).is_some());
    }
}

#[test]
fn test_splice_into_empty_preserves_source_pointers_and_reserved_capacity() {
    let mut a = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    a.reserve(16);
    let reserved_capacity = a.capacity();

    let mut b = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    let b_ptrs: Vec<*const i32> = (0..10).map(|i| b.insert_raw(i)).collect();

    a.splice(&mut b).unwrap();

    assert!(b.is_empty());
    assert_eq!(a.capacity(), reserved_capacity - 8 + 16);
    assert_eq!(
        a.iter().copied().collect::<Vec<_>>(),
        (0..10).collect::<Vec<_>>()
    );
    for (i, &ptr) in b_ptrs.iter().enumerate() {
        assert_eq!(unsafe { *ptr }, i as i32);
        assert!(a.get_raw(ptr).is_some());
    }
}

#[test]
fn test_splice_reuses_old_destination_tail_gap() {
    let mut a = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    let a_ptrs: Vec<*const i32> = (0..5).map(|i| a.insert_raw(i)).collect();
    let mut b = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    b.extend(10..14);

    a.splice(&mut b).unwrap();

    let p = a.insert_raw(99);
    assert_eq!(p, unsafe { a_ptrs[0].add(5) });
    assert_eq!(unsafe { *p }, 99);
}

#[test]
fn test_splice_preserves_source_erased_slot_reuse() {
    let mut a = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    a.extend(0..4);

    let mut b = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    let b_ptrs: Vec<*const i32> = (10..18).map(|i| b.insert_raw(i)).collect();
    unsafe {
        b.erase_raw(b_ptrs[2]);
    }

    a.splice(&mut b).unwrap();

    for i in 0..4 {
        a.insert(90 + i);
    }
    let reused = a.insert_raw(99);

    assert_eq!(reused, b_ptrs[2]);
    assert_eq!(unsafe { *reused }, 99);
}

#[test]
fn test_splice_incompatible_limits_leaves_both_hives_unchanged() {
    let mut a = Hive::try_new(BlockCapacityLimits::new(16, 16)).unwrap();
    a.extend(0..4);
    let mut b = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    let b_ptrs: Vec<*const i32> = (10..18).map(|i| b.insert_raw(i)).collect();

    assert_eq!(a.splice(&mut b), Err(IncompatibleSplice));

    assert_eq!(a.iter().copied().collect::<Vec<_>>(), vec![0, 1, 2, 3]);
    assert_eq!(
        b.iter().copied().collect::<Vec<_>>(),
        vec![10, 11, 12, 13, 14, 15, 16, 17]
    );
    for (i, &ptr) in b_ptrs.iter().enumerate() {
        assert_eq!(unsafe { *ptr }, 10 + i as i32);
        assert!(b.get_raw(ptr).is_some());
    }
}

#[test]
fn test_shrink_to_fit_reduces_capacity() {
    let mut h = Hive::<u8>::new();
    h.reserve(500);
    for i in 0u8..10 {
        h.insert(i);
    }
    let before = h.capacity();
    h.shrink_to_fit();
    assert!(h.capacity() < before);
    assert_eq!(h.len(), 10);
    let mut vals: Vec<u8> = h.iter().copied().collect();
    vals.sort();
    assert_eq!(vals, (0u8..10).collect::<Vec<_>>());
}

#[test]
fn test_shrink_to_fit_trims_reserved_without_moving_live_elements() {
    let mut h = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    let ptrs: Vec<*const i32> = (0..40).map(|i| h.insert_raw(i)).collect();
    let live_capacity = h.capacity();
    h.reserve(100);
    assert!(h.capacity() > live_capacity);

    h.shrink_to_fit();

    assert_eq!(h.capacity(), live_capacity);
    for (i, &ptr) in ptrs.iter().enumerate() {
        assert_eq!(unsafe { *ptr }, i as i32);
    }
}

#[test]
fn test_erase_and_iterate() {
    let mut h = Hive::new();
    let refs: Vec<*const i32> = (0..100).map(|i| h.insert_raw(i)).collect();

    for i in (0..100).step_by(3) {
        unsafe {
            h.erase_raw(refs[i]);
        }
    }

    // step_by(3) on 0..100: 0,3,6,...,99 → 34 indices erased
    assert_eq!(h.len(), 66);
}

#[test]
fn test_concurrent_erase_insert() {
    let mut h = Hive::new();
    let refs: Vec<*const i32> = (0..500).map(|i| h.insert_raw(i)).collect();

    for i in (0..500).step_by(2) {
        unsafe {
            h.erase_raw(refs[i]);
        }
    }

    for i in 0..250 {
        h.insert(1000 + i);
    }

    assert_eq!(h.len(), 500);
    use std::collections::HashSet;
    let vals: HashSet<i32> = h.iter().copied().collect();
    for i in 0..500 {
        if i % 2 == 1 {
            assert!(vals.contains(&i));
        }
    }
    for i in 0..250 {
        assert!(vals.contains(&(1000 + i)));
    }
}

#[test]
fn test_count_consuming() {
    let mut h = Hive::new();
    for i in 0..50 {
        h.insert(i);
    }
    assert_eq!(h.iter().count(), 50);
    assert_eq!(h.len(), 50);
}

// ── erase via pointer obtained from iter_mut ──

#[test]
fn test_erase_pointer_from_iter_mut() {
    let mut h = Hive::new();
    h.insert(1);
    h.insert(2);
    h.insert(3);

    // Locate element 2 via iter_mut, capture a *mut so the provenance keeps
    // write permission, drop the &mut T, then erase by raw ptr.
    let ptr: *mut i32 = h
        .iter_mut()
        .find(|v| **v == 2)
        .map(|v| v as *mut i32)
        .expect("element 2 should exist");
    unsafe {
        h.erase_raw(ptr);
    }
    assert_eq!(h.len(), 2);
    let mut vals: Vec<i32> = h.iter().copied().collect();
    vals.sort();
    assert_eq!(vals, vec![1, 3]);
}

#[test]
fn test_reuse_skipblock_from_front_in_order() {
    let mut h = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    let refs: Vec<*const i32> = (0..8).map(|i| h.insert_raw(i)).collect();

    for &idx in &[2usize, 3, 4] {
        unsafe {
            h.erase_raw(refs[idx]);
        }
    }

    let a = h.insert_raw(100);
    let b = h.insert_raw(101);
    let c = h.insert_raw(102);

    assert_eq!([a, b, c], [refs[2], refs[3], refs[4]]);
    let mut vals: Vec<i32> = h.iter().copied().collect();
    vals.sort();
    assert_eq!(vals, vec![0, 1, 5, 6, 7, 100, 101, 102]);
}

#[test]
fn test_reuse_after_moving_following_skipblock_head_forward() {
    let mut h = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    let refs: Vec<*const i32> = (0..8).map(|i| h.insert_raw(i)).collect();

    for &idx in &[3usize, 4, 2] {
        unsafe {
            h.erase_raw(refs[idx]);
        }
    }

    let a = h.insert_raw(100);
    let b = h.insert_raw(101);
    let c = h.insert_raw(102);

    assert_eq!([a, b, c], [refs[2], refs[3], refs[4]]);
}

#[test]
fn test_reuse_after_extending_previous_skipblock() {
    let mut h = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    let refs: Vec<*const i32> = (0..8).map(|i| h.insert_raw(i)).collect();

    for &idx in &[2usize, 3, 4] {
        unsafe {
            h.erase_raw(refs[idx]);
        }
    }

    let a = h.insert_raw(100);
    let b = h.insert_raw(101);
    let c = h.insert_raw(102);

    assert_eq!([a, b, c], [refs[2], refs[3], refs[4]]);
}

#[test]
fn test_reuse_after_merging_two_skipblocks() {
    let mut h = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    let refs: Vec<*const i32> = (0..8).map(|i| h.insert_raw(i)).collect();

    for &idx in &[2usize, 4, 3] {
        unsafe {
            h.erase_raw(refs[idx]);
        }
    }

    let a = h.insert_raw(100);
    let b = h.insert_raw(101);
    let c = h.insert_raw(102);

    assert_eq!([a, b, c], [refs[2], refs[3], refs[4]]);
}

#[test]
fn test_reuse_pointer_set_after_fragmented_erases() {
    let mut h = Hive::try_new(BlockCapacityLimits::new(16, 16)).unwrap();
    let refs: Vec<*const i32> = (0..16).map(|i| h.insert_raw(i)).collect();
    let erased = [1usize, 2, 5, 8, 9, 10, 14];

    for &idx in &erased {
        unsafe {
            h.erase_raw(refs[idx]);
        }
    }

    let mut reused: Vec<*const i32> = (0..erased.len())
        .map(|i| h.insert_raw(100 + i as i32))
        .collect();
    let mut expected: Vec<*const i32> = erased.iter().map(|&idx| refs[idx]).collect();
    reused.sort();
    expected.sort();

    assert_eq!(reused, expected);
}

#[test]
fn retain_detaches_whole_groups_with_holes_and_a_partial_tail() {
    fn check<T: From<u8> + Into<u32> + Copy>(stride: usize) {
        let mut hive = Hive::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
        let slots: Vec<_> = (0..23u8).map(|i| hive.insert_raw(T::from(i))).collect();
        for i in [1, 5, 9, 13, 17, 21] {
            // Each pointer designates a distinct live slot.
            unsafe { hive.erase_raw(slots[i]) };
        }
        let kept: Vec<_> = (0..23)
            .filter(|i| i / 4 % stride == 0 && i % 4 != 1)
            .collect();
        hive.retain(|&x| (x.into() as usize / 4).is_multiple_of(stride));
        assert!(hive
            .iter()
            .map(|&x| x.into() as usize)
            .eq(kept.iter().copied()));

        let refilled = hive.insert_raw(T::from(99));
        hive.trim_capacity();
        let value: u32 = (*hive.get_raw(refilled).unwrap()).into();
        assert_eq!(value, 99);
        for i in kept {
            let value = hive.get_raw(slots[i]).unwrap();
            assert!(core::ptr::eq(value, slots[i]));
            assert_eq!((*value).into(), i as u32);
        }
    }

    for stride in [2, 3] {
        check::<u8>(stride);
        check::<u32>(stride);
    }
}

#[test]
fn unique_removes_duplicate_runs_spanning_multiple_groups() {
    let mut hive = Hive::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
    let slots: Vec<_> = (0..31u8).map(|i| hive.insert_raw(i / 12)).collect();
    assert_eq!(hive.unique(), 28);
    assert!(hive.iter().copied().eq([0, 1, 2]));
    assert!(hive
        .iter()
        .zip([slots[0], slots[12], slots[24]])
        .all(|(value, ptr)| core::ptr::eq(value, ptr)));
}

#[test]
fn batched_erase_matches_scalar_refill_order_for_all_slot_patterns() {
    fn check<T: From<u8> + Into<u32> + Copy>() {
        // Each first-group slot is kept, erased up front, or selected.
        // Give the second group an existing hole to check erasure-list order.
        for mut pattern in 0..3usize.pow(5) {
            let mut states = [0; 9];
            for state in &mut states[..5] {
                *state = pattern % 3;
                pattern /= 3;
            }
            states[6] = 1;
            let run = |batch| {
                let mut hive = Hive::try_new(BlockCapacityLimits::new(5, 5)).unwrap();
                let slots: Vec<_> = (0..9u8).map(|i| hive.insert_raw(T::from(i))).collect();
                for (i, &state) in states.iter().enumerate() {
                    if state == 1 {
                        unsafe { hive.erase_raw(slots[i]) };
                    }
                }
                if batch {
                    hive.retain(|&v| states[v.into() as usize] != 2);
                } else {
                    for (i, &state) in states.iter().enumerate() {
                        if state == 2 {
                            unsafe { hive.erase_raw(slots[i]) };
                        }
                    }
                }
                let expected = (0..9).filter(|&i| states[i] == 0).map(|i| i as u32);
                assert!(hive.iter().map(|&v| v.into()).eq(expected.clone()));
                assert!(hive.iter().rev().map(|&v| v.into()).eq(expected.rev()));
                for (i, &ptr) in slots.iter().enumerate() {
                    if states[i] == 0 {
                        assert!(core::ptr::eq(hive.get_raw(ptr).unwrap(), ptr));
                    }
                }
                let refill: Vec<_> = (hive.len()..hive.capacity())
                    .map(|_| {
                        let ptr = hive.insert_raw(T::from(99));
                        slots.iter().position(|&original| original == ptr)
                    })
                    .collect();
                hive.trim_capacity();
                refill
            };
            assert_eq!(run(true), run(false), "{states:?}");
        }
    }

    check::<u8>();
    check::<u32>();
}

#[test]
fn safe_insertions_borrow_the_new_value() {
    let mut hive = Hive::new();
    *hive.insert(1) += 1;
    *hive.emplace(|| 3) += 1;
    *hive.insert_with(|value| *value = 5) += 1;
    assert!(hive.iter().copied().eq([2, 4, 6]));
    #[cfg(feature = "pin-init")]
    {
        *hive.insert_pin_init::<_, Infallible>(7).unwrap() += 1;
        assert_eq!(hive.iter().next_back(), Some(&8));
    }
}

#[test]
fn retain_mut_keeps_mutations_and_commits_rejections_on_panic() {
    for holes in [&[][..], &[2, 5][..]] {
        let mut h = Hive::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
        h.extend(0..13);
        h.retain(|x| !holes.contains(x));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            h.retain_mut(|x| {
                *x += 100;
                assert_ne!(*x, 107);
                *x == 101
            });
        }));
        assert!(result.is_err());
        assert!(h.iter().copied().eq([101, 107, 8, 9, 10, 11, 12]));
        h.retain_mut(|x| {
            *x *= 2;
            *x < 100
        });
        assert!(h.iter().copied().eq([16, 18, 20, 22, 24]));
    }
}

#[cfg(feature = "pin-init")]
#[test]
fn pinned_hive_initializes_in_place_and_rolls_back_errors() {
    let mut h = hive::PinnedHive::new();
    h.insert_pin_init(NeedPin::new(1))
        .unwrap()
        .as_ref()
        .verify();
    let mut v = h.pinned_access();
    let a = v.insert_pin_init(NeedPin::new(2)).unwrap();
    let b = v.insert_pin_init(NeedPin::new(3)).unwrap();
    let addr = b.address;
    v.erase(b).unwrap();
    let failed = v.insert_pin_init(init_from_closure(
        |slot: PinUninit<'_, NeedPin>| -> InitResult<'_, NeedPin, ()> { Err(slot.init_err(())) },
    ));
    assert!(failed.is_err());
    assert_eq!(v.len(), 2);
    let c = v.insert_pin_init(NeedPin::new(4)).unwrap();
    assert_eq!(c.address, addr);
    a.as_ref().verify();
    c.as_ref().verify();
    let moved = h;
    for item in moved.iter_pin() {
        item.verify();
    }
}

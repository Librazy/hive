#![cfg_attr(hive_allocator_gate, feature(allocator_api))]
use hive::allocator::{AllocError, Allocator, Global};
use hive::{BlockCapacityLimits, Hive, Pool};
use std::{
    alloc::Layout,
    cell::{Cell, RefCell},
    panic::{catch_unwind, AssertUnwindSafe},
    ptr::NonNull,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
};

struct PanicsOnce<'a>(&'a AtomicUsize);
impl Drop for PanicsOnce<'_> {
    fn drop(&mut self) {
        if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
            panic!("first drop");
        }
    }
}
#[test]
fn clear_panic_does_not_drop_element_twice() {
    let count = AtomicUsize::new(0);
    let before = AtomicUsize::new(1);
    let after = AtomicUsize::new(1);
    let mut h = Hive::new();
    h.insert(PanicsOnce(&before));
    h.insert(PanicsOnce(&count));
    h.insert(PanicsOnce(&after));
    assert!(catch_unwind(AssertUnwindSafe(|| h.clear())).is_err());
    assert_eq!(h.len(), 1);
    drop(h);
    assert_eq!(before.load(Ordering::SeqCst), 2);
    assert_eq!(after.load(Ordering::SeqCst), 2);
    assert_eq!(count.load(Ordering::SeqCst), 1);
}
#[test]
fn clear_panic_preserves_the_unvisited_suffix_across_blocks() {
    struct Tracked<'a> {
        id: usize,
        panic_at: usize,
        log: &'a RefCell<Vec<usize>>,
    }
    impl Drop for Tracked<'_> {
        fn drop(&mut self) {
            self.log.borrow_mut().push(self.id);
            assert_ne!(self.id, self.panic_at, "destructor panic");
        }
    }

    // One dense block, two fragmented blocks, and a partially filled tail.
    let erased = [5, 6, 8, 11, 14];
    let live: Vec<_> = (0..18).filter(|i| !erased.contains(i)).collect();
    for (pos, &panic_at) in live.iter().enumerate() {
        let log = RefCell::new(Vec::new());
        let make = |id| Tracked {
            id,
            panic_at,
            log: &log,
        };
        let mut hive = Hive::try_new(BlockCapacityLimits::new(5, 5)).unwrap();
        hive.reserve(25);
        let ptrs: Vec<_> = (0..18).map(|i| hive.insert_raw(make(i))).collect();
        hive.retain(|v| !erased.contains(&v.id));
        log.borrow_mut().clear();

        assert!(catch_unwind(AssertUnwindSafe(|| hive.clear())).is_err());
        assert_eq!(*log.borrow(), live[..=pos]);
        let remaining = &live[pos + 1..];
        assert_eq!(hive.len(), remaining.len());
        assert!(hive.iter().map(|v| v.id).eq(remaining.iter().copied()));
        assert!(hive
            .iter()
            .rev()
            .map(|v| v.id)
            .eq(remaining.iter().rev().copied()));
        for (i, ptr) in ptrs.into_iter().enumerate() {
            assert_eq!(
                hive.get_raw(ptr).map(|v| v.id),
                remaining.contains(&i).then_some(i)
            );
        }

        // Reuse all holes, including the dropped prefix, before clearing again.
        let added = 25 - remaining.len();
        hive.extend((18..18 + added).map(make));
        assert_eq!(hive.capacity(), 25);
        hive.clear();
        assert!(hive.is_empty());
        drop(hive);
        log.borrow_mut().sort_unstable();
        assert!(log
            .borrow()
            .iter()
            .copied()
            .eq(live.iter().copied().chain(18..18 + added)));
    }
}

#[test]
fn pool_guard_panic_does_not_drop_element_twice() {
    let count = AtomicUsize::new(0);
    let pool = Pool::new();
    let guard = pool.insert(PanicsOnce(&count));
    assert!(catch_unwind(AssertUnwindSafe(|| drop(guard))).is_err());
    assert!(pool.is_empty());
    drop(pool);
    assert_eq!(count.load(Ordering::SeqCst), 1);
}
#[derive(Clone)]
struct Tracked {
    _owner: Arc<()>,
}
unsafe impl Allocator for Tracked {
    fn allocate(&self, l: Layout) -> Result<NonNull<[u8]>, AllocError> {
        Global.allocate(l)
    }
    unsafe fn deallocate(&self, p: NonNull<u8>, l: Layout) {
        unsafe { Global.deallocate(p, l) }
    }
}
#[test]
fn consuming_iterator_releases_allocator() {
    for n in [0, 10] {
        let owner = Arc::new(());
        let mut h = Hive::new_in(Tracked {
            _owner: owner.clone(),
        });
        h.extend(0..n);
        let mut iter = h.into_iter();
        iter.next();
        drop(iter);
        assert_eq!(Arc::strong_count(&owner), 1);
    }
}

#[test]
fn consuming_traversal_tracks_progress_on_unwind() {
    struct Tracked<'a>(usize, &'a [Cell<usize>]);

    impl Drop for Tracked<'_> {
        fn drop(&mut self) {
            let count = &self.1[self.0];
            count.set(count.get() + 1);
        }
    }

    let drops = [const { Cell::new(0) }; 19];
    let mut hive = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    hive.extend((0..drops.len()).map(|index| Tracked(index, &drops)));
    hive.retain(|value| value.0 != 10);

    let mut iter = hive.into_iter();
    assert_eq!(iter.try_for_each(|value| Err::<(), _>(value.0)), Err(0));
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _: Result<(), ()> = iter.try_for_each(|value| {
            assert_ne!(value.0, 11);
            Ok(())
        });
    }));
    assert!(result.is_err());
    assert_eq!(iter.len(), 7);
    assert_eq!(iter.next().unwrap().0, 12);
    drop(iter);
    assert!(drops.iter().all(|count| count.get() == 1));
}

#[test]
fn consuming_fold_drops_each_value_once_after_skip_and_panic() {
    struct Tracked<'a>(usize, &'a [Cell<usize>]);
    impl Drop for Tracked<'_> {
        fn drop(&mut self) {
            let count = &self.1[self.0];
            count.set(count.get() + 1);
        }
    }
    for panic_at in [15, 21, 34] {
        let drops = [const { Cell::new(0) }; 37];
        let mut h = Hive::try_new(BlockCapacityLimits::new(16, 16)).unwrap();
        h.extend((0..drops.len()).map(|i| Tracked(i, &drops)));
        h.retain(|x| x.0 != 20);
        let result = catch_unwind(AssertUnwindSafe(|| {
            let mut iter = h.into_iter();
            iter.next_back();
            iter.skip(9).fold(Vec::new(), |mut acc, value| {
                assert_ne!(value.0, panic_at);
                acc.push(value);
                acc
            })
        }));
        assert!(result.is_err());
        assert!(drops.iter().all(|count| count.get() == 1));
    }
}

#[test]
fn reshape_releases_old_allocator() {
    let owner = Arc::new(());
    let mut h = Hive::try_new_in(
        Tracked {
            _owner: owner.clone(),
        },
        BlockCapacityLimits::new(3, 3),
    )
    .unwrap();
    h.extend(0..10);
    h.reshape(BlockCapacityLimits::new(4, 4)).unwrap();
    assert_eq!(
        h.iter().copied().collect::<Vec<_>>(),
        (0..10).collect::<Vec<_>>()
    );
    drop(h);
    assert_eq!(Arc::strong_count(&owner), 1);
}

#[test]
fn erase_accepts_a_pointer_from_a_shared_iterator() {
    struct Tracked {
        drops: Rc<Cell<usize>>,
        count: usize,
    }

    impl Drop for Tracked {
        fn drop(&mut self) {
            self.count += 1;
            self.drops.set(self.count);
        }
    }

    let drops = Rc::new(Cell::new(0));
    let mut hive = Hive::new();
    hive.insert_raw(Tracked {
        drops: drops.clone(),
        count: 0,
    });
    let ptr = std::ptr::from_ref(hive.iter().next().unwrap());
    unsafe { hive.erase_raw(ptr) };
    assert!(hive.is_empty());
    assert_eq!(drops.get(), 1);
}

#[derive(Clone)]
struct PanickingAllocator {
    panic_on_drop: Arc<AtomicBool>,
    blocks: Arc<AtomicUsize>,
}

unsafe impl Allocator for PanickingAllocator {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        let block = Global.allocate(layout)?;
        self.blocks.fetch_add(1, Ordering::SeqCst);
        Ok(block)
    }

    unsafe fn deallocate(&self, ptr: NonNull<u8>, layout: Layout) {
        unsafe { Global.deallocate(ptr, layout) };
        self.blocks.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Drop for PanickingAllocator {
    fn drop(&mut self) {
        if self.panic_on_drop.swap(false, Ordering::SeqCst) {
            panic!("allocator drop");
        }
    }
}

fn counting_allocator() -> PanickingAllocator {
    PanickingAllocator {
        panic_on_drop: Arc::new(AtomicBool::new(false)),
        blocks: Arc::new(AtomicUsize::new(0)),
    }
}

fn check_owning_drop(block_capacity: u16, consuming: bool, mixed_ends: bool, erased: &[usize]) {
    const PANIC: &str = "element destructor panicked";
    #[repr(align(32))]
    struct Tracked<'a> {
        id: usize,
        panic_at: Option<usize>,
        log: &'a RefCell<Vec<usize>>,
    }

    impl Drop for Tracked<'_> {
        fn drop(&mut self) {
            self.log.borrow_mut().push(self.id);
            if self.panic_at == Some(self.id) {
                std::panic::panic_any(PANIC);
            }
        }
    }

    let live: Vec<_> = (0..14).filter(|i| !erased.contains(i)).collect();
    // Mixed-end consumption removes three live values from each end.
    let remaining = if mixed_ends {
        &live[3..live.len() - 3]
    } else {
        &live[..]
    };
    for panic_at in remaining.iter().copied().map(Some).chain([None]) {
        let log = RefCell::new(Vec::new());
        let allocator = counting_allocator();
        let limits = BlockCapacityLimits::new(block_capacity, block_capacity);
        let mut hive = Hive::try_new_in(allocator.clone(), limits).unwrap();
        hive.reserve(20);
        let slots: Vec<_> = (0..14)
            .map(|id| {
                hive.insert_raw(Tracked {
                    id,
                    panic_at,
                    log: &log,
                })
            })
            .collect();
        assert_eq!(
            allocator.blocks.load(Ordering::SeqCst),
            20usize.div_ceil(usize::from(block_capacity))
        );
        for &id in erased {
            // Each pointer identifies a distinct live slot.
            unsafe { hive.erase_raw(slots[id]) };
        }
        let mut expected = erased.to_vec();
        let result = if consuming {
            let mut iter = hive.into_iter();
            if mixed_ends {
                drop(iter.next().unwrap());
                drop(iter.next_back().unwrap());
                drop(iter.nth(1).unwrap());
                drop(iter.nth_back(1).unwrap());
                let last = live.len() - 1;
                expected.extend([
                    live[0],
                    live[last],
                    live[1],
                    live[2],
                    live[last - 1],
                    live[last - 2],
                ]);
            }
            catch_unwind(AssertUnwindSafe(|| drop(iter)))
        } else {
            catch_unwind(AssertUnwindSafe(|| drop(hive)))
        };
        if panic_at.is_some() {
            let panic = result.unwrap_err();
            assert_eq!(panic.downcast_ref::<&str>(), Some(&PANIC));
        } else {
            result.unwrap();
        }
        expected.extend_from_slice(remaining);
        assert_eq!(allocator.blocks.load(Ordering::SeqCst), 0);
        assert_eq!(*log.borrow(), expected);
    }
}

#[test]
fn hive_drop_finishes_after_element_panic() {
    check_owning_drop(4, false, false, &[]);
    check_owning_drop(4, false, false, &[0, 3, 6, 11, 13]);
}

#[test]
fn into_iter_drop_finishes_after_element_panic() {
    check_owning_drop(4, true, false, &[]);
    check_owning_drop(4, true, true, &[]);
    check_owning_drop(4, true, true, &[0, 3, 6, 11, 13]);
}

#[test]
fn owning_drop_resumes_within_a_single_partially_consumed_block() {
    check_owning_drop(16, true, true, &[]);
    check_owning_drop(16, true, true, &[0, 3, 6, 11, 13]);
}

#[test]
fn owning_drop_handles_empty_and_exhausted_ranges() {
    for reserved in [0, 8] {
        let allocator = counting_allocator();
        let limits = BlockCapacityLimits::new(4, 4);
        let mut hive = Hive::<PanicsOnce<'_>, _>::try_new_in(allocator.clone(), limits).unwrap();
        hive.reserve(reserved);
        drop(hive);
        assert_eq!(allocator.blocks.load(Ordering::SeqCst), 0);

        let drops = AtomicUsize::new(1);
        let mut hive = Hive::try_new_in(allocator.clone(), limits).unwrap();
        hive.reserve(reserved);
        hive.insert(PanicsOnce(&drops));
        let mut iter = hive.into_iter();
        drop(iter.next_back().unwrap());
        drop(iter);
        assert_eq!(drops.load(Ordering::SeqCst), 2);
        assert_eq!(allocator.blocks.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn owning_drop_finishes_after_panic_in_a_padded_slot() {
    thread_local! {
        static DROPS: Cell<usize> = const { Cell::new(0) };
        static PANIC_AT: Cell<usize> = const { Cell::new(0) };
    }

    // Both zero- and one-byte elements are stored in two-byte slots.
    struct Small<const N: usize>([u8; N]);
    impl<const N: usize> Drop for Small<N> {
        fn drop(&mut self) {
            let count = DROPS.get() + 1;
            DROPS.set(count);
            if count == PANIC_AT.get() {
                std::panic::panic_any("padded slot destructor panicked");
            }
        }
    }

    fn check<const N: usize>(mixed_ends: bool) {
        let allocator = counting_allocator();
        let mut hive = Hive::try_new_in(allocator.clone(), BlockCapacityLimits::new(4, 4)).unwrap();
        hive.reserve(12);
        hive.extend((0..5).map(|_| Small::<N>([0; N])));
        DROPS.set(0);
        PANIC_AT.set(if mixed_ends { 5 } else { 1 });
        let result = if mixed_ends {
            let mut iter = hive.into_iter();
            for _ in 0..2 {
                drop(iter.next().unwrap());
                drop(iter.next_back().unwrap());
            }
            assert_eq!(iter.len(), 1);
            catch_unwind(AssertUnwindSafe(|| drop(iter)))
        } else {
            catch_unwind(AssertUnwindSafe(|| drop(hive)))
        };
        let panic = result.unwrap_err();
        assert_eq!(
            panic.downcast_ref::<&str>(),
            Some(&"padded slot destructor panicked")
        );
        assert_eq!(allocator.blocks.load(Ordering::SeqCst), 0);
        assert_eq!(DROPS.get(), 5);
    }

    for mixed_ends in [false, true] {
        check::<0>(mixed_ends);
        check::<1>(mixed_ends);
    }
}

#[test]
fn group_removal_keeps_hives_valid_when_allocator_drop_panics() {
    let allocator = PanickingAllocator {
        panic_on_drop: Arc::new(AtomicBool::new(false)),
        blocks: Arc::new(AtomicUsize::new(0)),
    };
    let limits = BlockCapacityLimits::new(3, 3);
    let mut hive = Hive::try_new_in(allocator.clone(), limits).unwrap();

    hive.reserve(9);
    allocator.panic_on_drop.store(true, Ordering::SeqCst);
    assert!(catch_unwind(AssertUnwindSafe(|| hive.trim_capacity())).is_err());
    assert_eq!(hive.capacity(), 6);
    hive.trim_capacity();
    assert_eq!(hive.capacity(), 0);
    hive.reserve(3);

    allocator.panic_on_drop.store(true, Ordering::SeqCst);
    assert!(catch_unwind(AssertUnwindSafe(|| hive.shrink_to_fit())).is_err());
    assert_eq!(hive.capacity(), 0);
    hive.reserve(3);

    let mut source = Hive::try_new_in(allocator.clone(), limits).unwrap();
    source.extend([1, 2]);
    allocator.panic_on_drop.store(true, Ordering::SeqCst);
    assert!(catch_unwind(AssertUnwindSafe(|| hive.splice(&mut source))).is_err());
    assert_eq!(hive.capacity(), 0);
    assert_eq!(source.iter().copied().collect::<Vec<_>>(), [1, 2]);
    hive.splice(&mut source).unwrap();
    assert_eq!(hive.iter().copied().collect::<Vec<_>>(), [1, 2]);

    drop(hive);
    drop(source);
    assert_eq!(allocator.blocks.load(Ordering::SeqCst), 0);
}

#[test]
fn pool_destructor_can_reenter_and_insert() {
    struct Reentrant(Option<Rc<Pool<Reentrant>>>);

    impl Drop for Reentrant {
        fn drop(&mut self) {
            if let Some(pool) = &self.0 {
                assert!(pool.is_empty());
                let nested = pool.insert(Reentrant(None));
                assert_eq!(pool.len(), 1);
                assert!(!std::ptr::eq(self, &*nested));
            }
        }
    }

    let pool = Rc::new(Pool::new());
    drop(pool.insert(Reentrant(Some(pool.clone()))));
    assert!(pool.is_empty());
}

#[cfg(feature = "std")]
#[test]
fn sync_pool_destructor_can_reenter_and_unwind() {
    use hive::SyncPool;

    struct Reentrant(Option<SyncPool<Reentrant>>);

    impl Drop for Reentrant {
        fn drop(&mut self) {
            if let Some(pool) = &self.0 {
                assert!(pool.is_empty());
                let nested = pool.insert(Reentrant(None));
                assert_eq!(pool.len(), 1);
                assert!(!std::ptr::eq(self, &*nested));
                panic!("destructor panicked");
            }
        }
    }

    let pool = SyncPool::new();
    let guard = pool.insert(Reentrant(Some(pool.clone())));
    let panic = catch_unwind(AssertUnwindSafe(|| drop(guard))).unwrap_err();
    assert_eq!(panic.downcast_ref::<&str>(), Some(&"destructor panicked"));
    assert!(pool.is_empty());
    drop(pool.insert(Reentrant(None)));
}

#[test]
fn retain_and_unique_by_commit_rejections_across_groups_on_panic() {
    const PANIC: &str = "test panic";
    struct Tracked<'a> {
        id: usize,
        drops: &'a RefCell<Vec<usize>>,
        panic_on_drop: bool,
    }
    impl Drop for Tracked<'_> {
        fn drop(&mut self) {
            self.drops.borrow_mut().push(self.id);
            if self.id == 10 && self.panic_on_drop {
                std::panic::panic_any(PANIC);
            }
        }
    }

    for (unique, panic_on_drop) in [(false, false), (false, true), (true, false), (true, true)] {
        let drops = RefCell::new(Vec::new());
        let mut hive = Hive::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
        let slots: Vec<_> = (0..18)
            .map(|id| {
                hive.insert_raw(Tracked {
                    id,
                    drops: &drops,
                    panic_on_drop,
                })
            })
            .collect();
        // Retire a fragmented group, then unwind across a hole in the next.
        for id in [5, 9] {
            // SAFETY: Each pointer identifies a distinct live slot.
            unsafe { hive.erase_raw(slots[id]) };
        }
        let mut visited = Vec::new();
        let mut keep = |id| {
            // All earlier rejections must have run their destructors before
            // the next callback, even if the pending metadata spans a hole.
            if let Some(&prev) = visited.last() {
                if prev != 0 {
                    assert_eq!(drops.borrow().last(), Some(&prev));
                }
            }
            visited.push(id);
            if id == 11 && !panic_on_drop {
                std::panic::panic_any(PANIC);
            }
            id == 0
        };
        let result = catch_unwind(AssertUnwindSafe(|| {
            if unique {
                hive.unique_by(|a, b| {
                    assert_eq!(a.id, 0);
                    !keep(b.id)
                });
            } else {
                hive.retain(|x| keep(x.id));
            }
        }));
        assert_eq!(result.unwrap_err().downcast_ref::<&str>(), Some(&PANIC));
        let last = if panic_on_drop { 10 } else { 11 };
        assert!(visited
            .into_iter()
            .eq((usize::from(unique)..=last).filter(|&id| id != 5 && id != 9)));
        assert_eq!(*drops.borrow(), [5, 9, 1, 2, 3, 4, 6, 7, 8, 10]);
        assert_eq!(hive.len(), 8);
        let remaining = [0].into_iter().chain(11..18);
        assert!(hive.iter().map(|x| x.id).eq(remaining.clone()));
        assert!(hive.iter().rev().map(|x| x.id).eq(remaining.clone().rev()));
        for id in remaining {
            assert!(core::ptr::eq(hive.get_raw(slots[id]).unwrap(), slots[id]));
        }
        let capacity = hive.capacity();
        hive.extend((18..18 + capacity - hive.len()).map(|id| Tracked {
            id,
            drops: &drops,
            panic_on_drop: false,
        }));
        assert_eq!(hive.capacity(), capacity);
        drop(hive);
        drops.borrow_mut().sort_unstable();
        assert!(drops.borrow().iter().copied().eq(0..18 + capacity - 8));
    }
}

#[test]
fn bulk_erasure_commits_only_the_visited_slots_on_panic() {
    const PANIC: &str = "bulk erasure destructor panicked";

    struct Tracked<'a> {
        index: usize,
        panic_at: usize,
        log: &'a RefCell<Vec<usize>>,
    }

    impl Drop for Tracked<'_> {
        fn drop(&mut self) {
            self.log.borrow_mut().push(self.index);
            if self.index == self.panic_at {
                std::panic::panic_any(PANIC);
            }
        }
    }

    for (holes, partial) in [
        (&[][..], false),
        (&[0, 3, 8, 10][..], false),
        (&[6, 11][..], true),
    ] {
        let live: Vec<_> = (0..14).filter(|i| !holes.contains(i)).collect();
        // A partial case leaves survivors on both sides of an erased run.
        let keep = |i| (4..8).contains(&i) || partial && [0, 3, 12].contains(&i);
        let selected: Vec<_> = live.iter().copied().filter(|&i| !keep(i)).collect();
        for (position, &panic_at) in selected.iter().enumerate() {
            let log = RefCell::new(Vec::new());
            let mut hive = Hive::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
            hive.reserve(16);
            let slots: Vec<_> = (0..14)
                .map(|index| {
                    hive.insert_raw(Tracked {
                        index,
                        panic_at,
                        log: &log,
                    })
                })
                .collect();
            for &i in holes {
                // Each slot is live and erased once.
                unsafe { hive.erase_raw(slots[i]) };
            }

            let result = catch_unwind(AssertUnwindSafe(|| hive.retain(|v| keep(v.index))));
            assert_eq!(result.unwrap_err().downcast_ref::<&str>(), Some(&PANIC));
            let visited = &selected[..=position];
            assert!(log
                .borrow()
                .iter()
                .copied()
                .eq(holes.iter().chain(visited).copied()));
            let remaining = live.iter().copied().filter(|i| !visited.contains(i));
            assert!(hive.iter().map(|v| v.index).eq(remaining.clone()));
            assert!(hive.iter().rev().map(|v| v.index).eq(remaining.rev()));
            hive.trim_capacity();
            drop(hive);
            log.borrow_mut().sort_unstable();
            assert!(log.borrow().iter().copied().eq(0..14));
        }
    }
}

#[test]
fn bulk_erasure_drops_zero_sized_values_once() {
    thread_local! {
        static DROPS: Cell<usize> = const { Cell::new(0) };
    }

    struct Zst;
    impl Drop for Zst {
        fn drop(&mut self) {
            DROPS.set(DROPS.get() + 1);
        }
    }

    DROPS.set(0);
    let mut hive = Hive::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
    hive.extend((0..11).map(|_| Zst));
    let index = Cell::new(0);
    // Remove one whole group, then a contiguous range in the next group.
    hive.retain(|_| {
        let i = index.get();
        index.set(i + 1);
        i >= 4 && i != 5 && i != 6
    });
    assert_eq!(DROPS.get(), 6);
    assert_eq!(hive.unique_by(|_, _| true), 4);
    assert_eq!(DROPS.get(), 10);
    drop(hive);
    assert_eq!(DROPS.get(), 11);
}

#[test]
fn owning_drop_releases_both_lists_after_allocator_panic() {
    for consuming in [false, true] {
        let allocator = counting_allocator();
        let mut hive = Hive::try_new_in(allocator.clone(), BlockCapacityLimits::new(3, 3)).unwrap();
        hive.reserve(12);
        hive.extend(0..5);
        allocator.panic_on_drop.store(true, Ordering::SeqCst);
        let result = catch_unwind(AssertUnwindSafe(|| {
            if consuming {
                drop(hive.into_iter());
            } else {
                drop(hive);
            }
        }));
        assert!(result.is_err());
        assert_eq!(allocator.blocks.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn panicking_group_allocation_keeps_completed_reserve() {
    #[derive(Clone)]
    struct FailSecond(PanickingAllocator);

    unsafe impl Allocator for FailSecond {
        fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
            assert_eq!(self.0.blocks.load(Ordering::SeqCst), 0, "second allocation");
            self.0.allocate(layout)
        }

        unsafe fn deallocate(&self, ptr: NonNull<u8>, layout: Layout) {
            unsafe { self.0.deallocate(ptr, layout) }
        }
    }

    let allocator = counting_allocator();
    let mut hive = Hive::<u32, _>::try_new_in(
        FailSecond(allocator.clone()),
        BlockCapacityLimits::new(3, 3),
    )
    .unwrap();
    assert!(catch_unwind(AssertUnwindSafe(|| hive.reserve(6))).is_err());
    assert_eq!(allocator.blocks.load(Ordering::SeqCst), 1);
    assert_eq!(hive.capacity(), 3);
    hive.extend(0..3);

    // A failed reshape must not detach the only live group.
    let first = hive.iter().next().unwrap() as *const _;
    let limits = BlockCapacityLimits::new(4, 4);
    assert!(catch_unwind(AssertUnwindSafe(|| hive.reshape(limits))).is_err());
    assert_eq!(hive.block_capacity_limits(), BlockCapacityLimits::new(3, 3));
    assert_eq!(hive.capacity(), 3);
    assert_eq!(hive.get_raw(first), Some(&0));
    assert!(hive.into_iter().eq(0..3));
    assert_eq!(allocator.blocks.load(Ordering::SeqCst), 0);
}

#[test]
fn reshape_commits_before_retired_allocator_panics() {
    let allocator = counting_allocator();
    let mut h = Hive::try_new_in(allocator.clone(), BlockCapacityLimits::new(3, 3)).unwrap();
    h.extend(0..9);
    let limits = BlockCapacityLimits::new(4, 4);
    allocator.panic_on_drop.store(true, Ordering::SeqCst);
    assert!(catch_unwind(AssertUnwindSafe(|| h.reshape(limits))).is_err());
    assert_eq!(h.block_capacity_limits(), limits);
    h.insert(9);
    assert!(h.iter().copied().eq(0..10));
    drop(h);
    assert_eq!(allocator.blocks.load(Ordering::SeqCst), 0);
}

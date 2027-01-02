use hive::{BlockCapacityLimits, PinnedHive};
use std::{
    cell::Cell,
    future::Future,
    marker::PhantomPinned,
    panic::{catch_unwind, AssertUnwindSafe},
    pin::Pin,
    ptr,
    task::{Context, Poll, Waker},
};

// Records an address only once pinned. The destructor checks the last
// observable address, including on unwind and after a forgotten handle.
struct Tracked<'a> {
    addr: Cell<*const Self>,
    drops: &'a Cell<usize>,
    value: Cell<usize>,
    panic: bool,
    _pin: PhantomPinned,
}

impl<'a> Tracked<'a> {
    fn new(drops: &'a Cell<usize>, value: usize) -> Self {
        Self {
            addr: Cell::new(ptr::null()),
            drops,
            value: Cell::new(value),
            panic: false,
            _pin: PhantomPinned,
        }
    }

    fn check(self: Pin<&Self>) {
        if self.addr.get().is_null() {
            self.addr.set(self.get_ref());
        }
        assert!(ptr::eq(self.addr.get(), self.get_ref()));
    }
}

impl Drop for Tracked<'_> {
    fn drop(&mut self) {
        assert!(ptr::eq(self.addr.get(), self));
        self.drops.set(self.drops.get() + 1);
        assert!(!self.panic);
    }
}

#[test]
fn handles_survive_foreign_erase_and_reuse_while_the_owner_can_move() {
    let drops = Cell::new(0);
    let limits = BlockCapacityLimits::new(4, 4);
    let mut h = PinnedHive::try_new(limits).unwrap();
    let mut foreign = PinnedHive::new();
    let mut other = foreign.pinned_access();
    let mut v = h.pinned_access();
    let mut a = v.insert(Tracked::new(&drops, 0));
    let b = v.emplace(|| Tracked::new(&drops, 1));
    a.as_ref().check();
    b.as_ref().check();
    let old = b.addr.get();
    let r = a.as_mut();
    let b = other.erase(b).unwrap_err();
    assert!(other.is_empty());
    b.as_ref().check();
    v.erase(b).unwrap();
    assert_eq!(drops.get(), 1);
    let c = v.insert(Tracked::new(&drops, 2));
    c.as_ref().check();
    assert_eq!(c.addr.get(), old);
    let _forgotten = std::mem::ManuallyDrop::new(c);
    v.reserve(48);
    v.insert_many((3..25).map(|i| Tracked::new(&drops, i)));
    v.trim_capacity_to(32);
    v.trim_capacity();
    assert_eq!(v.block_capacity_limits(), limits);
    assert_eq!(v.len(), 24);
    r.as_ref().check();

    let mut moved = h;
    for x in moved.iter_pin().rev() {
        x.check();
    }
    let mut iter = moved.iter_pin_mut();
    let first = iter.next().unwrap();
    let last = iter.next_back().unwrap();
    for x in iter {
        x.as_ref().check();
    }
    first.as_ref().check();
    last.as_ref().check();

    moved.retain_pin_mut(|p| {
        p.as_ref().check();
        p.value.set(p.value.get() + 1);
        p.value.get() % 2 == 1
    });
    moved.retain(|p| p.value.get() >= 9);
    assert!(moved
        .iter_pin()
        .map(|p| p.value.get())
        .eq((9..=25).step_by(2)));
    for x in moved.iter_pin() {
        x.check();
    }
    moved.clear();
    assert!(moved.is_empty());
    assert_eq!(drops.get(), 25);
}

#[test]
fn pinned_destruction_resumes_after_panics() {
    for operation in ["erase", "clear", "drop", "retain", "retain_pin_mut"] {
        let drops = Cell::new(0);
        let mut h = PinnedHive::try_new(BlockCapacityLimits::new(3, 3)).unwrap();
        let mut v = h.pinned_access();
        let mut handles = Vec::new();
        for i in 0..10 {
            let mut item = Tracked::new(&drops, i);
            item.panic = i == 4;
            let handle = v.insert(item);
            handle.as_ref().check();
            handles.push(Some(handle));
        }
        if operation == "erase" {
            let item = handles[4].take().unwrap();
            assert!(catch_unwind(AssertUnwindSafe(|| v.erase(item))).is_err());
            assert_eq!(drops.get(), 1);
            assert_eq!(v.len(), 9);
            handles[5].as_ref().unwrap().as_ref().check();
        }
        drop(handles);
        match operation {
            "retain" | "retain_pin_mut" => {
                // Keep the first value, then unwind in the second group when
                // dropping 4. No later slot should reach the predicate.
                let mut visits = Vec::new();
                let mut keep = |v: &Tracked<'_>| {
                    visits.push(v.value.get());
                    v.value.get() == 0
                };
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    if operation == "retain" {
                        h.retain(&mut keep);
                    } else {
                        h.retain_pin_mut(|p| {
                            p.as_ref().check();
                            keep(p.as_ref().get_ref())
                        });
                    }
                }));
                assert!(outcome.is_err());
                assert_eq!(visits, [0, 1, 2, 3, 4]);
                assert_eq!(drops.get(), 4);
                assert_eq!(h.len(), 6);
                assert!(h
                    .iter_pin()
                    .map(|p| {
                        p.check();
                        p.value.get()
                    })
                    .eq([0, 5, 6, 7, 8, 9]));
                drop(h);
            }
            "clear" => {
                assert!(catch_unwind(AssertUnwindSafe(|| h.clear())).is_err());
                assert_eq!(h.len(), 5);
                for p in h.iter_pin() {
                    p.check();
                }
                drop(h);
            }
            "drop" => assert!(catch_unwind(AssertUnwindSafe(|| drop(h))).is_err()),
            _ => drop(h),
        }
        assert_eq!(drops.get(), 10);
    }
}

#[test]
fn pinned_raw_erase_and_unpin_conversion() {
    let mut h = PinnedHive::with_capacity(10);
    let p = ptr::from_ref(h.insert(1).as_ref().get_ref());
    let q = ptr::from_ref(h.emplace(|| 2).as_ref().get_ref());
    let mut v = h.pinned_access();
    let mut keep = v.insert(3);
    // SAFETY: p is live with no handle or reference.
    unsafe { v.erase_raw(p) };
    *keep.as_mut() += 1;
    // SAFETY: q is still live and unborrowed.
    unsafe { h.erase_raw(q) };
    assert!(h.into_hive().into_iter().eq([4]));
}

#[test]
fn poll_async_tasks_after_insertion() {
    async fn task(n: usize) -> usize {
        n
    }
    let mut h = PinnedHive::new();
    let mut view = h.pinned_access();
    let mut a = view.insert(task(42));
    let b = view.insert(task(10));
    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(a.as_mut().poll(&mut cx), Poll::Ready(42));
    view.erase(a).unwrap();
    view.erase(b).unwrap();
    assert!(h.is_empty());
}

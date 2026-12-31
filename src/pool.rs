//! Safe object-pool wrappers around [`Hive`].
//!
//! [`Pool<T>`] is a single-threaded pool that hands out [`Pooled`] guards.
//!
#![cfg_attr(
    feature = "std",
    doc = "The `std` feature also provides [`SyncPool<T>`], a thread-safe pool \
           that hands out [`SyncPooled`] guards."
)]
#![cfg_attr(
    not(feature = "std"),
    doc = "Enable the `std` feature to use `SyncPool<T>`, a thread-safe pool \
           that hands out `SyncPooled` guards."
)]
//!
//! # Why pools?
//!
//! Callers insert elements and receive RAII guards that automatically erase
//! their element on drop.
//! Direct references (`&T`/`&mut T`) are handed out safely because the guards
//! enforce exclusive ownership and automatic cleanup.
//!
//! # Safety model
//!
//! Pools are safe because:
//! - Only insertion and metadata (`len`, `is_empty`, `capacity`) are exposed.
//! - Each guard uniquely owns its element. Guards are not cloneable.
//! - An occupied slot stays in its original group until release. Pools never
//!   move live slots or transfer groups. This also holds during initialization
//!   and destruction, when the slot is pending and hidden from the caller.
//! - Dropping a guard erases its element. Forgetting a guard can leak it.
//! - Pinned guards require storage that remains valid even if the guard and
//!   pool are both forgotten.
//!
//! The backing `Hive` is always accessed under the pool's internal invariants,
//! so no raw pointer management is exposed to the caller.

use crate::allocator::{Allocator, Global};
use crate::hive::Slot;
use crate::{BlockCapacityLimits, Hive, InvalidBlockCapacityLimits};
use core::cell::RefCell;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
#[cfg(feature = "std")]
use core::panic::{RefUnwindSafe, UnwindSafe};
#[cfg(feature = "pin-init")]
use core::pin::Pin;
use core::ptr::NonNull;

#[cfg(feature = "pin-init")]
use crate::hive::pin_init_slot;
#[cfg(feature = "std")]
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

struct PoolStorage<T, A: Allocator> {
    hive: Hive<T, A>,
    // Pending slots are occupied in the hive's metadata to prevent reuse.
    // The pool retains an owner until each initialization or removal finishes.
    pending: usize,
}

impl<T, A: Allocator + Clone> PoolStorage<T, A> {
    fn new(hive: Hive<T, A>) -> Self {
        Self { hive, pending: 0 }
    }

    fn len(&self) -> usize {
        self.hive.len() - self.pending
    }

    #[cfg(feature = "pin-init")]
    fn reserve_slot(&mut self) -> Slot<T, A> {
        // The backing hive is private and never exposes pending values.
        let slot = unsafe { self.hive.reserve_uninitialized_slot() };
        self.pending += 1;
        slot
    }

    #[cfg(feature = "pin-init")]
    fn finish_insertion(&mut self) {
        self.pending -= 1;
    }

    fn begin_removal(&mut self) {
        self.pending += 1;
    }

    #[inline]
    unsafe fn release_slot(&mut self, slot: &Slot<T, A>) {
        self.hive.release_slot_without_drop(slot);
        self.pending -= 1;
    }
}

// Keep the slot unavailable until the element's drop glue finishes, including
// on unwind. The release callback acquires the metadata borrow or lock anew.
unsafe fn drop_slot<T>(ptr: NonNull<T>, release: impl FnOnce()) {
    struct Release<F: FnOnce()>(Option<F>);

    impl<F: FnOnce()> Drop for Release<F> {
        fn drop(&mut self) {
            (self.0.take().unwrap())();
        }
    }

    let _release = Release(Some(release));
    ptr.as_ptr().drop_in_place();
}

#[cfg(feature = "std")]
fn lock_storage<T, A: Allocator>(
    storage: &Mutex<PoolStorage<T, A>>,
) -> MutexGuard<'_, PoolStorage<T, A>> {
    storage.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A safe single-threaded object pool backed by [`Hive`].
///
/// `Pool` restricts the `Hive` API to insertion and metadata, hiding raw
/// pointer manipulation. Inserted objects are represented by [`Pooled`] guards,
/// which erase their element when dropped. The restricted API is what makes it
/// sound to hand out `&T`/`&mut T` references while the pool remains available.
///
/// `Pool` is not `Sync`.
#[cfg_attr(
    feature = "std",
    doc = "Use [`SyncPool`] to share a pool between threads."
)]
#[cfg_attr(
    not(feature = "std"),
    doc = "Enable the `std` feature to use `SyncPool` to share a pool between threads."
)]
///
/// # Examples
///
/// ```
/// use hive::Pool;
///
/// let pool = Pool::new();
/// let mut guard = pool.insert(42u32);
/// assert_eq!(*guard, 42);
/// *guard = 99;
/// assert_eq!(*guard, 99);
/// drop(guard); // element erased from pool
/// assert!(pool.is_empty());
/// ```
pub struct Pool<T, A: Allocator + Clone = Global> {
    storage: RefCell<PoolStorage<T, A>>,
}

/// A live object stored in a [`Pool`].
///
/// Provides `Deref`/`DerefMut` access to the underlying `T`. When the guard is
/// dropped, the element is erased from the pool.
///
/// Releasing the slot takes O(1) time plus the cost of dropping `T`.
/// `Pooled` is tied to a single-threaded pool.
///
/// # Panic safety
///
/// Dropping a guard erases its element from the pool. If `T::drop` panics while
/// the guard is being dropped, its slot is still removed during unwinding.
pub struct Pooled<'a, T, A: Allocator + Clone = Global> {
    pool: &'a Pool<T, A>,
    slot: Slot<T, A>,
    _not_send_sync: PhantomData<&'a mut T>,
}

impl<T> Pool<T, Global> {
    /// Creates an empty pool.
    ///
    /// Uses the global allocator and default block capacity limits.
    pub fn new() -> Self {
        Self::new_in(Global)
    }

    /// Creates an empty pool with space pre-allocated for at least `capacity`
    /// elements.
    ///
    /// Equivalent to constructing a new pool and calling
    /// [`reserve`](Hive::reserve) on the backing hive.
    pub fn with_capacity(capacity: usize) -> Self {
        Self::with_capacity_in(capacity, Global)
    }

    /// Creates an empty pool with custom block capacity limits.
    ///
    /// Returns [`InvalidBlockCapacityLimits`] if limits are out of bounds.
    pub fn try_new(limits: BlockCapacityLimits) -> Result<Self, InvalidBlockCapacityLimits> {
        Self::try_new_in(Global, limits)
    }
}

impl<T, A: Allocator + Clone> Pool<T, A> {
    /// Creates an empty pool using `allocator`.
    pub fn new_in(allocator: A) -> Self {
        Self {
            storage: RefCell::new(PoolStorage::new(Hive::new_in(allocator))),
        }
    }

    /// Creates an empty pool using `allocator` with space for at least
    /// `capacity` elements.
    pub fn with_capacity_in(capacity: usize, allocator: A) -> Self {
        let mut pool = Self::new_in(allocator);
        pool.storage.get_mut().hive.reserve(capacity);
        pool
    }

    /// Creates an empty pool using `allocator` and custom block capacity
    /// limits.
    ///
    /// Returns [`InvalidBlockCapacityLimits`] if limits are out of bounds.
    pub fn try_new_in(
        allocator: A,
        limits: BlockCapacityLimits,
    ) -> Result<Self, InvalidBlockCapacityLimits> {
        Ok(Self {
            storage: RefCell::new(PoolStorage::new(Hive::try_new_in(allocator, limits)?)),
        })
    }

    /// Inserts `value` into the pool and returns a [`Pooled`] guard that
    /// provides `Deref`/`DerefMut` access.
    ///
    /// The element is automatically erased from the pool when the guard is
    /// dropped.
    ///
    /// # Examples
    ///
    /// ```
    /// use hive::Pool;
    ///
    /// let pool = Pool::new();
    /// {
    ///     let guard = pool.insert(42);
    ///     assert_eq!(*guard, 42);
    ///     assert_eq!(pool.len(), 1);
    /// }
    /// assert!(pool.is_empty());
    /// ```
    pub fn insert(&self, value: T) -> Pooled<'_, T, A> {
        // Keep value here so a reservation panic releases the borrow before T::drop.
        let mut storage = self.storage.borrow_mut();
        // SAFETY: Initialize the fresh slot before releasing the borrow.
        let slot = unsafe { storage.hive.reserve_uninitialized_slot() };
        unsafe { slot.ptr.as_ptr().write(value) };
        self.guard(slot)
    }

    fn guard(&self, slot: Slot<T, A>) -> Pooled<'_, T, A> {
        Pooled {
            pool: self,
            slot,
            _not_send_sync: PhantomData,
        }
    }

    /// Constructs a value from a closure and inserts it.
    ///
    /// The closure runs before pool insertion, so a panic in the closure
    /// leaves the pool unchanged.
    pub fn emplace<F>(&self, f: F) -> Pooled<'_, T, A>
    where
        F: FnOnce() -> T,
    {
        self.insert(f())
    }

    /// Inserts `T::default()`, then calls `f` on the initialized element.
    ///
    /// If `f` panics, the guard erases the element during unwinding.
    pub fn insert_with<F>(&self, f: F) -> Pooled<'_, T, A>
    where
        T: Default,
        F: FnOnce(&mut T),
    {
        let mut value = self.insert(T::default());
        f(&mut value);
        value
    }

    /// Pin-initializes an element in-place in the pool and returns a
    /// pinned [`Pooled`] guard.
    ///
    /// The initializer receives a pinned, uninitialized slot through
    /// [`pin_init::PinUninit`]. The element is considered inserted only if the
    /// initializer succeeds; on error, the pool remains unchanged apart from any
    /// allocation that may be retained for later reuse.
    ///
    /// Requires the `pin-init` feature and a [`StaticAllocator`](crate::allocator::StaticAllocator)
    /// so forgetting the guard and pool cannot invalidate the pinned value.
    ///
    /// ```compile_fail,E0277
    /// use hive::{allocator::Allocator, Pool};
    /// fn pin<A: Allocator + Clone>(pool: &Pool<u32, A>) {
    ///     let _ = pool.insert_pin_init::<_, core::convert::Infallible>(1u32);
    /// }
    /// ```
    ///
    /// # Panics
    ///
    /// The process aborts if the initializer unwinds. Use `Err` to report a
    /// recoverable initialization failure.
    #[cfg(feature = "pin-init")]
    pub fn insert_pin_init<I, E>(&self, init: I) -> Result<Pin<Pooled<'_, T, A>>, E>
    where
        A: crate::allocator::StaticAllocator,
        I: pin_init::Init<T, E>,
    {
        let slot = self.storage.borrow_mut().reserve_slot();
        if let Err(error) = unsafe { pin_init_slot(slot.ptr, init) } {
            unsafe { self.storage.borrow_mut().release_slot(&slot) };
            return Err(error);
        }
        self.storage.borrow_mut().finish_insertion();
        // Moving the guard leaves the pointee in place until it is dropped.
        Ok(unsafe { Pin::new_unchecked(self.guard(slot)) })
    }

    /// Returns the number of live objects in the pool.
    pub fn len(&self) -> usize {
        self.storage.borrow().len()
    }

    /// Returns `true` if the pool contains no live objects.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the total element capacity of the backing hive.
    ///
    /// This includes both live and reserved (empty) slots.
    pub fn capacity(&self) -> usize {
        self.storage.borrow().hive.capacity()
    }
}

impl<T> Default for Pool<T, Global> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, A: Allocator + Clone> Deref for Pooled<'_, T, A> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        // SAFETY: each `Pooled` guard is created from a fresh insertion and is
        // not cloneable, so it is the only safe owner of this element reference.
        unsafe { self.slot.ptr.as_ref() }
    }
}

impl<T, A: Allocator + Clone> DerefMut for Pooled<'_, T, A> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: mutable access requires `&mut self`, and the guard uniquely
        // owns its element until drop.
        unsafe { self.slot.ptr.as_mut() }
    }
}

impl<T, A: Allocator + Clone> Drop for Pooled<'_, T, A> {
    fn drop(&mut self) {
        if !core::mem::needs_drop::<T>() {
            // SAFETY: The guard owns the occupied slot and T has no drop glue.
            unsafe {
                self.pool
                    .storage
                    .borrow_mut()
                    .hive
                    .release_slot_without_drop(&self.slot);
            }
            return;
        }

        self.pool.storage.borrow_mut().begin_removal();
        // The guard owns this slot, and the pool borrow keeps it allocated.
        unsafe {
            drop_slot(self.slot.ptr, || {
                self.pool.storage.borrow_mut().release_slot(&self.slot);
            });
        }
    }
}

/// A thread-safe object pool backed by [`Hive`].
///
/// Unlike [`Pool`], `SyncPool` wraps the hive in `Arc<Mutex<...>>`, allowing
/// the pool handle to be cloned and shared across threads. Each [`SyncPooled`]
/// guard provides direct access to a single live element; pool metadata
/// mutations are serialized by the internal mutex.
///
/// `SyncPool` requires the `std` feature.
///
/// # Examples
///
/// ```
/// use hive::SyncPool;
///
/// let pool = SyncPool::new();
/// let mut guard = pool.insert(42u32);
/// assert_eq!(*guard, 42);
/// *guard = 100;
/// drop(guard);
/// ```
#[cfg(feature = "std")]
pub struct SyncPool<T, A: Allocator + Clone = Global> {
    storage: Arc<Mutex<PoolStorage<T, A>>>,
}

/// A live object stored in a [`SyncPool`].
///
/// Provides `Deref`/`DerefMut` access. Dropping the guard erases the element
/// from the pool (acquiring the mutex to do so). The guard implements `Send`
/// when `T` and `A` are `Send`, and `Sync` when `T: Sync` and `A: Send`.
///
/// Releasing the slot takes O(1) metadata work, excluding lock waits,
/// dropping `T` and destroying the pool if this is its last owner.
///
/// # Panic safety
///
/// Dropping a guard erases its element from the pool. If `T::drop` panics while
/// the guard is being dropped, its slot is still removed during unwinding.
#[cfg(feature = "std")]
pub struct SyncPooled<T, A: Allocator + Clone = Global> {
    storage: Arc<Mutex<PoolStorage<T, A>>>,
    slot: Slot<T, A>,
    _owns_element: PhantomData<T>,
}

#[cfg(feature = "std")]
impl<T> SyncPool<T, Global> {
    /// Creates an empty synchronized pool.
    ///
    /// Uses the global allocator and default block capacity limits.
    pub fn new() -> Self {
        Self::new_in(Global)
    }

    /// Creates an empty synchronized pool with space pre-allocated for at
    /// least `capacity` elements.
    pub fn with_capacity(capacity: usize) -> Self {
        Self::with_capacity_in(capacity, Global)
    }

    /// Creates an empty synchronized pool with custom block capacity limits.
    ///
    /// Returns [`InvalidBlockCapacityLimits`] if limits are out of bounds.
    pub fn try_new(limits: BlockCapacityLimits) -> Result<Self, InvalidBlockCapacityLimits> {
        Self::try_new_in(Global, limits)
    }
}

#[cfg(feature = "std")]
impl<T, A: Allocator + Clone> Clone for SyncPool<T, A> {
    fn clone(&self) -> Self {
        Self {
            storage: self.storage.clone(),
        }
    }
}

#[cfg(feature = "std")]
impl<T, A: Allocator + Clone> SyncPool<T, A> {
    /// Creates an empty synchronized pool using `allocator`.
    pub fn new_in(allocator: A) -> Self {
        Self {
            storage: Arc::new(Mutex::new(PoolStorage::new(Hive::new_in(allocator)))),
        }
    }

    /// Creates an empty synchronized pool using `allocator` with space for at
    /// least `capacity` elements.
    pub fn with_capacity_in(capacity: usize, allocator: A) -> Self {
        let pool = Self::new_in(allocator);
        lock_storage(&pool.storage).hive.reserve(capacity);
        pool
    }

    /// Creates an empty synchronized pool using `allocator` and custom block
    /// capacity limits.
    ///
    /// Returns [`InvalidBlockCapacityLimits`] if limits are out of bounds.
    pub fn try_new_in(
        allocator: A,
        limits: BlockCapacityLimits,
    ) -> Result<Self, InvalidBlockCapacityLimits> {
        Ok(Self {
            storage: Arc::new(Mutex::new(PoolStorage::new(Hive::try_new_in(
                allocator, limits,
            )?))),
        })
    }

    /// Inserts `value` and returns a [`SyncPooled`] guard.
    ///
    /// The guard can be moved independently of the pool handle and implements
    /// `Send`/`Sync` when the element and allocator types allow it.
    ///
    /// # Examples
    ///
    /// ```
    /// use hive::SyncPool;
    ///
    /// let pool = SyncPool::new();
    /// let guard = pool.insert("hello");
    /// assert_eq!(*guard, "hello");
    /// ```
    pub fn insert(&self, value: T) -> SyncPooled<T, A> {
        // Keep value here so a reservation panic unlocks the pool before T::drop.
        let mut storage = lock_storage(&self.storage);
        // SAFETY: Initialize the fresh slot before releasing the lock.
        let slot = unsafe { storage.hive.reserve_uninitialized_slot() };
        unsafe { slot.ptr.as_ptr().write(value) };
        self.guard(slot)
    }

    fn guard(&self, slot: Slot<T, A>) -> SyncPooled<T, A> {
        SyncPooled {
            storage: self.storage.clone(),
            slot,
            _owns_element: PhantomData,
        }
    }

    /// Constructs a value from a closure and inserts it.
    ///
    /// The closure runs before the pool lock is acquired, so expensive
    /// construction does not block unrelated pool operations.
    pub fn emplace<F>(&self, f: F) -> SyncPooled<T, A>
    where
        F: FnOnce() -> T,
    {
        self.insert(f())
    }

    /// Inserts `T::default()`, then calls `f` on the initialized element.
    ///
    /// If `f` panics, the guard erases the element during unwinding.
    pub fn insert_with<F>(&self, f: F) -> SyncPooled<T, A>
    where
        T: Default,
        F: FnOnce(&mut T),
    {
        let mut value = self.insert(T::default());
        f(&mut value);
        value
    }

    /// Pin-initializes an element in-place in the pool and returns a
    /// pinned [`SyncPooled`] guard.
    ///
    /// The initializer receives a pinned, uninitialized slot through
    /// [`pin_init::PinUninit`]. The element is considered inserted only if the
    /// initializer succeeds; on error, the pool remains unchanged apart from any
    /// allocation that may be retained for later reuse.
    ///
    /// Requires the `pin-init` feature and a [`StaticAllocator`](crate::allocator::StaticAllocator)
    /// so forgetting the guard and pool cannot invalidate the pinned value.
    ///
    /// ```compile_fail,E0277
    /// use hive::{allocator::Allocator, SyncPool};
    /// fn pin<A: Allocator + Clone>(pool: &SyncPool<u32, A>) {
    ///     let _ = pool.insert_pin_init::<_, core::convert::Infallible>(1u32);
    /// }
    /// ```
    ///
    /// # Panics
    ///
    /// The process aborts if the initializer unwinds. Use `Err` to report a
    /// recoverable initialization failure.
    #[cfg(feature = "pin-init")]
    pub fn insert_pin_init<I, E>(&self, init: I) -> Result<Pin<SyncPooled<T, A>>, E>
    where
        A: crate::allocator::StaticAllocator,
        I: pin_init::Init<T, E>,
    {
        let slot = lock_storage(&self.storage).reserve_slot();
        if let Err(error) = unsafe { pin_init_slot(slot.ptr, init) } {
            unsafe { lock_storage(&self.storage).release_slot(&slot) };
            return Err(error);
        }
        lock_storage(&self.storage).finish_insertion();
        // Moving the guard leaves the pointee in place until it is dropped.
        Ok(unsafe { Pin::new_unchecked(self.guard(slot)) })
    }

    /// Returns the number of live objects in the pool.
    pub fn len(&self) -> usize {
        lock_storage(&self.storage).len()
    }

    /// Returns `true` if the pool contains no live objects.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the total element capacity of the backing hive.
    ///
    /// This includes both live and reserved (empty) slots.
    pub fn capacity(&self) -> usize {
        lock_storage(&self.storage).hive.capacity()
    }
}

#[cfg(feature = "std")]
impl<T> Default for SyncPool<T, Global> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "std")]
impl<T, A: Allocator + Clone> Deref for SyncPooled<T, A> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        // SAFETY: `SyncPooled` is unique for its element and is not cloneable.
        // Pool operations may mutate metadata concurrently, but they do not move
        // active elements. Erasure happens only through this guard's `Drop`.
        unsafe { self.slot.ptr.as_ref() }
    }
}

#[cfg(feature = "std")]
impl<T, A: Allocator + Clone> DerefMut for SyncPooled<T, A> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: mutable access requires `&mut self`, and no other safe handle
        // to this element can exist.
        unsafe { self.slot.ptr.as_mut() }
    }
}

#[cfg(feature = "std")]
impl<T, A: Allocator + Clone> Drop for SyncPooled<T, A> {
    fn drop(&mut self) {
        if !core::mem::needs_drop::<T>() {
            // SAFETY: The guard owns the occupied slot and T has no drop glue.
            unsafe {
                lock_storage(&self.storage)
                    .hive
                    .release_slot_without_drop(&self.slot);
            }
            return;
        }

        lock_storage(&self.storage).begin_removal();
        // The guard owns this slot and keeps the allocation alive via its Arc.
        unsafe {
            drop_slot(self.slot.ptr, || {
                lock_storage(&self.storage).release_slot(&self.slot);
            });
        }
    }
}

// The guard keeps the storage alive. Only its owner can mutate the value,
// and the group is accessed only under the storage lock to release the slot.
#[cfg(feature = "std")]
unsafe impl<T: Send, A: Allocator + Clone + Send> Send for SyncPooled<T, A> {}

#[cfg(feature = "std")]
unsafe impl<T: Sync, A: Allocator + Clone + Send> Sync for SyncPooled<T, A> {}

// The slot's group pointer is used only under the mutex. Preserve the bounds
// of the element pointer and PhantomData<T> without exposing the allocator.
#[cfg(feature = "std")]
impl<T: RefUnwindSafe, A: Allocator + Clone> RefUnwindSafe for SyncPooled<T, A> {}

#[cfg(feature = "std")]
impl<T: RefUnwindSafe + UnwindSafe, A: Allocator + Clone> UnwindSafe for SyncPooled<T, A> {}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use crate::allocator::AllocError;
    use crate::group::ADDRESS_CHECKS;
    use alloc::rc::Rc;
    use core::alloc::Layout;
    use core::cell::Cell;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::TryLockError;

    #[test]
    fn sync_pooled_unwind_safety_does_not_require_allocator_bounds() {
        // Type-check both shared and owned captures for any pool allocator.
        fn check<A: Allocator + Clone>(guard: SyncPooled<u32, A>) {
            assert_eq!(catch_unwind(|| *guard).unwrap(), 42);
            catch_unwind(move || drop(guard)).unwrap();
        }

        let pool = SyncPool::new();
        check(pool.insert(42));
        assert!(pool.is_empty());
    }

    #[derive(Clone)]
    struct FailAlloc;

    // SAFETY: No allocation ever succeeds.
    unsafe impl Allocator for FailAlloc {
        fn allocate(&self, _: Layout) -> Result<NonNull<[u8]>, AllocError> {
            Err(AllocError)
        }

        unsafe fn deallocate(&self, _: NonNull<u8>, _: Layout) {
            unreachable!()
        }
    }

    #[test]
    fn pool_failed_insert_releases_borrow_before_dropping_value() {
        struct Probe<'a>(Rc<Pool<Self, FailAlloc>>, &'a Cell<bool>);
        impl Drop for Probe<'_> {
            fn drop(&mut self) {
                // Avoid a second panic during unwinding if the borrow is still held.
                self.1.set(self.0.storage.try_borrow().is_ok());
            }
        }

        let released = Cell::new(false);
        let pool = Rc::new(Pool::new_in(FailAlloc));
        let value = Probe(pool.clone(), &released);
        assert!(catch_unwind(AssertUnwindSafe(|| drop(pool.insert(value)))).is_err());
        assert!(released.get());
        assert!(pool.is_empty());
    }

    #[test]
    fn sync_pool_failed_insert_unlocks_before_dropping_value() {
        struct Probe<'a>(SyncPool<Self, FailAlloc>, &'a Cell<bool>);
        impl Drop for Probe<'_> {
            fn drop(&mut self) {
                // A poisoned lock is available to the pool. Avoid blocking on a regression.
                self.1.set(!matches!(
                    self.0.storage.try_lock(),
                    Err(TryLockError::WouldBlock)
                ));
            }
        }

        let released = Cell::new(false);
        let pool = SyncPool::new_in(FailAlloc);
        let value = Probe(pool.clone(), &released);
        assert!(catch_unwind(AssertUnwindSafe(|| drop(pool.insert(value)))).is_err());
        assert!(released.get());
        assert!(pool.is_empty());
    }

    #[test]
    fn pool_release_skips_lookup_across_group_and_slot_reuse() {
        fn exercise<G: Deref<Target = u16>>(insert: impl Fn(u16) -> G) {
            let mut guards = core::array::from_fn::<_, 12, _>(|i| Some(insert(i as u16)));
            // Retire the middle group, then open a hole in each neighbor.
            for i in [6, 4, 7, 5, 1, 10] {
                drop(guards[i].take());
            }
            let replacements = (12..18).map(insert).collect::<std::vec::Vec<_>>();
            for (i, guard) in guards.iter().enumerate() {
                if let Some(guard) = guard {
                    assert_eq!(**guard, i as u16);
                }
            }
            assert!(replacements.iter().map(|g| **g).eq(12..18));
            drop(guards);
            drop(replacements);
        }

        let limits = BlockCapacityLimits::new(4, 4);
        let pool = Pool::try_new(limits).unwrap();
        let sync = SyncPool::try_new(limits).unwrap();
        ADDRESS_CHECKS.set(0);
        exercise(|v| pool.insert(v));
        exercise(|v| sync.insert(v));
        assert_eq!((pool.len(), pool.capacity()), (0, 12));
        assert_eq!((sync.len(), sync.capacity()), (0, 12));
        assert_eq!(ADDRESS_CHECKS.get(), 0);
    }

    #[test]
    fn pool_release_recovers_indices_across_slot_strides() {
        fn exercise<T: Default, G: Deref<Target = T>>(insert: impl Fn(T) -> G) {
            let mut guards = core::array::from_fn::<_, 12, _>(|_| Some(insert(T::default())));
            let address = |g: &G| core::ptr::from_ref(&**g).addr();
            let original = guards.each_ref().map(|g| address(g.as_ref().unwrap()));
            let mut expected = original;
            expected.sort_unstable();
            assert!(expected.windows(2).all(|w| w[0] != w[1]));

            // Retire the middle group and leave a hole in each neighbor.
            for i in [6, 4, 7, 5, 1, 10] {
                drop(guards[i].take());
            }
            for g in &mut guards {
                g.get_or_insert_with(|| insert(T::default()));
            }
            let mut actual = guards.each_ref().map(|g| address(g.as_ref().unwrap()));
            for i in [0, 2, 3, 8, 9, 11] {
                assert_eq!(actual[i], original[i]);
            }
            // Vacancies may be filled in any order, including for ZSTs.
            actual.sort_unstable();
            assert_eq!(actual, expected);
        }

        fn check<T: Default>() {
            let limits = BlockCapacityLimits::new(4, 4);
            let pool = Pool::<T>::try_new(limits).unwrap();
            let sync = SyncPool::<T>::try_new(limits).unwrap();
            ADDRESS_CHECKS.set(0);
            exercise(|v| pool.insert(v));
            exercise(|v| sync.insert(v));
            assert_eq!((pool.len(), pool.capacity()), (0, 12));
            assert_eq!((sync.len(), sync.capacity()), (0, 12));
            assert_eq!(ADDRESS_CHECKS.get(), 0);
        }

        #[derive(Default)]
        #[repr(align(64))]
        struct AlignedZst;

        // A six-byte stride with index recovery after drop_in_place.
        #[derive(Default)]
        struct WithDrop([u8; 5]);
        impl Drop for WithDrop {
            fn drop(&mut self) {
                assert_eq!(self.0, [0; 5]);
            }
        }

        check::<()>();
        check::<AlignedZst>();
        check::<u8>();
        check::<[u8; 3]>();
        check::<[u8; 5]>();
        check::<[u8; 27]>();
        check::<WithDrop>();
    }

    #[test]
    fn pool_release_with_drop_glue_skips_lookup() {
        use alloc::boxed::Box;

        let pool = Pool::new();
        let sync = SyncPool::new();
        ADDRESS_CHECKS.set(0);
        drop(pool.insert(Box::new(1)));
        drop(sync.insert(Box::new(2)));
        assert_eq!(ADDRESS_CHECKS.get(), 0);
    }

    #[cfg(feature = "pin-init")]
    #[test]
    fn pool_pin_init_rollback_and_release_skip_lookup() {
        use pin_init::{init_from_closure, InitResult, PinUninit};

        fn fail() -> impl pin_init::Init<u32, ()> {
            init_from_closure(|slot: PinUninit<'_, u32>| -> InitResult<'_, u32, ()> {
                Err(slot.init_err(()))
            })
        }

        let pool = Pool::new();
        let sync = SyncPool::new();
        ADDRESS_CHECKS.set(0);
        assert!(pool.insert_pin_init(fail()).is_err());
        assert!(sync.insert_pin_init(fail()).is_err());
        drop(
            pool.insert_pin_init::<_, core::convert::Infallible>(1)
                .unwrap(),
        );
        drop(
            sync.insert_pin_init::<_, core::convert::Infallible>(2)
                .unwrap(),
        );
        assert!(pool.is_empty() && sync.is_empty());
        assert_eq!(ADDRESS_CHECKS.get(), 0);
    }
}

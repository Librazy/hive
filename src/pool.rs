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
//! - Dropping a guard erases its element. Forgetting a guard can leak it.
//! - Pinned guards require storage that remains valid even if the guard and
//!   pool are both forgotten.
//!
//! The backing `Hive` is always accessed under the pool's internal invariants,
//! so no raw pointer management is exposed to the caller.

use crate::allocator::{Allocator, Global};
use crate::{BlockCapacityLimits, Hive, InvalidBlockCapacityLimits};
use core::cell::RefCell;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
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
    fn reserve_slot(&mut self) -> NonNull<T> {
        // The backing hive is private and never exposes pending values.
        let ptr = unsafe { self.hive.reserve_uninitialized_slot() };
        self.pending += 1;
        ptr
    }

    #[cfg(feature = "pin-init")]
    fn finish_insertion(&mut self) {
        self.pending -= 1;
    }

    fn begin_removal(&mut self) {
        self.pending += 1;
    }

    unsafe fn release_slot(&mut self, ptr: NonNull<T>) {
        self.hive.release_slot_without_drop(ptr);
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
/// `Pooled` is tied to a single-threaded pool.
///
/// # Panic safety
///
/// Dropping a guard erases its element from the pool. If `T::drop` panics while
/// the guard is being dropped, its slot is still removed during unwinding.
pub struct Pooled<'a, T, A: Allocator + Clone = Global> {
    pool: &'a Pool<T, A>,
    ptr: NonNull<T>,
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
        let mut storage = self.storage.borrow_mut();
        let ptr = unsafe { storage.hive.reserve_uninitialized_slot() };
        unsafe { ptr.as_ptr().write(value) };
        self.guard(ptr)
    }

    fn guard(&self, ptr: NonNull<T>) -> Pooled<'_, T, A> {
        Pooled {
            pool: self,
            ptr,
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
        let ptr = self.storage.borrow_mut().reserve_slot();
        if let Err(error) = unsafe { pin_init_slot(ptr, init) } {
            unsafe { self.storage.borrow_mut().release_slot(ptr) };
            return Err(error);
        }
        self.storage.borrow_mut().finish_insertion();
        // Moving the guard leaves the pointee in place until it is dropped.
        Ok(unsafe { Pin::new_unchecked(self.guard(ptr)) })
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
        unsafe { self.ptr.as_ref() }
    }
}

impl<T, A: Allocator + Clone> DerefMut for Pooled<'_, T, A> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: mutable access requires `&mut self`, and the guard uniquely
        // owns its element until drop.
        unsafe { self.ptr.as_mut() }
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
                    .release_slot_without_drop(self.ptr);
            }
            return;
        }

        self.pool.storage.borrow_mut().begin_removal();
        // The guard owns this slot, and the pool borrow keeps it allocated.
        unsafe {
            drop_slot(self.ptr, || {
                self.pool.storage.borrow_mut().release_slot(self.ptr);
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
/// # Panic safety
///
/// Dropping a guard erases its element from the pool. If `T::drop` panics while
/// the guard is being dropped, its slot is still removed during unwinding.
#[cfg(feature = "std")]
pub struct SyncPooled<T, A: Allocator + Clone = Global> {
    storage: Arc<Mutex<PoolStorage<T, A>>>,
    ptr: NonNull<T>,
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
        let mut storage = lock_storage(&self.storage);
        let ptr = unsafe { storage.hive.reserve_uninitialized_slot() };
        unsafe { ptr.as_ptr().write(value) };
        self.guard(ptr)
    }

    fn guard(&self, ptr: NonNull<T>) -> SyncPooled<T, A> {
        SyncPooled {
            storage: self.storage.clone(),
            ptr,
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
        let ptr = lock_storage(&self.storage).reserve_slot();
        if let Err(error) = unsafe { pin_init_slot(ptr, init) } {
            unsafe { lock_storage(&self.storage).release_slot(ptr) };
            return Err(error);
        }
        lock_storage(&self.storage).finish_insertion();
        // Moving the guard leaves the pointee in place until it is dropped.
        Ok(unsafe { Pin::new_unchecked(self.guard(ptr)) })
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
        unsafe { self.ptr.as_ref() }
    }
}

#[cfg(feature = "std")]
impl<T, A: Allocator + Clone> DerefMut for SyncPooled<T, A> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: mutable access requires `&mut self`, and no other safe handle
        // to this element can exist.
        unsafe { self.ptr.as_mut() }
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
                    .release_slot_without_drop(self.ptr);
            }
            return;
        }

        lock_storage(&self.storage).begin_removal();
        // The guard owns this slot and keeps the allocation alive via its Arc.
        unsafe {
            drop_slot(self.ptr, || {
                lock_storage(&self.storage).release_slot(self.ptr);
            });
        }
    }
}

#[cfg(feature = "std")]
unsafe impl<T: Send, A: Allocator + Clone + Send> Send for SyncPooled<T, A> {}

#[cfg(feature = "std")]
unsafe impl<T: Sync, A: Allocator + Clone + Send> Sync for SyncPooled<T, A> {}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use crate::allocator::AllocError;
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
}

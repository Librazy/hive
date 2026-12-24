//! Only fresh insertions through the exclusive views can issue an Element.
//! For the entire original borrow, operations here
//! may touch metadata, vacant slots and new values, but must leave every
//! other live slot alone. This applies on unwind and during callbacks too.
//! Never expose the backing hive, even by consuming the view. Handles and
//! converted references can outlive the view itself.

use crate::allocator::{Allocator, Global};
use crate::{BlockCapacityLimits, Hive};
use core::fmt;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::ptr::NonNull;

/// Exclusive access to one occupied slot, issued by [`StableAccess`].
///
/// Dropping this handle leaves the element in its hive. To destroy the
/// element, pass the handle to [`StableAccess::erase`]. Dereferencing borrows
/// the handle, so you cannot erase an element while it is borrowed.
///
/// ```compile_fail
/// let mut h = hive::Hive::new();
/// let mut view = h.stable_access();
/// let item = view.insert(1);
/// let borrowed = &*item;
/// view.erase(item).unwrap();
/// println!("{borrowed}");
/// ```
///
/// Consuming the handle gives up the ability to erase through it.
///
/// ```compile_fail
/// let mut h = hive::Hive::new();
/// let mut view = h.stable_access();
/// let item = view.insert(1);
/// let value = item.into_mut();
/// view.erase(item).unwrap();
/// *value += 1;
/// ```
#[repr(transparent)]
pub struct Element<'h, T> {
    ptr: NonNull<T>,
    // Invariant in T, just like an exclusive reference.
    borrow: PhantomData<&'h mut T>,
}

impl<'h, T> Element<'h, T> {
    /// # Safety
    /// The caller must own the fresh slot exclusively for 'h and issue
    /// exactly one handle. Only the restricted views may construct handles.
    pub(crate) unsafe fn new(ptr: *mut T) -> Self {
        Self {
            ptr: NonNull::new(ptr).expect("null hive slot"),
            borrow: PhantomData,
        }
    }

    /// Returns the slot address. A raw pointer does not keep the hive borrowed.
    pub fn as_ptr(&self) -> *const T {
        self.ptr.as_ptr()
    }

    /// Returns the writable slot address. The caller must respect live borrows.
    pub fn as_mut_ptr(&mut self) -> *mut T {
        self.ptr.as_ptr()
    }

    /// Trades the handle for a shared borrow lasting up to the original hive borrow.
    pub fn into_ref(self) -> &'h T {
        // SAFETY: Consuming the handle prevents further mutation or erasure
        // through it. The view preserves this slot for 'h.
        unsafe { self.ptr.as_ref() }
    }

    /// Trades the handle for an exclusive borrow lasting up to the original hive borrow.
    pub fn into_mut(mut self) -> &'h mut T {
        // SAFETY: The sole handle is consumed and the view preserves this slot for 'h.
        unsafe { self.ptr.as_mut() }
    }
}

impl<T> Deref for Element<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: The handle owns access to this live slot for at least this borrow.
        unsafe { self.ptr.as_ref() }
    }
}

impl<T> DerefMut for Element<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: This is the only handle and it is exclusively borrowed.
        unsafe { self.ptr.as_mut() }
    }
}

impl<T> AsRef<T> for Element<'_, T> {
    fn as_ref(&self) -> &T {
        self
    }
}

impl<T> AsMut<T> for Element<'_, T> {
    fn as_mut(&mut self) -> &mut T {
        self
    }
}

impl<T> fmt::Debug for Element<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Element").field(&self.ptr).finish()
    }
}

/// A restricted borrow of a [`Hive`] that keeps inserted elements accessible
/// across further insertions and erasures of other elements.
///
/// Handles keep the owner borrowed even after the view goes out of scope.
///
/// ```compile_fail
/// let mut h = hive::Hive::new();
/// let item = h.stable_access().insert(10);
/// h.clear();
/// println!("{}", *item);
/// ```
pub struct StableAccess<'h, T, A: Allocator = Global> {
    hive: &'h mut Hive<T, A>,
}

impl<T, A: Allocator> Hive<T, A> {
    /// Borrows this hive for insertion and targeted erasure.
    ///
    /// ```
    /// let mut hive = hive::Hive::new();
    /// let mut view = hive.stable_access();
    /// let mut a = view.insert(10);
    /// let b = view.insert(20);
    /// let r = &mut *a;
    /// view.erase(b).unwrap();
    /// view.insert_many(0..100);
    /// *r += 1;
    /// assert_eq!(*a, 11);
    /// assert_eq!(hive.len(), 101);
    /// ```
    pub fn stable_access(&mut self) -> StableAccess<'_, T, A> {
        StableAccess { hive: self }
    }
}

impl<T, A: Allocator> StableAccess<'_, T, A> {
    /// Returns the live element count, including elements without handles.
    pub fn len(&self) -> usize {
        self.hive.len()
    }

    /// Returns whether the hive has no live elements.
    pub fn is_empty(&self) -> bool {
        self.hive.is_empty()
    }

    /// Returns the total slot capacity.
    pub fn capacity(&self) -> usize {
        self.hive.capacity()
    }

    /// Returns the maximum element count.
    pub fn max_size(&self) -> usize {
        self.hive.max_size()
    }

    /// Returns the current block limits.
    pub fn block_capacity_limits(&self) -> BlockCapacityLimits {
        self.hive.block_capacity_limits()
    }
}

impl<'h, T, A: Allocator + Clone> StableAccess<'h, T, A> {
    /// Inserts a value and issues the only handle to its slot.
    pub fn insert(&mut self, value: T) -> Element<'h, T> {
        // SAFETY: Insertion writes a new slot. The original exclusive
        // borrow remains in force for 'h independently of this method call.
        unsafe { Element::new(self.hive.insert_raw_mut(value)) }
    }

    /// Evaluates `f` before reserving a slot, then inserts its result.
    pub fn emplace(&mut self, f: impl FnOnce() -> T) -> Element<'h, T> {
        self.insert(f())
    }

    /// Inserts a default value and edits it in place. If `f` panics,
    /// the edited value stays in the hive without a handle.
    pub fn insert_with(&mut self, f: impl FnOnce(&mut T)) -> Element<'h, T>
    where
        T: Default,
    {
        // SAFETY: The callback has returned and borrowed only the fresh slot.
        unsafe { Element::new(self.hive.insert_with_raw_mut(f)) }
    }

    /// Initializes an `Unpin` value in place. Errors release the slot.
    /// As with `Hive::insert_pin_init`, unwinding from the initializer aborts.
    #[cfg(feature = "pin-init")]
    pub fn insert_pin_init<I: pin_init::Init<T, E>, E>(
        &mut self,
        init: I,
    ) -> Result<Element<'h, T>, E>
    where
        T: Unpin,
    {
        let ptr = self.hive.insert_pin_init_raw_mut(init)?;
        // SAFETY: Only successful initialization issues a handle.
        Ok(unsafe { Element::new(ptr) })
    }

    /// Destroys the element in place. A handle from another hive is
    /// returned unchanged. If the destructor panics the slot is still erased.
    ///
    /// ```compile_fail
    /// let mut h = hive::Hive::new();
    /// let mut v = h.stable_access();
    /// let x = v.insert(1);
    /// v.erase(x).unwrap();
    /// println!("{}", *x);
    /// ```
    ///
    /// ```compile_fail
    /// let mut h = hive::Hive::new();
    /// let mut v = h.stable_access();
    /// let x = v.insert(1);
    /// v.erase(x).unwrap();
    /// v.erase(x).unwrap();
    /// ```
    pub fn erase<'e>(&mut self, element: Element<'e, T>) -> Result<(), Element<'e, T>> {
        // SAFETY: Both owners are still borrowed. Every live slot (even
        // for a ZST) has a distinct address inside a live allocation.
        // Thus an exact occupied-slot match proves membership. We consume
        // the unique handle and never use it again on success or unwind.
        if unsafe { self.hive.try_erase_raw(element.as_ptr()) } {
            Ok(())
        } else {
            Err(element)
        }
    }

    /// Erases an element by address, including one inserted before this view.
    ///
    /// # Safety
    /// Uphold [`Hive::erase_raw`]. There must be no outstanding handle or
    /// reference to the target, including references obtained by consuming
    /// a handle. For a live handle, use [`Self::erase`] instead.
    pub unsafe fn erase_raw(&mut self, ptr: *const T) {
        unsafe { self.hive.erase_raw(ptr) }
    }

    /// Inserts values without issuing handles or pre-reserving capacity.
    pub fn insert_many(&mut self, values: impl IntoIterator<Item = T>) {
        self.hive.insert_many(values);
    }

    /// Reserves space for additional elements.
    pub fn reserve(&mut self, additional: usize) {
        self.hive.reserve(additional);
    }

    /// Releases all unused blocks.
    pub fn trim_capacity(&mut self) {
        self.hive.trim_capacity();
    }

    /// Releases whole empty groups as in [`Hive::trim_capacity_to`].
    /// Capacity can fall below the target. Live elements stay in place.
    pub fn trim_capacity_to(&mut self, capacity: usize) {
        self.hive.trim_capacity_to(capacity);
    }
}

impl<T, A: Allocator + Clone> Extend<T> for StableAccess<'_, T, A> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, values: I) {
        self.hive.extend(values);
    }
}

//! Pinning belongs to the owner. Moving this wrapper moves only metadata.
//! From first exposure until in-place destruction no operation may move a
//! live value, even after the last pin was dropped or forgotten. In particular,
//! never expose the backing Hive, an ordinary Element, or a mutable T for
//! !Unpin values. Hive's drop guard finishes the remaining slots on unwind.

use crate::allocator::{Global, StaticAllocator};
use crate::{BlockCapacityLimits, Element, Hive, InvalidBlockCapacityLimits};
use core::iter::FusedIterator;
use core::pin::Pin;
use core::ptr;

/// A collection that keeps each value pinned in its slot through destruction.
///
/// Moving the collection leaves the blocks in place. Use [`Self::pinned_access`]
/// to hold several pins while inserting and erasing elements. With the
/// `pin-init` feature, `insert_pin_init` can initialize a self-referential
/// value directly at its final address.
///
/// The allocator must implement [`StaticAllocator`]. If the owner is forgotten,
/// its slots must remain valid even after the allocator's lifetime ends.
/// An arena that can reclaim storage on reset cannot provide this guarantee.
///
/// ```compile_fail,E0277
/// use hive::{allocator::Allocator, PinnedHive};
/// fn from_arena<'a, A>(arena: &'a A)
/// where
///     &'a A: Allocator + Clone,
/// {
///     let _ = PinnedHive::<core::marker::PhantomPinned, _>::new_in(arena);
/// }
/// ```
///
/// ```
/// let mut tasks = hive::PinnedHive::new();
/// let mut access = tasks.pinned_access();
/// let task = access.insert(async { 42 });
/// access.reserve(64);
/// access.erase(task).unwrap();
/// assert!(tasks.is_empty());
/// ```
///
/// ```compile_fail
/// use core::marker::PhantomPinned;
/// let mut h = hive::PinnedHive::new();
/// let value = h.insert(PhantomPinned);
/// let movable = value.get_mut();
/// ```
///
/// ```compile_fail
/// use core::marker::PhantomPinned;
/// let mut h = hive::PinnedHive::new();
/// h.insert(PhantomPinned);
/// let movable = h.into_hive();
/// ```
pub struct PinnedHive<T, A: StaticAllocator = Global> {
    hive: Hive<T, A>,
}

/// A restricted borrow of a [`PinnedHive`]. Dropping a pinned handle
/// leaves its value pinned and owned by the collection.
///
/// ```compile_fail
/// use core::{marker::PhantomPinned, pin::Pin};
/// let mut h = hive::PinnedHive::new();
/// let item = h.pinned_access().insert(PhantomPinned);
/// let movable = Pin::into_inner(item);
/// ```
pub struct PinnedAccess<'h, T, A: StaticAllocator = Global> {
    owner: &'h mut PinnedHive<T, A>,
}

impl<T> Default for PinnedHive<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> PinnedHive<T> {
    /// Creates an empty collection.
    pub fn new() -> Self {
        Self::new_in(Global)
    }

    /// Preallocates space for at least `capacity` values.
    pub fn with_capacity(capacity: usize) -> Self {
        Self::with_capacity_in(capacity, Global)
    }

    /// Creates an empty collection with the given block limits.
    pub fn try_new(limits: BlockCapacityLimits) -> Result<Self, InvalidBlockCapacityLimits> {
        Self::try_new_in(Global, limits)
    }
}

impl<T, A: StaticAllocator> PinnedHive<T, A> {
    /// Borrows this collection for insertion and targeted in-place destruction.
    pub fn pinned_access(&mut self) -> PinnedAccess<'_, T, A> {
        PinnedAccess { owner: self }
    }

    /// Recovers the underlying collection when its values are movable.
    pub fn into_hive(self) -> Hive<T, A>
    where
        T: Unpin,
    {
        self.hive
    }

    /// Returns the number of live values.
    pub fn len(&self) -> usize {
        self.hive.len()
    }

    /// Returns whether there are no live values.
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

    /// Returns the default block limits.
    pub fn block_capacity_default_limits() -> BlockCapacityLimits {
        Hive::<T, A>::block_capacity_default_limits()
    }

    /// Returns the supported block limits.
    pub fn block_capacity_hard_limits() -> BlockCapacityLimits {
        Hive::<T, A>::block_capacity_hard_limits()
    }

    /// Returns the allocator used by this collection.
    pub fn get_allocator(&self) -> &A {
        self.hive.get_allocator()
    }

    /// Visits live values in block and slot order.
    pub fn iter_pin(
        &self,
    ) -> impl DoubleEndedIterator<Item = Pin<&T>> + ExactSizeIterator + FusedIterator {
        // SAFETY: This owner keeps every live value pinned until it is dropped.
        self.hive.iter().map(|v| unsafe { Pin::new_unchecked(v) })
    }

    /// Visits each live value at most once, with exclusive pinned access.
    pub fn iter_pin_mut(
        &mut self,
    ) -> impl DoubleEndedIterator<Item = Pin<&mut T>> + ExactSizeIterator + FusedIterator {
        // SAFETY: IterMut yields disjoint slots. Only pinned references escape.
        self.hive
            .iter_mut()
            .map(|v| unsafe { Pin::new_unchecked(v) })
    }
}

impl<T, A: StaticAllocator + Clone> PinnedHive<T, A> {
    /// Creates an empty collection using `allocator`.
    pub fn new_in(allocator: A) -> Self {
        Self {
            hive: Hive::new_in(allocator),
        }
    }

    /// Preallocates space using `allocator`.
    pub fn with_capacity_in(capacity: usize, allocator: A) -> Self {
        let mut result = Self::new_in(allocator);
        result.reserve(capacity);
        result
    }

    /// Creates a collection with a custom allocator and block limits.
    pub fn try_new_in(
        allocator: A,
        limits: BlockCapacityLimits,
    ) -> Result<Self, InvalidBlockCapacityLimits> {
        Ok(Self {
            hive: Hive::try_new_in(allocator, limits)?,
        })
    }

    /// Moves a value into a fresh slot and pins it there.
    pub fn insert(&mut self, value: T) -> Pin<&mut T> {
        // SAFETY: Only this pinned owner can access the backing hive.
        unsafe { Pin::new_unchecked(self.hive.insert(value)) }
    }

    /// Evaluates `f` and pins its result after insertion.
    pub fn emplace(&mut self, f: impl FnOnce() -> T) -> Pin<&mut T> {
        self.insert(f())
    }

    /// Initializes a value in its final slot. An error releases the slot
    /// without dropping an uninitialized value. An initializer panic aborts.
    #[cfg(feature = "pin-init")]
    pub fn insert_pin_init<I: pin_init::Init<T, E>, E>(
        &mut self,
        init: I,
    ) -> Result<Pin<&mut T>, E> {
        // SAFETY: The exclusive borrow covers a fresh, initialized slot on
        // success. The owner preserves its pin even after the borrow ends.
        unsafe { Ok(Pin::new_unchecked(&mut *self.hive.init_slot(init)?)) }
    }

    /// Pins all values in the input in fresh slots.
    pub fn insert_many(&mut self, values: impl IntoIterator<Item = T>) {
        self.hive.insert_many(values);
    }

    /// Reserves additional capacity without moving any live elements.
    pub fn reserve(&mut self, additional: usize) {
        self.hive.reserve(additional)
    }

    /// Releases unused blocks.
    pub fn trim_capacity(&mut self) {
        self.hive.trim_capacity()
    }

    /// Releases whole empty groups as in [`Hive::trim_capacity_to`].
    /// Capacity can fall below the target. Live elements stay in place.
    pub fn trim_capacity_to(&mut self, capacity: usize) {
        self.hive.trim_capacity_to(capacity)
    }

    /// Destroys all values in place. On a destructor panic, unvisited
    /// values remain pinned in the collection.
    pub fn clear(&mut self) {
        self.hive.clear()
    }

    /// Keeps values matching the predicate, destroying the others in place.
    /// See [`Hive::retain`] for the order of destruction and panic behavior.
    pub fn retain(&mut self, keep: impl FnMut(&T) -> bool) {
        self.hive.retain(keep)
    }

    /// Visits each value with pinned mutable access and destroys rejected
    /// values in place. If the predicate panics, earlier rejections stay
    /// erased and the current and unvisited values remain pinned.
    /// See [`Hive::retain_mut`].
    pub fn retain_pin_mut(&mut self, mut keep: impl FnMut(Pin<&mut T>) -> bool) {
        // SAFETY: retain_mut visits each slot exclusively and erases in place.
        self.hive
            .retain_mut(|v| keep(unsafe { Pin::new_unchecked(v) }))
    }

    /// Drops the value at `ptr` in place before releasing its slot.
    ///
    /// # Safety
    /// The pointer must identify a still-live value obtained from this
    /// collection. There must be no outstanding references or handles to
    /// it. Reusing an erased value's address does not renew its pointer.
    pub unsafe fn erase_raw(&mut self, ptr: *const T) {
        unsafe { self.hive.erase_raw(ptr) }
    }
}

impl<T, A: StaticAllocator> PinnedAccess<'_, T, A> {
    /// Returns the number of live values.
    pub fn len(&self) -> usize {
        self.owner.len()
    }

    /// Returns whether there are no live values.
    pub fn is_empty(&self) -> bool {
        self.owner.is_empty()
    }

    /// Returns the total slot capacity.
    pub fn capacity(&self) -> usize {
        self.owner.capacity()
    }

    /// Returns the maximum element count.
    pub fn max_size(&self) -> usize {
        self.owner.max_size()
    }

    /// Returns the current block limits.
    pub fn block_capacity_limits(&self) -> BlockCapacityLimits {
        self.owner.block_capacity_limits()
    }
}

impl<'h, T, A: StaticAllocator + Clone> PinnedAccess<'h, T, A> {
    /// Pins a fresh value and issues its unique handle.
    pub fn insert(&mut self, value: T) -> Pin<Element<'h, T>> {
        let ptr = self.owner.hive.insert_raw_mut(value);
        // SAFETY: Only this handle may access the new slot for 'h. Even
        // after the handle expires, the owner maintains the pin.
        unsafe { Pin::new_unchecked(Element::new(ptr)) }
    }

    /// Constructs a value before inserting and pinning it.
    pub fn emplace(&mut self, f: impl FnOnce() -> T) -> Pin<Element<'h, T>> {
        self.insert(f())
    }

    /// Initializes a value in its final slot. Errors release the slot.
    /// Unwinding from the initializer aborts.
    #[cfg(feature = "pin-init")]
    pub fn insert_pin_init<I: pin_init::Init<T, E>, E>(
        &mut self,
        init: I,
    ) -> Result<Pin<Element<'h, T>>, E> {
        // SAFETY: Only successful initialization issues a unique handle,
        // and the owning collection keeps this slot pinned through drop.
        unsafe {
            Ok(Pin::new_unchecked(Element::new(
                self.owner.hive.init_slot(init)?,
            )))
        }
    }

    /// Destroys the pinned value in place, or returns the intact pinned
    /// handle if the value belongs to a different hive.
    pub fn erase<'e>(&mut self, element: Pin<Element<'e, T>>) -> Result<(), Pin<Element<'e, T>>> {
        let ptr = ptr::from_ref(element.as_ref().get_ref());
        // SAFETY: The temporary shared borrow has ended. As in StableAccess,
        // live slots have distinct addresses. On a match the pinned handle
        // is consumed without being dereferenced again, even on unwind.
        if unsafe { self.owner.hive.try_erase_raw(ptr) } {
            Ok(())
        } else {
            Err(element)
        }
    }

    /// Drops a live value in place, including one inserted before this view.
    ///
    /// # Safety
    /// See [`PinnedHive::erase_raw`]. There must be no outstanding handle
    /// or reference to this element.
    pub unsafe fn erase_raw(&mut self, ptr: *const T) {
        unsafe { self.owner.erase_raw(ptr) }
    }

    /// Inserts values without issuing handles.
    pub fn insert_many(&mut self, values: impl IntoIterator<Item = T>) {
        self.owner.insert_many(values)
    }

    /// Reserves additional slots.
    pub fn reserve(&mut self, additional: usize) {
        self.owner.reserve(additional)
    }

    /// Releases unused blocks.
    pub fn trim_capacity(&mut self) {
        self.owner.trim_capacity()
    }

    /// Releases whole empty groups as in [`Hive::trim_capacity_to`].
    /// Capacity can fall below the target. Live elements stay in place.
    pub fn trim_capacity_to(&mut self, capacity: usize) {
        self.owner.trim_capacity_to(capacity)
    }
}

#[cfg(test)]
#[test]
fn handles_and_pins_allocate_only_the_preallocated_group() {
    use crate::allocator::{AllocError, Allocator};
    use alloc::vec::Vec;
    use core::{alloc::Layout, cell::Cell, ptr::NonNull};

    #[derive(Clone)]
    struct Counting<'a>(&'a Cell<usize>);

    // SAFETY: All allocation operations forward unchanged to Global.
    unsafe impl Allocator for Counting<'_> {
        fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
            let block = Global.allocate(layout)?;
            self.0.set(self.0.get() + 1);
            Ok(block)
        }

        unsafe fn deallocate(&self, ptr: NonNull<u8>, layout: Layout) {
            unsafe { Global.deallocate(ptr, layout) };
            self.0.set(self.0.get() - 1);
        }
    }

    // SAFETY: Only the counter is borrowed. Global owns the storage.
    // Implement the standard trait directly to check re-export identity.
    #[cfg(hive_static_allocator)]
    unsafe impl core::alloc::StaticAllocator for Counting<'_> {}
    #[cfg(not(hive_static_allocator))]
    unsafe impl StaticAllocator for Counting<'_> {}

    let blocks = Cell::new(0);
    let alloc = Counting(&blocks);
    let mut h = Hive::new_in(alloc.clone());
    h.reserve(32);
    let mut pinned = PinnedHive::with_capacity_in(32, alloc);
    // One allocation per hive for its first group.
    assert_eq!(blocks.get(), 2);
    let mut view = h.stable_access();
    let mut pins = pinned.pinned_access();
    let handles: Vec<_> = (0..32).map(|i| (view.insert(i), pins.insert(i))).collect();
    assert_eq!(blocks.get(), 2);
    for (item, pin) in handles {
        view.erase(item).unwrap();
        pins.erase(pin).unwrap();
    }
    drop(h);
    drop(pinned);
    assert_eq!(blocks.get(), 0);
}

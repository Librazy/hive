//! A bucket-based, unordered container with stable slots and amortized O(1) insertion.
//!
//! This module provides [`Hive<T>`], the core data structure of this crate, along
//! with the supporting types [`BlockCapacityLimits`] and
//! [`InvalidBlockCapacityLimits`].
//!
//! # Architecture
//!
//! `Hive` stores elements across multiple memory blocks (called *groups*). Each
//! block holds a contiguous array of element slots, a per-group skipfield (for
//! efficient O(1) forward/backward traversal over erased slots), and a
//! free-list for erased-slot reuse.
//!
//! When an element is erased, its slot is added to the free-list of its group
//! and the skipfield is updated so that iteration skips over it. When a new
//! element is inserted, the hive first checks for an erased slot; if one is
//! found it is reused immediately. Otherwise, the element is appended to the
//! tail group (allocating a new group if the tail is full).
//!
//! # Stable access
//!
//! Use [`Hive::stable_access`] to hold direct access across insertions
//! and erasures of other elements.
//! [Reshaping](Hive::reshape) moves only elements in excluded groups.
//! [Shrinking](Hive::shrink_to_fit) can move all elements. See [pointer stability](Hive#pointer-stability).

use crate::allocator::{Allocator, Global};
use core::cell::Cell;
use core::mem::{needs_drop, ManuallyDrop, MaybeUninit};
use core::ptr::NonNull;

#[cfg(feature = "pin-init")]
use pin_init::{Init, PinUninit};

use crate::free_list;
use crate::group::Group;
use crate::iter::{drop_elements_and_groups, IntoIter, Iter, IterMut};
use crate::skipfield::Cursor;

const DEFAULT_MAX_BLOCK_CAPACITY: u16 = 8192;
// Aim for at most 4 MiB of payload, retaining the usual eight-slot floor
// for very large elements when the platform layout allows it.
const DEFAULT_BLOCK_BYTES: usize = 4 * 1024 * 1024;
const HARD_MIN_BLOCK_CAPACITY: u16 = 3;

/// Constraints on the size of internal memory blocks (groups).
///
/// Every group allocated by a [`Hive`] will have a capacity between `min` and
/// `max` (inclusive). The limits affect memory usage and allocation granularity.
///
/// Default limits are type-dependent. The hard lower bound is 3, and the upper
/// bound depends on the skipfield index width and allocation layout for `T`.
///
/// Pass custom limits to [`Hive::try_new`] or [`Hive::try_new_in`].
///
/// # Examples
///
/// ```
/// use hive::{BlockCapacityLimits, Hive};
///
/// let mut hive: Hive<i32> = Hive::try_new(BlockCapacityLimits::new(4, 8192)).unwrap();
/// assert_eq!(hive.block_capacity_limits(), BlockCapacityLimits::new(4, 8192));
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BlockCapacityLimits {
    /// Minimum elements per block.
    pub min: u16,
    /// Maximum elements per block.
    pub max: u16,
}

/// Error returned when block capacity limits are invalid.
///
/// Limits must satisfy `hard_min <= min <= max <= hard_max` where
/// `hard_min = 3` and `hard_max` is type-dependent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidBlockCapacityLimits;

/// Error returned when [`Hive::splice`] cannot transfer source groups without
/// violating the destination hive's block capacity limits.
///
/// On error, both hives are left unchanged.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IncompatibleSplice;

impl BlockCapacityLimits {
    /// Creates new block capacity limits.
    ///
    /// This is a `const fn` and does **not** validate the values. Use
    /// [`Hive::try_new`] or [`Hive::try_new_in`] to check validity.
    pub const fn new(min: u16, max: u16) -> Self {
        Self { min, max }
    }
}

/// A bucket-based, unordered container with stable element addresses.
///
/// `Hive<T>` supports amortized O(1) insertion, immediate slot reuse and
/// bidirectional iteration. Targeted erasure may scan the group list to find
/// the slot. This is a Rust port of the C++ `plf::hive` container, which
/// C++26 standardizes as `std::hive` ([P0447](https://wg21.link/p0447)).
///
/// # Type parameters
///
/// - `T` — the element type.
/// - `A` — the allocator type; defaults to [`Global`].
///
/// # Pointer stability
///
/// Inserting or erasing other elements preserves the address of a live slot.
/// Erasing the element invalidates its pointer, even if the slot is reused.
/// [Reshaping](Hive::reshape) invalidates pointers only in groups outside
/// the new limits. [Shrinking](Hive::shrink_to_fit) invalidates all live
/// pointers if it compacts the hive. Use [`trim_capacity`](Hive::trim_capacity) to release empty
/// groups while preserving live pointers.
/// A stable address alone does not authorize access through a raw pointer.
///
/// [`sort`](Hive::sort) and [`sort_by`](Hive::sort_by) preserve occupied slot
/// addresses while rearranging the values in those slots. A saved pointer
/// can therefore refer to a different value after sorting. During sorting,
/// comparators should access elements through the supplied references,
/// which may point into temporary scratch storage.
///
/// # Examples
///
/// ```
/// use hive::Hive;
///
/// let mut hive = Hive::new();
/// let mut view = hive.stable_access();
/// let a = view.insert(10);
/// let b = view.insert(20);
/// view.erase(b).unwrap();
/// assert_eq!(*a, 10);
/// ```
pub struct Hive<T, A: Allocator = Global> {
    head: Option<NonNull<Group<T, A>>>,
    tail: Option<NonNull<Group<T, A>>>,
    begin: Cursor<T, A>,
    erasure_groups_head: Option<NonNull<Group<T, A>>>,
    erasure_groups_tail: Option<NonNull<Group<T, A>>>,
    // Reserved blocks contain no live values. Preserve active_count and
    // constructed so reset can tell which skipfields need clearing after clear.
    reserved_groups: Option<NonNull<Group<T, A>>>,
    // A cached active group, or None when lookup should start at the head.
    lookup_hint: Cell<Option<NonNull<Group<T, A>>>>,
    len: usize,
    capacity: usize,
    min_block_capacity: u16,
    max_block_capacity: u16,
    allocator: A,
}

// SAFETY: `Hive` owns all elements and internal groups. Moving it to another
// thread is sound when elements and the allocator can be sent there. Shared
// concurrent access still requires external synchronization.
unsafe impl<T: Send, A: Allocator + Send> Send for Hive<T, A> {}

// ── Cursor helpers ──

impl<T, A: Allocator> Hive<T, A> {
    fn end_cursor(&self) -> Cursor<T, A> {
        let Some(tail) = self.tail else {
            return Cursor::null();
        };
        // SAFETY: The tail is linked and constructed is at most capacity.
        unsafe { Cursor::at(tail, tail.as_ref().constructed as usize) }
    }
}

// ── Construction ──

impl<T, A: Allocator + Clone> Hive<T, A> {
    /// Creates an empty hive using the given allocator.
    ///
    /// Default block capacity limits are used. To customize limits,
    /// use [`try_new_in`](Hive::try_new_in).
    ///
    /// # Panics
    /// Panics if even a three-slot block cannot fit in a valid allocation.
    pub fn new_in(allocator: A) -> Self {
        assert!(
            Self::hard_max_block_capacity() >= HARD_MIN_BLOCK_CAPACITY,
            "hive: element too large for minimum block"
        );
        Self {
            head: None,
            tail: None,
            begin: Cursor::null(),
            erasure_groups_head: None,
            erasure_groups_tail: None,
            reserved_groups: None,
            lookup_hint: Cell::new(None),
            len: 0,
            capacity: 0,
            min_block_capacity: Self::default_min_block_capacity(),
            max_block_capacity: Self::default_max_block_capacity(),
            allocator,
        }
    }

    /// Creates an empty hive using the given allocator and custom block
    /// capacity limits.
    ///
    /// Returns [`InvalidBlockCapacityLimits`] if the limits are out of bounds
    /// (see [`BlockCapacityLimits`]).
    pub fn try_new_in(
        allocator: A,
        limits: BlockCapacityLimits,
    ) -> Result<Self, InvalidBlockCapacityLimits> {
        Self::check_block_capacity_limits(limits)?;
        let mut hive = Self::new_in(allocator);
        hive.min_block_capacity = limits.min;
        hive.max_block_capacity = limits.max;
        Ok(hive)
    }
}

impl<T> Hive<T, Global> {
    /// Creates an empty hive with the global allocator and default block
    /// capacity limits.
    pub fn new() -> Self {
        Self::new_in(Global)
    }

    /// Creates an empty hive with space pre-allocated for at least `cap`
    /// elements.
    ///
    /// Equivalent to constructing a new hive and calling
    /// [`reserve(cap)`](Hive::reserve).
    pub fn with_capacity(cap: usize) -> Self {
        let mut hive = Self::new();
        hive.reserve(cap);
        hive
    }

    /// Creates an empty hive with custom block capacity limits.
    ///
    /// Shortcut for `Self::try_new_in(Global, limits)`.
    pub fn try_new(limits: BlockCapacityLimits) -> Result<Self, InvalidBlockCapacityLimits> {
        Self::try_new_in(Global, limits)
    }
}

impl<T> Default for Hive<T, Global> {
    fn default() -> Self {
        Self::new()
    }
}

// ── Size ──

impl<T, A: Allocator> Hive<T, A> {
    /// Returns the number of live elements.
    pub fn len(&self) -> usize {
        self.len
    }
    /// Returns `true` if the hive contains no elements.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    /// Returns the total number of element slots across all allocated and
    /// reserved groups.
    pub fn capacity(&self) -> usize {
        self.capacity
    }
    /// Returns the conservative element limit used by [`reserve`](Hive::reserve).
    ///
    /// Counts the slot stride and its skipfield entry against an
    /// `isize::MAX` byte budget. Actual allocations can fail earlier.
    pub fn max_size(&self) -> usize {
        isize::MAX as usize / (Group::<T, A>::SLOT_SIZE + Group::<T, A>::index_size())
    }
    /// Returns the current block capacity limits.
    pub fn block_capacity_limits(&self) -> BlockCapacityLimits {
        BlockCapacityLimits::new(self.min_block_capacity, self.max_block_capacity)
    }

    /// Returns the default block capacity limits.
    pub fn block_capacity_default_limits() -> BlockCapacityLimits {
        BlockCapacityLimits::new(
            Self::default_min_block_capacity(),
            Self::default_max_block_capacity(),
        )
    }

    /// Returns the hard bounds for block capacity limits.
    ///
    /// Minimum is 3 (required for the skipfield algorithm). Maximum depends on
    /// the skipfield index width and allocation layout. A maximum below
    /// the minimum means this element type cannot be stored.
    pub fn block_capacity_hard_limits() -> BlockCapacityLimits {
        BlockCapacityLimits::new(HARD_MIN_BLOCK_CAPACITY, Self::hard_max_block_capacity())
    }

    fn hard_max_block_capacity() -> u16 {
        Group::<T, A>::max_capacity()
    }

    fn default_max_block_capacity() -> u16 {
        let slots = DEFAULT_BLOCK_BYTES / Group::<T, A>::SLOT_SIZE;
        slots
            .clamp(8, DEFAULT_MAX_BLOCK_CAPACITY as usize)
            .min(Self::hard_max_block_capacity() as usize) as u16
    }

    fn default_min_block_capacity() -> u16 {
        let slot_size = Group::<T, A>::SLOT_SIZE;
        // The erasure-list tail in Hive now accounts for the pointer budget
        // formerly reserved for the group's separate payload allocation.
        let overhead = size_of::<Self>() + size_of::<Group<T, A>>();
        let adaptive = (overhead * 2) / slot_size;
        adaptive
            .max(8)
            .min(Self::default_max_block_capacity() as usize) as u16
    }

    /// Returns a reference to the allocator.
    pub fn get_allocator(&self) -> &A {
        &self.allocator
    }

    fn check_block_capacity_limits(
        limits: BlockCapacityLimits,
    ) -> Result<(), InvalidBlockCapacityLimits> {
        let hard = Self::block_capacity_hard_limits();
        if limits.min < hard.min || limits.min > limits.max || limits.max > hard.max {
            Err(InvalidBlockCapacityLimits)
        } else {
            Ok(())
        }
    }

    unsafe fn find_group_for(&self, element: *const u8) -> Option<NonNull<Group<T, A>>> {
        let mut forward = self.head;
        if let Some(hint) = self.lookup_hint.get() {
            let gp = hint.as_ptr();
            if Group::contains_address(hint, element) {
                return Some(hint);
            }

            // Probe next before prev at each distance. The two walks cover
            // disjoint parts of the active list, so a miss visits each group once.
            forward = (*gp).next;
            let mut backward = (*gp).prev;
            while let (Some(next), Some(prev)) = (forward, backward) {
                if Group::contains_address(next, element) {
                    self.lookup_hint.set(Some(next));
                    return Some(next);
                }
                forward = (*next.as_ptr()).next;
                if Group::contains_address(prev, element) {
                    self.lookup_hint.set(Some(prev));
                    return Some(prev);
                }
                backward = (*prev.as_ptr()).prev;
            }

            // If the forward walk reached the tail first, only predecessors remain.
            if backward.is_some() {
                while let Some(prev) = backward {
                    if Group::contains_address(prev, element) {
                        self.lookup_hint.set(Some(prev));
                        return Some(prev);
                    }
                    backward = (*prev.as_ptr()).prev;
                }
                return None;
            }
        }

        // No hint, or the backward walk reached the head first.
        while let Some(group) = forward {
            let gp = group.as_ptr();
            if Group::contains_address(group, element) {
                self.lookup_hint.set(Some(group));
                return Some(group);
            }
            forward = (*gp).next;
        }
        None
    }

    unsafe fn find_occupied_slot(&self, ptr: *const T) -> Option<(NonNull<Group<T, A>>, u16)> {
        if ptr.is_null() {
            return None;
        }
        let byte_ptr = ptr as *const u8;
        let group = self.find_group_for(byte_ptr)?;

        // A previously erased pointer can still carry old provenance even
        // when its address matches a slot in the current allocation.
        let offset = byte_ptr.addr() - Group::elements_base(group).addr();
        let index = (offset / Group::<T, A>::SLOT_SIZE) as u16;
        if ptr != Group::element_ptr(group, index)
            || Group::skipfield_at(group, index as usize) != 0
        {
            return None;
        }

        Some((group, index))
    }

    fn cursor_from_ptr(&self, ptr: *const T) -> Option<Cursor<T, A>> {
        // SAFETY: Only the hive's live group metadata is read. The input
        // serves only for address comparisons and integer subtraction.
        let (group, index) = unsafe { self.find_occupied_slot(ptr)? };
        // SAFETY: The address matched an exact slot below constructed with
        // a zero skipfield. Derive the cursor from the group's allocation.
        Some(unsafe { Cursor::at(group, index as usize) })
    }

    unsafe fn count_from_cursor(&self, cursor: Cursor<T, A>) -> usize {
        let group = cursor.group.unwrap();
        let g = group.as_ref();
        let start = cursor.index;
        let mut count = if g.free_list_head == Group::<T, A>::none_index() {
            g.active_count as usize - start
        } else {
            // Count the shorter side of the starting block. The tail may
            // have unconstructed slots with zero skipfields beyond end.
            let end = g.constructed as usize;
            let prefix = start < end - start;
            let (mut index, limit) = if prefix {
                (Group::skipfield_at(group, 0) as usize, start)
            } else {
                (start, end)
            };
            let mut live = 0;
            while index < limit {
                live += 1;
                index += 1;
                // The skipfield includes a sentinel at capacity.
                index += Group::skipfield_at(group, index) as usize;
            }
            if prefix {
                g.active_count as usize - live
            } else {
                live
            }
        };
        if g.prev.is_none() {
            // Only live slots before the cursor in the head are excluded.
            return self.len - (g.active_count as usize - count);
        }
        let mut next = g.next;
        while let Some(group) = next {
            let g = group.as_ref();
            count += g.active_count as usize;
            next = g.next;
        }
        count
    }
}

// ── Iteration ──

impl<T, A: Allocator> Hive<T, A> {
    /// Returns an iterator over shared references to all live elements.
    ///
    /// Forward iteration visits elements in block and slot order, skipping
    /// vacant slots. A new element can appear before older elements when it
    /// reuses a vacant slot. Sorting can also change iteration order.
    ///
    /// ```
    /// use hive::Hive;
    ///
    /// let mut hive = Hive::new();
    /// hive.extend([1, 2]);
    /// hive.retain(|&x| x != 1);
    /// hive.insert(3);
    /// assert!(hive.iter().copied().eq([3, 2]));
    /// ```
    pub fn iter(&self) -> Iter<'_, T, A> {
        unsafe { Iter::new(self.begin, self.end_cursor(), self.len) }
    }
    /// Returns an iterator over mutable references to all live elements, in
    /// the same order as [`Hive::iter`].
    pub fn iter_mut(&mut self) -> IterMut<'_, T, A> {
        unsafe { IterMut::new(self.begin, self.end_cursor(), self.len) }
    }

    /// Returns the current occupant of the slot at the address of `ptr`.
    ///
    /// Only the address is used. The pointer is never dereferenced and may
    /// be null, dangling, from another allocation, or without provenance.
    /// Returns `None` unless the address exactly matches a live slot's start.
    ///
    /// After slot reuse or sorting, the same address may select a different
    /// value. A match does not make the input pointer safe to dereference.
    ///
    /// ```
    /// let mut hive = hive::Hive::new();
    /// let address = hive.insert_raw(42).addr();
    /// // An address returned through FFI need not carry the original provenance.
    /// let key = core::ptr::without_provenance(address);
    /// assert_eq!(hive.get_raw(key), Some(&42));
    /// assert_eq!(hive.get_raw(core::ptr::null()), None);
    /// ```
    pub fn get_raw(&self, ptr: *const T) -> Option<&T> {
        let cursor = self.cursor_from_ptr(ptr)?;
        // SAFETY: The checked slot is live and shared for the hive borrow.
        unsafe { Some(&*cursor.element) }
    }

    /// Returns a mutable reference to the current occupant at this address.
    ///
    /// Accepts the same address keys as [`get_raw`](Self::get_raw). Exclusive access
    /// comes from borrowing the hive mutably.
    ///
    /// ```compile_fail,E0499
    /// let mut hive = hive::Hive::new();
    /// let key = hive.insert_raw(42);
    /// let value = hive.get_raw_mut(key).unwrap();
    /// hive.clear();
    /// *value += 1;
    /// ```
    pub fn get_raw_mut(&mut self, ptr: *const T) -> Option<&mut T> {
        let cursor = self.cursor_from_ptr(ptr)?;
        // SAFETY: The cursor points into the group's writable allocation.
        // The exclusive hive borrow covers the live slot for the result's lifetime.
        unsafe { Some(&mut *cursor.element.cast_mut()) }
    }

    /// Iterates from the current occupant at this address, inclusive.
    ///
    /// Accepts the same address keys and returns `None` on the same misses
    /// as [`get_raw`](Self::get_raw). The remaining length is computed from block
    /// counts, scanning at most the starting block's skipfield.
    pub fn iter_from_raw(&self, ptr: *const T) -> Option<Iter<'_, T, A>> {
        let cursor = self.cursor_from_ptr(ptr)?;
        // SAFETY: The checked cursor starts a live suffix of this borrowed
        // hive. Its count and end cursor describe that same suffix.
        unsafe {
            let remaining = self.count_from_cursor(cursor);
            Some(Iter::new(cursor, self.end_cursor(), remaining))
        }
    }

    /// Iterates mutably from the current occupant at this address, inclusive.
    ///
    /// Address matching and length computation follow [`iter_from_raw`](Self::iter_from_raw).
    pub fn iter_mut_from_raw(&mut self, ptr: *const T) -> Option<IterMut<'_, T, A>> {
        let cursor = self.cursor_from_ptr(ptr)?;
        // SAFETY: The checked cursor and exact suffix count restrict IterMut
        // to distinct live slots covered by the exclusive hive borrow.
        unsafe {
            let remaining = self.count_from_cursor(cursor);
            Some(IterMut::new(cursor, self.end_cursor(), remaining))
        }
    }
}

impl<T, A: Allocator> IntoIterator for Hive<T, A> {
    type Item = T;
    type IntoIter = IntoIter<T, A>;
    fn into_iter(self) -> IntoIter<T, A> {
        let len = self.len;
        let begin = self.begin;
        let end = self.end_cursor();
        let head = self.head;
        let reserved_groups = self.reserved_groups;
        let this = ManuallyDrop::new(self);
        let allocator = unsafe { core::ptr::read(&this.allocator) };
        unsafe { IntoIter::new(begin, end, len, head, reserved_groups, allocator) }
    }
}

impl<'a, T, A: Allocator> IntoIterator for &'a Hive<T, A> {
    type Item = &'a T;
    type IntoIter = Iter<'a, T, A>;
    fn into_iter(self) -> Iter<'a, T, A> {
        self.iter()
    }
}

impl<'a, T, A: Allocator> IntoIterator for &'a mut Hive<T, A> {
    type Item = &'a mut T;
    type IntoIter = IterMut<'a, T, A>;
    fn into_iter(self) -> IterMut<'a, T, A> {
        self.iter_mut()
    }
}

// ── Internal: group ops ──

impl<T, A: Allocator + Clone> Hive<T, A> {
    fn new_group_capacity(&self) -> u16 {
        self.len
            .max(self.min_block_capacity as usize)
            .min(self.max_block_capacity as usize) as u16
    }

    unsafe fn allocate_new_group(
        &mut self,
        capacity: u16,
        prev: Option<NonNull<Group<T, A>>>,
    ) -> NonNull<Group<T, A>> {
        let group = Group::allocate(capacity, prev, self.allocator.clone());
        self.capacity += capacity as usize;
        if let Some(p) = prev {
            (*p.as_ptr()).next = Some(group);
        }
        if self.head.is_none() {
            self.head = Some(group);
        }
        self.tail = Some(group);
        group
    }

    unsafe fn reuse_reserved_group(
        &mut self,
        prev: Option<NonNull<Group<T, A>>>,
    ) -> NonNull<Group<T, A>> {
        let group = self.reserved_groups.expect("no reserved groups");
        let gp = group.as_ptr();
        self.reserved_groups = (*gp).next;
        Group::reset(group, prev);
        if let Some(p) = prev {
            (*p.as_ptr()).next = Some(group);
        }
        if self.head.is_none() {
            self.head = Some(group);
        }
        self.tail = Some(group);
        group
    }

    unsafe fn add_to_erasures_list(&mut self, group: NonNull<Group<T, A>>) {
        // All field access goes through the raw `*mut Group` to avoid creating
        // overlapping `&mut Group` borrows when helpers also touch the same
        // group. This is required for soundness under Stacked/Tree Borrows.
        let gp = group.as_ptr();
        let old_head = self.erasure_groups_head;
        (*gp).erasures_prev = None;
        (*gp).erasures_next = old_head;
        if let Some(h) = old_head {
            (*h.as_ptr()).erasures_prev = Some(group);
        } else {
            self.erasure_groups_tail = Some(group);
        }
        self.erasure_groups_head = Some(group);
    }

    unsafe fn remove_from_erasures_list(&mut self, group: NonNull<Group<T, A>>) {
        let gp = group.as_ptr();
        let prev = (*gp).erasures_prev;
        let next = (*gp).erasures_next;
        if let Some(p) = prev {
            (*p.as_ptr()).erasures_next = next;
        } else {
            self.erasure_groups_head = next;
        }
        if let Some(n) = next {
            (*n.as_ptr()).erasures_prev = prev;
        } else {
            self.erasure_groups_tail = prev;
        }
        (*gp).erasures_prev = None;
        (*gp).erasures_next = None;
    }

    unsafe fn append_erasures_list(&mut self, source: &mut Self) {
        let Some(head) = source.erasure_groups_head.take() else {
            return;
        };
        if let Some(tail) = self.erasure_groups_tail {
            (*tail.as_ptr()).erasures_next = Some(head);
            (*head.as_ptr()).erasures_prev = Some(tail);
        } else {
            self.erasure_groups_head = Some(head);
        }
        self.erasure_groups_tail = source.erasure_groups_tail.take();
    }

    unsafe fn mark_tail_unused_as_erased(&mut self) {
        let Some(tail) = self.tail else {
            return;
        };
        let gp = tail.as_ptr();
        let end_index = (*gp).constructed;
        let distance = (*gp).capacity - end_index;
        if distance == 0 {
            return;
        }

        let idx = end_index as usize;
        let previous_erased = end_index > 0 && Group::skipfield_at(tail, idx - 1) != 0;
        if previous_erased {
            let previous_len = Group::skipfield_at(tail, idx - 1);
            let new_len = previous_len + distance;
            let start = idx - previous_len as usize;
            let end = (*gp).capacity as usize - 1;
            Group::write_skipfield_at(tail, start, new_len);
            Group::write_skipfield_at(tail, end, new_len);
            if distance > 1 {
                for i in idx..end {
                    Group::write_skipfield_at(tail, i, 1);
                }
            }
        } else {
            let mut added_to_erasures = false;
            for index in end_index..(*gp).capacity {
                added_to_erasures |= free_list::mark_erased(tail, index);
            }
            if added_to_erasures {
                self.add_to_erasures_list(tail);
            }
        }
        (*gp).constructed = (*gp).capacity;
    }

    unsafe fn move_to_reserved_list(&mut self, group: NonNull<Group<T, A>>, prefer_prev: bool) {
        self.unlink_group(group, prefer_prev);
        let gp = group.as_ptr();
        (*gp).next = self.reserved_groups;
        (*gp).prev = None;
        (*gp).free_list_head = Group::<T, A>::none_index();
        self.reserved_groups = Some(group);
    }

    unsafe fn unlink_group(&mut self, group: NonNull<Group<T, A>>, prefer_prev: bool) {
        let gp = group.as_ptr();
        let prev = (*gp).prev;
        let next = (*gp).next;
        if self.lookup_hint.get() == Some(group) {
            // After unlinking, both surviving neighbors are at most one
            // hop from the new hint, even if the next lookup changes direction.
            self.lookup_hint.set(if prefer_prev {
                prev.or(next)
            } else {
                next.or(prev)
            });
        }
        let has_erasures = (*gp).erasures_prev.is_some()
            || (*gp).erasures_next.is_some()
            || self.erasure_groups_head == Some(group);

        if let Some(p) = prev {
            (*p.as_ptr()).next = next;
        } else {
            self.head = next;
        }
        if let Some(n) = next {
            (*n.as_ptr()).prev = prev;
        } else {
            self.tail = prev;
        }
        if has_erasures {
            self.remove_from_erasures_list(group);
        }
    }

    fn deallocate_reserved_outside_limits(&mut self, limits: BlockCapacityLimits) {
        self.lookup_hint.set(None);
        let mut current = self.reserved_groups;
        let mut previous: Option<NonNull<Group<T, A>>> = None;

        while let Some(group) = current {
            unsafe {
                let gp = group.as_ptr();
                let next = (*gp).next;
                if (*gp).capacity < limits.min || (*gp).capacity > limits.max {
                    if let Some(prev) = previous {
                        (*prev.as_ptr()).next = next;
                    } else {
                        self.reserved_groups = next;
                    }
                    self.capacity = self.capacity.saturating_sub((*gp).capacity as usize);
                    Group::deallocate_group(group);
                } else {
                    previous = Some(group);
                }
                current = next;
            }
        }
    }

    fn deallocate_empty_head(&mut self) {
        debug_assert_eq!(self.len, 0);
        if let Some(group) = self.head.take() {
            self.tail = None;
            self.lookup_hint.set(None);
            self.begin = Cursor::null();
            unsafe {
                self.capacity -= group.as_ref().capacity as usize;
                Group::deallocate_group(group);
            }
        }
    }

    fn reserve_group(&mut self, cap: u16) {
        let group = Group::allocate(cap, None, self.allocator.clone());
        self.capacity += cap as usize;
        // SAFETY: This fresh group is empty and exclusively owned.
        unsafe { (*group.as_ptr()).next = self.reserved_groups };
        self.reserved_groups = Some(group);
    }

    fn compact_capacity(&self, limits: BlockCapacityLimits) -> usize {
        let groups = self.len.div_ceil(limits.max as usize);
        self.len.max(groups * limits.min as usize)
    }

    fn reserve_compact(&mut self, count: usize, limits: BlockCapacityLimits) {
        let groups = count.div_ceil(limits.max as usize);
        // Leave at least the minimum for each remaining group. Rounding
        // just the last group up would waste slots in earlier groups.
        let mut remaining = count.max(groups * limits.min as usize);
        for later in (0..groups).rev() {
            let cap = (remaining - later * limits.min as usize).min(limits.max as usize);
            self.reserve_group(cap as u16);
            remaining -= cap;
        }
    }

    fn compact_to_limits(&mut self, limits: BlockCapacityLimits) {
        let mut temp = Self::new_in(self.allocator.clone());
        temp.min_block_capacity = limits.min;
        temp.max_block_capacity = limits.max;
        temp.reserve_compact(self.len, limits);

        unsafe {
            let mut cur = self.begin;
            let count = self.len;
            for i in 0..count {
                // The destination was fully reserved before transferring ownership.
                // Move between disjoint slots without a T-sized stack temporary.
                // The old groups are freed without dropping the moved values.
                temp.insert_with_uninit_raw(|slot| {
                    core::ptr::copy_nonoverlapping(cur.element, slot.as_mut_ptr(), 1);
                });
                if i + 1 < count {
                    cur = cur.advance_forward();
                }
            }
        }

        self.len = 0;
        let old = core::mem::replace(self, temp);
        old.deallocate_without_dropping_elements();
    }

    fn deallocate_without_dropping_elements(self) {
        debug_assert_eq!(self.len, 0);
        drop(self);
    }
}

// ── Insert ──

// The slot stays in its original group until release. Keep the pointer for
// direct access outside a SyncPool lock and derive the index only on release.
pub(crate) struct Slot<T, A: Allocator> {
    pub(crate) ptr: NonNull<T>,
    group: NonNull<Group<T, A>>,
}

impl<T, A: Allocator> Slot<T, A> {
    // The group must be allocated and the index in bounds.
    unsafe fn new(group: NonNull<Group<T, A>>, index: u16) -> Self {
        Self {
            ptr: NonNull::new_unchecked(Group::element_ptr(group, index)),
            group,
        }
    }
}

impl<T, A: Allocator + Clone> Hive<T, A> {
    /// Inserts a value and borrows it until the last use of the returned reference.
    /// Use [`Self::stable_access`] to keep multiple insertions borrowed together.
    ///
    /// ```
    /// let mut hive = hive::Hive::new();
    /// *hive.insert(40) += 2;
    /// assert_eq!(hive.iter().next(), Some(&42));
    /// ```
    pub fn insert(&mut self, value: T) -> &mut T {
        // SAFETY: The new slot is initialized, unique, and borrowed through self.
        unsafe { &mut *self.insert_raw_mut(value) }
    }

    /// Constructs the value before reserving a slot. A panic leaves the hive unchanged.
    pub fn emplace<F: FnOnce() -> T>(&mut self, f: F) -> &mut T {
        self.insert(f())
    }

    /// Inserts a default value, then runs `f` on it. If `f` panics, the value stays inserted.
    pub fn insert_with<F: FnOnce(&mut T)>(&mut self, f: F) -> &mut T
    where
        T: Default,
    {
        // SAFETY: The callback borrow has ended and the new slot is still live.
        unsafe { &mut *self.insert_with_raw_mut(f) }
    }

    /// Initializes an `Unpin` value in place and borrows it on success.
    /// See [`Self::insert_pin_init_raw`] for error and panic behavior.
    #[cfg(feature = "pin-init")]
    pub fn insert_pin_init<I: Init<T, E>, E>(&mut self, init: I) -> Result<&mut T, E>
    where
        T: Unpin,
    {
        let ptr = self.insert_pin_init_raw_mut(init)?;
        // SAFETY: Success committed a fresh, initialized slot.
        Ok(unsafe { &mut *ptr })
    }

    /// Inserts an element and returns a stable raw pointer to it.
    ///
    /// The pointer does not keep the hive borrowed. Inserting or removing
    /// other elements preserves this slot. Erasure ends the value's lifetime,
    /// reshape or compaction can invalidate the pointer and sorting can replace the
    /// occupant. See [pointer stability](Hive#pointer-stability).
    ///
    /// # Examples
    ///
    /// ```
    /// use hive::Hive;
    ///
    /// let mut hive = Hive::new();
    /// let p = hive.insert_raw(42);
    /// assert_eq!(hive.get_raw(p), Some(&42));
    /// ```
    pub fn insert_raw(&mut self, value: T) -> *const T {
        self.insert_raw_mut(value)
    }

    /// Inserts an element and returns a stable mutable raw pointer to it.
    ///
    /// See [`insert_raw`](Hive::insert_raw).
    pub fn insert_raw_mut(&mut self, value: T) -> *mut T {
        // SAFETY: Writing a value cannot unwind and initializes exactly one slot.
        unsafe {
            self.insert_raw_mut_with(|slot| {
                slot.write(value);
            })
        }
    }

    /// Constructs an element from a closure and inserts it.
    ///
    /// This is the safe counterpart to [`insert_with_uninit_raw`](Hive::insert_with_uninit_raw).
    /// The closure returns a fully initialized `T`, so there is no
    /// `MaybeUninit<T>` safety contract. The closure is evaluated before a
    /// hive slot is reserved — if it panics, the hive is unchanged.
    pub fn emplace_raw<F>(&mut self, f: F) -> *const T
    where
        F: FnOnce() -> T,
    {
        self.insert_raw(f())
    }

    /// Constructs an element from a closure, inserts it, and returns a mutable
    /// raw pointer.
    ///
    /// See [`emplace_raw`](Hive::emplace_raw).
    pub fn emplace_raw_mut<F>(&mut self, f: F) -> *mut T
    where
        F: FnOnce() -> T,
    {
        self.insert_raw_mut(f())
    }

    /// Inserts `T::default()`, then calls `f` on the initialized element before
    /// returning a stable pointer.
    ///
    /// Unlike [`insert_with_uninit_raw`](Hive::insert_with_uninit_raw), this method is
    /// safe because `f` receives an initialized `&mut T`. If `f` panics, the
    /// value stays in the hive with any changes already made.
    pub fn insert_with_raw<F>(&mut self, f: F) -> *const T
    where
        T: Default,
        F: FnOnce(&mut T),
    {
        self.insert_with_raw_mut(f)
    }

    /// Inserts `T::default()`, then calls `f` on the initialized element before
    /// returning a stable mutable pointer.
    ///
    /// See [`insert_with_raw`](Hive::insert_with_raw).
    pub fn insert_with_raw_mut<F>(&mut self, f: F) -> *mut T
    where
        T: Default,
        F: FnOnce(&mut T),
    {
        let ptr = self.insert_default_mut();
        // SAFETY: `ptr` was just returned by this hive and points to a live,
        // initialized element. The mutable borrow is limited to this call.
        f(unsafe { &mut *ptr });
        ptr
    }

    fn insert_default_mut(&mut self) -> *mut T
    where
        T: Default,
    {
        unsafe {
            if let Some(eg) = self.erasure_groups_head {
                self.insert_default_reuse_erased(eg)
            } else if let Some(tail) = self.tail {
                if !(*tail.as_ptr()).is_full() {
                    // The tail is untouched if Default panics before the write.
                    self.insert_append_tail_with(|slot| {
                        slot.ptr.as_ptr().write(T::default());
                        slot.ptr.as_ptr()
                    })
                } else {
                    self.insert_default_new_group()
                }
            } else {
                self.insert_default_first()
            }
        }
    }

    /// Constructs an element in-place in a hive slot.
    ///
    /// The closure receives a `&mut MaybeUninit<T>` pointing to uninitialized
    /// memory inside a hive slot. It must initialize the slot exactly once and
    /// must not unwind. Calling [`reshape`](Self::reshape) or
    /// [`shrink_to_fit`](Self::shrink_to_fit) can invalidate the returned
    /// pointer. See [pointer stability](Hive#pointer-stability).
    ///
    /// For fallible in-place initialization of `Unpin` values, enable the
    #[cfg_attr(
        feature = "pin-init",
        doc = "`pin-init` feature and use [`Self::insert_pin_init`] instead."
    )]
    #[cfg_attr(
        not(feature = "pin-init"),
        doc = "`pin-init` feature and use `insert_pin_init` instead."
    )]
    ///
    /// # Safety
    ///
    /// The closure must:
    /// - Initialize the supplied `MaybeUninit<T>` exactly once (via
    ///   `MaybeUninit::write` or equivalent).
    /// - **Not** read from the slot before initialization.
    /// - **Not** unwind (panic), before or after initializing the slot. The
    ///   hive may reserve or relink internal storage before invoking the
    ///   closure, so unwinding from the closure may leave internal bookkeeping
    ///   inconsistent.
    pub unsafe fn insert_with_uninit_raw<F>(&mut self, f: F) -> *const T
    where
        F: FnOnce(&mut MaybeUninit<T>),
    {
        self.insert_raw_mut_with(f)
    }

    /// Constructs an element in-place and returns a mutable raw pointer.
    ///
    /// # Safety
    ///
    /// See [`insert_with_uninit_raw`](Hive::insert_with_uninit_raw).
    pub unsafe fn insert_with_uninit_raw_mut<F>(&mut self, f: F) -> *mut T
    where
        F: FnOnce(&mut MaybeUninit<T>),
    {
        self.insert_raw_mut_with(f)
    }

    /// Initializes an `Unpin` element in-place in a hive slot.
    ///
    /// The initializer receives a pinned, uninitialized slot through
    /// [`pin_init::PinUninit`]. The element is considered inserted only if the
    /// initializer succeeds; on error, the hive remains unchanged apart from any
    /// allocation that may be retained for later reuse.
    ///
    /// The pointer remains stable across insertions and erasure of other
    /// elements. Calling [`reshape`](Self::reshape) or
    /// [`shrink_to_fit`](Self::shrink_to_fit) can move the value.
    /// Use [`crate::PinnedHive`] or a pinned pool guard for `!Unpin` values.
    ///
    /// ```compile_fail
    /// use core::{convert::Infallible, marker::PhantomPinned};
    /// use hive::Hive;
    ///
    /// let mut hive = Hive::new();
    /// hive.insert_pin_init_raw::<_, Infallible>(PhantomPinned).unwrap();
    /// ```
    ///
    /// # Panics
    ///
    /// The process aborts if the initializer unwinds. Use `Err` to report a
    /// recoverable initialization failure.
    #[cfg(feature = "pin-init")]
    pub fn insert_pin_init_raw<I, E>(&mut self, init: I) -> Result<*const T, E>
    where
        T: Unpin,
        I: Init<T, E>,
    {
        self.insert_pin_init_raw_mut(init)
            .map(|ptr| ptr as *const T)
    }

    /// Pin-initializes an element in-place and returns a mutable raw pointer.
    ///
    /// See [`insert_pin_init_raw`](Hive::insert_pin_init_raw).
    #[cfg(feature = "pin-init")]
    pub fn insert_pin_init_raw_mut<I, E>(&mut self, init: I) -> Result<*mut T, E>
    where
        T: Unpin,
        I: Init<T, E>,
    {
        // SAFETY: Unpin permits subsequent relocation.
        unsafe { self.init_slot(init) }
    }

    /// # Safety
    /// On success the owner must keep the value pinned through destruction.
    #[cfg(feature = "pin-init")]
    pub(crate) unsafe fn init_slot<I: Init<T, E>, E>(&mut self, init: I) -> Result<*mut T, E> {
        let slot = self.reserve_uninitialized_slot();
        if let Err(error) = pin_init_slot(slot.ptr, init) {
            self.release_slot_without_drop(&slot);
            return Err(error);
        }
        Ok(slot.ptr.as_ptr())
    }

    unsafe fn insert_raw_mut_with<F>(&mut self, f: F) -> *mut T
    where
        F: FnOnce(&mut MaybeUninit<T>),
    {
        self.insert_slot_with(|slot| {
            f(&mut *slot.ptr.as_ptr().cast());
            slot.ptr.as_ptr()
        })
    }

    // Let ordinary insertions return just the pointer while reservations
    // keep the coordinates. The callback must not unwind or reenter the hive.
    // Inline the dispatch so returning a full Slot avoids an extra copy.
    #[inline(always)]
    unsafe fn insert_slot_with<F, R>(&mut self, f: F) -> R
    where
        F: FnOnce(Slot<T, A>) -> R,
    {
        if let Some(eg) = self.erasure_groups_head {
            self.insert_reuse_erased_with(f, eg)
        } else if let Some(tail) = self.tail {
            if !(*tail.as_ptr()).is_full() {
                self.insert_append_tail_with(f)
            } else {
                self.insert_new_group_with(f)
            }
        } else {
            self.insert_first_with(f)
        }
    }

    /// Reserves an occupied slot without an initialized value.
    ///
    /// # Safety
    ///
    /// The caller must initialize it or release it without dropping before
    /// exposing the slot to any operation that reads or drops its contents.
    pub(crate) unsafe fn reserve_uninitialized_slot(&mut self) -> Slot<T, A> {
        self.insert_slot_with(core::convert::identity)
    }

    unsafe fn insert_default_first(&mut self) -> *mut T
    where
        T: Default,
    {
        let pending = self.prepare_unlinked_group(None);
        let group = pending.as_ptr();
        let mut guard = PendingGroupInsertion::new(self, pending, None);
        let ptr = Group::element_ptr(group, 0);
        ptr.write(T::default());
        guard.commit_first();
        ptr
    }

    unsafe fn insert_default_reuse_erased(&mut self, erasure_group: NonNull<Group<T, A>>) -> *mut T
    where
        T: Default,
    {
        let gp = erasure_group.as_ptr();
        let index = (*gp).free_list_head;
        debug_assert_ne!(index, Group::<T, A>::none_index());
        let next_free = free_list::head_next::<T, A>(erasure_group);
        let ptr = Group::element_ptr(erasure_group, index);

        let begin = self.begin;
        let update_begin = begin
            .group
            .is_some_and(|bg| erasure_group == bg && (index as usize) < begin.index);

        ptr.write(T::default());
        if free_list::consume_head_prefix(erasure_group, index, next_free, 1) {
            self.remove_from_erasures_list(erasure_group);
        }
        (*gp).active_count += 1;
        self.len += 1;

        if update_begin {
            self.begin = Cursor::at(erasure_group, index as usize);
        }

        ptr
    }

    unsafe fn insert_default_new_group(&mut self) -> *mut T
    where
        T: Default,
    {
        let prev = self.tail;
        let pending = self.prepare_unlinked_group(prev);
        let group = pending.as_ptr();
        let mut guard = PendingGroupInsertion::new(self, pending, prev);
        let ptr = Group::element_ptr(group, 0);
        ptr.write(T::default());
        guard.commit_new_group();
        ptr
    }

    unsafe fn prepare_unlinked_group(
        &mut self,
        prev: Option<NonNull<Group<T, A>>>,
    ) -> PendingGroup<T, A> {
        if let Some(group) = self.reserved_groups {
            let gp = group.as_ptr();
            self.reserved_groups = (*gp).next;
            Group::reset(group, prev);
            PendingGroup::Reserved {
                group,
                capacity_counted: self.head.is_some() || self.len == 0,
            }
        } else {
            PendingGroup::Allocated(Group::allocate(
                self.new_group_capacity(),
                prev,
                self.allocator.clone(),
            ))
        }
    }

    unsafe fn insert_first_with<F, R>(&mut self, f: F) -> R
    where
        F: FnOnce(Slot<T, A>) -> R,
    {
        let group = if self.reserved_groups.is_some() {
            self.reuse_reserved_group(None)
        } else {
            self.allocate_new_group(self.new_group_capacity(), None)
        };
        let gp = group.as_ptr();
        let slot = Slot::new(group, 0);
        let result = f(slot);
        (*gp).constructed = 1;
        (*gp).active_count = 1;
        self.len = 1;
        self.begin = Cursor::at(group, 0);
        result
    }

    unsafe fn insert_append_tail_with<F, R>(&mut self, f: F) -> R
    where
        F: FnOnce(Slot<T, A>) -> R,
    {
        let group = self.tail.unwrap();
        let gp = group.as_ptr();
        // All holes are filled before appending. Both counts therefore
        // advance from the same index, and only after initialization.
        let index = (*gp).constructed;
        debug_assert_eq!(index, (*gp).active_count);
        let slot = Slot::new(group, index);
        let result = f(slot);
        (*gp).constructed = index + 1;
        (*gp).active_count = index + 1;
        self.len += 1;
        result
    }

    unsafe fn insert_reuse_erased_with<F, R>(
        &mut self,
        f: F,
        erasure_group: NonNull<Group<T, A>>,
    ) -> R
    where
        F: FnOnce(Slot<T, A>) -> R,
    {
        // Access fields strictly through the raw `*mut Group` so we never hold
        // a Rust `&Group` / `&mut Group` borrow across nested helper calls that
        // reborrow the same group (e.g. `remove_from_erasures_list`).
        let gp = erasure_group.as_ptr();
        let index = (*gp).free_list_head;
        debug_assert_ne!(index, Group::<T, A>::none_index());
        let slot = Slot::new(erasure_group, index);

        let begin = self.begin;
        let update_begin = begin
            .group
            .is_some_and(|bg| erasure_group == bg && (index as usize) < begin.index);

        if free_list::consume_head_skipblock::<T, A>(erasure_group, index) {
            self.remove_from_erasures_list(erasure_group);
        }
        let result = f(slot);
        (*gp).active_count += 1;
        self.len += 1;

        if update_begin {
            self.begin = Cursor::at(erasure_group, index as usize);
        }

        result
    }

    unsafe fn insert_new_group_with<F, R>(&mut self, f: F) -> R
    where
        F: FnOnce(Slot<T, A>) -> R,
    {
        let prev = self.tail;
        let cap = self.new_group_capacity();
        let group = if self.reserved_groups.is_some() {
            self.reuse_reserved_group(prev)
        } else {
            self.allocate_new_group(cap, prev)
        };
        let gp = group.as_ptr();
        let slot = Slot::new(group, 0);
        let result = f(slot);
        (*gp).constructed = 1;
        (*gp).active_count = 1;
        self.len += 1;
        result
    }
}

/// Publish the initialized prefix once per run, even if Iterator::next panics.
struct BulkFill<'a, T, A: Allocator + Clone> {
    hive: &'a mut Hive<T, A>,
    group: NonNull<Group<T, A>>,
    // None for the unconstructed tail. An erased run stores its links in
    // the first vacant slot, which the first write will overwrite.
    next_free: Option<u16>,
    written: u16,
}

impl<T, A: Allocator + Clone> BulkFill<'_, T, A> {
    /// The range must be the current free-list head run or unused tail.
    /// Returns false at the first None, including for non-fused iterators.
    unsafe fn fill(mut self, start: u16, count: u16, iter: &mut impl Iterator<Item = T>) -> bool {
        let base = Group::element_ptr(self.group, start).cast::<u8>();
        // Slots can be wider than T to accommodate inline free-list links.
        let stride = Group::<T, A>::SLOT_SIZE;
        for i in 0..count as usize {
            let Some(value) = iter.next() else {
                return false;
            };
            base.add(i * stride).cast::<T>().write(value);
            self.written = (i + 1) as u16;
        }
        true
    }
}

impl<T, A: Allocator + Clone> Drop for BulkFill<'_, T, A> {
    fn drop(&mut self) {
        if self.written == 0 {
            return;
        }
        // SAFETY: fill owns the hive exclusively. Only the initialized prefix
        // changed, so the old skipfield and group counts still describe the run.
        unsafe {
            let gp = self.group.as_ptr();
            (*gp).active_count += self.written;
            self.hive.len += self.written as usize;
            if let Some(next) = self.next_free {
                let index = (*gp).free_list_head;
                if free_list::consume_head_prefix(self.group, index, next, self.written) {
                    self.hive.remove_from_erasures_list(self.group);
                }
                if index == 0 && self.hive.head == Some(self.group) {
                    self.hive.begin = Cursor::at(self.group, 0);
                }
            } else {
                // All holes have been filled, so active_count is the end index.
                (*gp).constructed = (*gp).active_count;
            }
        }
    }
}

enum PendingGroup<T, A: Allocator> {
    Allocated(NonNull<Group<T, A>>),
    Reserved {
        group: NonNull<Group<T, A>>,
        capacity_counted: bool,
    },
}

impl<T, A: Allocator> PendingGroup<T, A> {
    fn as_ptr(&self) -> NonNull<Group<T, A>> {
        match *self {
            Self::Allocated(group) | Self::Reserved { group, .. } => group,
        }
    }

    fn capacity_is_counted(&self) -> bool {
        matches!(
            *self,
            Self::Reserved {
                capacity_counted: true,
                ..
            }
        )
    }
}

struct PendingGroupInsertion<'a, T, A: Allocator + Clone> {
    hive: &'a mut Hive<T, A>,
    group: PendingGroup<T, A>,
    prev: Option<NonNull<Group<T, A>>>,
    committed: bool,
}

impl<'a, T, A: Allocator + Clone> PendingGroupInsertion<'a, T, A> {
    fn new(
        hive: &'a mut Hive<T, A>,
        group: PendingGroup<T, A>,
        prev: Option<NonNull<Group<T, A>>>,
    ) -> Self {
        Self {
            hive,
            group,
            prev,
            committed: false,
        }
    }

    unsafe fn commit_first(&mut self) {
        let group = self.group.as_ptr();
        let gp = group.as_ptr();
        debug_assert!(self.prev.is_none());
        (*gp).constructed = 1;
        (*gp).active_count = 1;
        if !self.group.capacity_is_counted() {
            self.hive.capacity += (*gp).capacity as usize;
        }
        self.hive.head = Some(group);
        self.hive.tail = Some(group);
        self.hive.len = 1;
        self.hive.begin = Cursor::at(group, 0);
        self.committed = true;
    }

    unsafe fn commit_new_group(&mut self) {
        let group = self.group.as_ptr();
        let gp = group.as_ptr();
        let prev = self.prev;
        (*gp).constructed = 1;
        (*gp).active_count = 1;
        if !self.group.capacity_is_counted() {
            self.hive.capacity += (*gp).capacity as usize;
        }
        if let Some(p) = prev {
            (*p.as_ptr()).next = Some(group);
        }
        if self.hive.head.is_none() {
            self.hive.head = Some(group);
        }
        self.hive.tail = Some(group);
        self.hive.len += 1;
        self.committed = true;
    }
}

impl<T, A: Allocator + Clone> Drop for PendingGroupInsertion<'_, T, A> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }

        unsafe {
            match self.group {
                PendingGroup::Allocated(group) => Group::deallocate_group(group),
                PendingGroup::Reserved { group, .. } => {
                    let gp = group.as_ptr();
                    (*gp).next = self.hive.reserved_groups;
                    (*gp).prev = None;
                    (*gp).erasures_next = None;
                    (*gp).erasures_prev = None;
                    (*gp).free_list_head = Group::<T, A>::none_index();
                    (*gp).active_count = 0;
                    self.hive.reserved_groups = Some(group);
                }
            }
        }
    }
}

/// Runs an initializer for a uniquely reserved, uninitialized slot.
///
/// # Safety
///
/// The slot must be exclusively accessible and remain allocated throughout
/// initialization. On success, the caller must uphold the pinning guarantee.
#[cfg(feature = "pin-init")]
pub(crate) unsafe fn pin_init_slot<T, I: Init<T, E>, E>(ptr: NonNull<T>, init: I) -> Result<(), E> {
    struct AbortOnUnwind;

    impl Drop for AbortOnUnwind {
        fn drop(&mut self) {
            // A second panic aborts even in no_std builds. The initializer may
            // have pinned a value whose initialization state we cannot inspect.
            panic!("pin initializer unwound");
        }
    }

    let slot = &mut *ptr.as_ptr().cast::<MaybeUninit<T>>();
    let guard = AbortOnUnwind;
    let result = init.__init(PinUninit::new(slot));
    core::mem::forget(guard);
    result.map(|_| ()).map_err(|err| err.into_inner())
}

// ── Erase ──

impl<T, A: Allocator + Clone> Hive<T, A> {
    /// Erases an element identified by the raw pointer returned from a prior
    /// insertion.
    ///
    /// The element is dropped and its slot is made available for reuse by the
    /// next insertion. The skipfield is updated so that iteration skips the
    /// erased slot.
    ///
    /// The function takes `*const T` rather than `&T` or `&mut T`. This is
    /// intentional: erasure destroys the element and overwrites slot memory for
    /// the per-group free-list. If a Rust reference were passed, the aliasing
    /// rules (Stacked/Tree Borrows) would consider the argument's provenance
    /// still-active after the call, violating the model when the slot is reused
    /// through a different provenance path.
    ///
    /// # Safety
    ///
    /// `element_ptr` must be a valid pointer previously returned by this hive
    /// (via [`insert_raw`](Hive::insert_raw), [`insert_raw_mut`](Hive::insert_raw_mut), an
    /// iterator, [`get_raw`](Hive::get_raw)/[`get_raw_mut`](Hive::get_raw_mut), etc.) to an
    /// element that has not already been erased. No references to that
    /// element may remain live. Reuse of the address does not renew an
    /// erased pointer's permission to erase the replacement.
    ///
    /// # Panics
    ///
    /// In both debug and release builds, the slot lookup panics if it cannot
    /// find an occupied slot for `element_ptr`.
    ///
    /// # Panic safety
    ///
    /// If `T::drop` panics, the slot is still erased during unwinding.
    pub unsafe fn erase_raw(&mut self, element_ptr: *const T) {
        assert!(self.try_erase_raw(element_ptr), "element is not live");
    }

    /// # Safety
    /// If the address belongs to this hive, the caller must have exclusive
    /// access to its live element, just as for `erase_raw`. Foreign addresses
    /// are compared only and cause no change to any element.
    pub(crate) unsafe fn try_erase_raw(&mut self, ptr: *const T) -> bool {
        let Some((group, index)) = self.find_occupied_slot(ptr) else {
            return false;
        };
        self.erase_slot(group, index);
        true
    }

    unsafe fn erase_slot(&mut self, group: NonNull<Group<T, A>>, index: u16) {
        // The lookup may have started with a pointer derived from a shared
        // reference. Use the group's writable pointer to run the destructor.
        let ptr = Group::element_ptr(group, index);

        // Commit erasure only after drop glue finishes, including on unwind.
        struct FinishErase<'a, T, A: Allocator + Clone> {
            hive: &'a mut Hive<T, A>,
            group: NonNull<Group<T, A>>,
            index: u16,
        }
        impl<T, A: Allocator + Clone> Drop for FinishErase<'_, T, A> {
            fn drop(&mut self) {
                unsafe { self.hive.finish_erase(self.group, self.index) }
            }
        }
        let _finish = FinishErase {
            hive: self,
            group,
            index,
        };
        ptr.drop_in_place();
    }

    /// Releases a slot without running its destructor.
    ///
    /// # Safety
    ///
    /// The slot must have remained occupied in this hive at its original
    /// coordinates since reservation. The caller must have exclusive access
    /// and the value must be uninitialized, already dropped, or need no drop glue.
    #[inline]
    pub(crate) unsafe fn release_slot_without_drop(&mut self, slot: &Slot<T, A>) {
        let index = Self::selected_index(slot.group, slot.ptr.as_ptr());
        self.finish_erase(slot.group, index);
    }

    // The pointer belongs to an occupied slot in group. Only its address is
    // needed, so the slot may already have been dropped or be uninitialized.
    unsafe fn selected_index(group: NonNull<Group<T, A>>, ptr: *mut T) -> u16 {
        let offset = ptr.addr() - Group::elements_base(group).addr();
        (offset / Group::<T, A>::SLOT_SIZE) as u16
    }

    // Commit a contiguous range of destroyed slots in a group that remains live.
    unsafe fn finish_range_erase(&mut self, group: NonNull<Group<T, A>>, index: u16, len: u16) {
        let gp = group.as_ptr();
        if self.begin.group == Some(group) && self.begin.index == usize::from(index) {
            let last = usize::from(index) + usize::from(len) - 1;
            self.begin = Cursor::at(group, last).advance_forward();
        }
        (*gp).active_count -= len;
        self.len -= usize::from(len);
        if free_list::mark_erased_range(group, index, len) {
            self.add_to_erasures_list(group);
        }
    }

    unsafe fn finish_group_erase(&mut self, group: NonNull<Group<T, A>>, prefer_prev: bool) {
        let was_begin_group = Some(group) == self.begin.group;
        self.move_to_reserved_list(group, prefer_prev);
        if was_begin_group {
            self.begin = if let Some(head) = self.head {
                Cursor::at(head, Group::skipfield_at(head, 0) as usize)
            } else {
                Cursor::null()
            };
        }
    }

    #[inline]
    unsafe fn finish_erase(&mut self, group: NonNull<Group<T, A>>, index: u16) {
        let gp = group.as_ptr();
        self.len -= 1;
        let new_active = (*gp).active_count - 1;
        (*gp).active_count = new_active;

        if new_active > 0 {
            let begin = self.begin;
            if Some(group) == begin.group && index as usize == begin.index {
                // Advance before merging this slot into any following erased run.
                self.begin = begin.advance_forward();
            }
            if free_list::mark_erased::<T, A>(group, index) {
                self.add_to_erasures_list(group);
            }
        } else {
            // Slot zero suggests a descending run. A vacant prefix can hide
            // one, and a forward sweep can leave only slot zero live. Either
            // way, the surviving neighbors are adjacent after unlinking.
            self.finish_group_erase(group, index == 0);
        }
    }

    /// Removes all elements from the hive.
    ///
    /// All elements are dropped. Memory blocks are moved to the reserved pool
    /// and may be reused on subsequent insertions. To release the reserved
    /// blocks as well, call [`trim_capacity`](Hive::trim_capacity) or
    /// [`shrink_to_fit`](Hive::shrink_to_fit) afterwards.
    ///
    /// Takes O(1) time if `T` needs no drop glue, otherwise O(n) plus the
    /// cost of running the destructors.
    ///
    /// # Panic safety
    ///
    /// If an element destructor panics, that element is removed and the hive
    /// remains valid. Elements not yet visited remain in the hive.
    ///
    /// # Examples
    ///
    /// ```
    /// use hive::Hive;
    ///
    /// let mut hive = Hive::new();
    /// hive.insert(1);
    /// hive.insert(2);
    /// hive.clear();
    /// assert!(hive.is_empty());
    /// assert_eq!(hive.len(), 0);
    /// ```
    pub fn clear(&mut self) {
        if self.len == 0 {
            return;
        }
        let tail = self.tail.unwrap();
        if needs_drop::<T>() {
            // SAFETY: On success we immediately detach all cleared groups.
            unsafe { self.drop_for_clear() };
        }

        // SAFETY: The nonempty active chain ends at tail and is disjoint
        // from the reserved chain. No values remain to be dropped.
        unsafe { (*tail.as_ptr()).next = self.reserved_groups };
        self.reserved_groups = self.head.take();
        self.tail = None;
        self.erasure_groups_head = None;
        self.erasure_groups_tail = None;
        self.lookup_hint.set(None);
        self.begin = Cursor::null();
        self.len = 0;
    }

    /// Drops live elements in iteration order, leaving metadata intact on success.
    ///
    /// # Safety
    ///
    /// The caller must discard the active chain's metadata immediately on return.
    unsafe fn drop_for_clear(&mut self) {
        struct ClearGuard<'a, T, A: Allocator + Clone> {
            hive: &'a mut Hive<T, A>,
            dropped: usize,
        }

        impl<T, A: Allocator + Clone> Drop for ClearGuard<'_, T, A> {
            fn drop(&mut self) {
                // Only unwind pays for per-slot bookkeeping. The skipfields
                // still describe the original live sequence, so remove its
                // dropped prefix without running any more destructors.
                for _ in 0..self.dropped {
                    unsafe {
                        let head = self.hive.head.unwrap();
                        let first = Group::skipfield_at(head, 0);
                        self.hive.finish_erase(head, first);
                    }
                }
            }
        }

        let mut guard = ClearGuard {
            hive: self,
            dropped: 0,
        };
        let mut current = guard.hive.head;
        while let Some(group) = current {
            let g = group.as_ref();
            // Count each slot before calling user code, including a destructor
            // that panics. active_count excludes the uninitialized tail.
            if g.free_list_head == Group::<T, A>::none_index() {
                for index in 0..g.active_count {
                    guard.dropped += 1;
                    Group::element_ptr(group, index).drop_in_place();
                }
            } else {
                let mut index = 0;
                for _ in 0..g.active_count {
                    index += Group::skipfield_at(group, index) as usize;
                    guard.dropped += 1;
                    Group::element_ptr(group, index as u16).drop_in_place();
                    index += 1;
                }
            }
            current = g.next;
        }
        core::mem::forget(guard);
    }

    /// Keeps only the elements for which `f` returns `true`.
    ///
    /// Visits elements in iteration order in O(n) time without allocating.
    /// Each rejected value is dropped in place before the next call to `f`.
    ///
    /// If the predicate panics, earlier rejections stay erased and the current
    /// element remains. If a destructor panics, its element is erased too.
    /// In either case, unvisited elements remain in their original slots.
    ///
    /// # Examples
    ///
    /// ```
    /// use hive::Hive;
    ///
    /// let mut hive = Hive::new();
    /// hive.insert(1);
    /// hive.insert(2);
    /// hive.insert(3);
    /// hive.retain(|&x| x % 2 == 0);
    /// assert_eq!(hive.len(), 1);
    /// ```
    pub fn retain<F: FnMut(&T) -> bool>(&mut self, mut f: F) {
        // SAFETY: retain_by visits only live slots, once each.
        self.retain_by(|ptr| f(unsafe { &*ptr }));
    }

    /// Visits each element in iteration order and keeps it if `f` returns true.
    ///
    /// Like [`retain`](Hive::retain), this drops rejected elements in place
    /// without allocating. If the predicate panics, mutations are preserved,
    /// earlier rejections stay erased and the current element remains. A
    /// panicking destructor still removes its element. Unvisited elements stay
    /// in their original slots.
    ///
    /// ```
    /// let mut h: hive::Hive<_> = (1..=3).collect();
    /// h.retain_mut(|n| { *n *= 2; *n > 2 });
    /// assert!(h.iter().copied().eq([4, 6]));
    /// ```
    pub fn retain_mut<F: FnMut(&mut T) -> bool>(&mut self, mut f: F) {
        // SAFETY: The exclusive borrow covers all slots. Each callback
        // reborrows only its own slot and ends before any destruction.
        self.retain_by(|ptr| f(unsafe { &mut *ptr }));
    }

    fn retain_by(&mut self, mut keep: impl FnMut(*mut T) -> bool) {
        let mut current = self.head;
        while let Some(group) = current {
            // SAFETY: Save the link before the guard can retire this group.
            // Committing a run never changes the slots after the next survivor.
            unsafe {
                let gp = group.as_ptr();
                current = (*gp).next;
                let count = (*gp).active_count;
                if count == 0 {
                    continue;
                }
                let dense = count == (*gp).constructed;
                // Capacity and the slot base stay fixed through the last visit.
                // Skipfield entries can change when a rejected run is committed.
                let elements = Group::elements_base(group);
                let mut rejected = Rejected {
                    hive: self,
                    group,
                    dense,
                    first: 0,
                    count: 0,
                };
                let mut visit = |index| {
                    let ptr = elements
                        .add(usize::from(index) * Group::<T, A>::SLOT_SIZE)
                        .cast::<T>();
                    if keep(ptr) {
                        if rejected.count != 0 {
                            rejected.commit();
                        }
                    } else {
                        if rejected.count == 0 {
                            rejected.first = index;
                        }
                        // Include a panicking destructor, but never a slot
                        // whose predicate has not yet returned.
                        rejected.count += 1;
                        ptr.drop_in_place();
                    }
                };
                if dense {
                    for index in 0..count {
                        visit(index);
                    }
                } else {
                    let mut index = 0;
                    for _ in 0..count {
                        index += usize::from(Group::skipfield_at(group, index));
                        visit(index as u16);
                        index += 1;
                    }
                }
            }
        }
    }
}

// A run of rejected values in iteration order, possibly spanning old holes.
// Destructors run immediately. Only the metadata waits for a survivor, the
// group boundary or unwinding, so an entire group can be detached at once.
struct Rejected<'a, T, A: Allocator + Clone> {
    hive: &'a mut Hive<T, A>,
    group: NonNull<Group<T, A>>,
    dense: bool,
    first: u16,
    count: u16,
}

impl<T, A: Allocator + Clone> Drop for Rejected<'_, T, A> {
    fn drop(&mut self) {
        if self.count != 0 {
            // SAFETY: Every counted slot has finished dropping, even on unwind.
            unsafe { self.commit() };
        }
    }
}

impl<T, A: Allocator + Clone> Rejected<'_, T, A> {
    #[inline]
    unsafe fn commit(&mut self) {
        let first = self.first;
        let count = core::mem::take(&mut self.count);
        // Alternating rejections commit once per pair. Skip the general run
        // logic, but leave retirement of the last live slot to the group path.
        if count == 1 && (*self.group.as_ptr()).active_count > 1 {
            self.hive.finish_erase(self.group, first);
            return;
        }
        Commit { hive: self.hive }.run(self.group, self.dense, first, count);
    }
}

struct Commit<'a, T, A: Allocator + Clone> {
    hive: &'a mut Hive<T, A>,
}

impl<T, A: Allocator + Clone> Commit<'_, T, A> {
    // The next remaining live slots starting at first have been destroyed.
    // Pass the run by value so the hot loop can keep first and count in
    // registers without spilling the guard across this out-of-line call.
    #[inline(never)]
    unsafe fn run(self, group: NonNull<Group<T, A>>, dense: bool, first: u16, mut remaining: u16) {
        if remaining == (*group.as_ptr()).active_count {
            // Preserve the original counts for Group::reset.
            self.hive.len -= usize::from(remaining);
            self.hive.finish_group_erase(group, false);
            return;
        }

        let mut index = first;
        loop {
            // Dense on entry means no old holes in the uncommitted suffix.
            // Otherwise split at each hole, saving its length before erasure
            // merges it into the free list.
            let mut len = remaining;
            let mut gap = 0;
            if !dense {
                len = 1;
                while len < remaining {
                    gap = Group::skipfield_at(group, usize::from(index + len));
                    if gap != 0 {
                        break;
                    }
                    len += 1;
                }
            }
            if len == 1 {
                self.hive.finish_erase(group, index);
            } else {
                self.hive.finish_range_erase(group, index, len);
            }
            remaining -= len;
            if remaining == 0 {
                break;
            }
            index += len + gap;
        }
    }
}

// ── Reserve / shrink ──

impl<T, A: Allocator + Clone> Hive<T, A> {
    /// Ensures capacity for at least `additional` more elements.
    ///
    /// This intentionally follows Rust collection semantics (`Vec::reserve`), not
    /// the C++ total-capacity semantics of `std::hive::reserve(n)`.
    ///
    /// If `additional` elements cannot fit within existing capacity, new groups
    /// are allocated up to `max_block_capacity` per group and placed on the
    /// reserved list.
    ///
    /// # Panics
    /// Panics before allocation if the requested length exceeds [`max_size`](Self::max_size).
    ///
    /// # Examples
    ///
    /// ```
    /// use hive::Hive;
    ///
    /// let mut hive: Hive<i32> = Hive::new();
    /// hive.reserve(1000);
    /// assert!(hive.capacity() >= 1000);
    /// ```
    pub fn reserve(&mut self, additional: usize) {
        let needed = self
            .len
            .checked_add(additional)
            .filter(|&len| len <= self.max_size())
            .expect("hive: capacity overflow");
        if needed <= self.capacity {
            return;
        }
        let mut remaining = needed - self.capacity;
        while remaining > 0 {
            // Match insertion growth for small batches. Using the live
            // length keeps the last block of an initial reservation small.
            let cap = remaining
                .max(self.len)
                .min(self.max_block_capacity as usize)
                .max(self.min_block_capacity as usize) as u16;
            self.reserve_group(cap);
            remaining = remaining.saturating_sub(cap as usize);
        }
        if self.len == 0 && self.head.is_none() {
            let head = self.reserved_groups.expect("reserve allocated nothing");
            unsafe {
                let hp = head.as_ptr();
                // The loop above pushed at least one freshly allocated group.
                debug_assert_eq!((*hp).constructed, 0);
                debug_assert_eq!((*hp).active_count, 0);
                debug_assert_eq!((*hp).free_list_head, Group::<T, A>::none_index());
                let next = (*hp).next;
                self.reserved_groups = next;
                (*hp).next = None;
            }
            self.head = Some(head);
            self.tail = Some(head);
            self.lookup_hint.set(None);
            self.begin = unsafe { Cursor::at(head, 0) };
        }
    }

    /// Shrinks the hive to use only the minimum capacity needed for its current
    /// elements.
    ///
    /// If live groups can use fewer slots under the current limits, this
    /// moves all elements and invalidates their pointers. Otherwise only
    /// empty groups are freed. Use [`trim_capacity`](Self::trim_capacity)
    /// to preserve all live pointers. This is an O(n) operation.
    pub fn shrink_to_fit(&mut self) {
        if self.capacity == self.len {
            return;
        }
        if self.len == 0 {
            self.trim_capacity();
            return;
        }

        self.trim_capacity();
        let limits = self.block_capacity_limits();
        if self.capacity > self.compact_capacity(limits) {
            self.compact_to_limits(limits);
        }
    }

    /// Updates block capacity limits. Only elements in groups outside the
    /// new limits move, invalidating pointers to those elements. All other
    /// elements retain their addresses. Iteration order may change as moved
    /// values fill existing holes and unused tail slots before growing.
    ///
    /// Reserved groups outside the new limits are released. An empty hive
    /// releases all capacity.
    ///
    /// Returns [`InvalidBlockCapacityLimits`] if the limits are invalid.
    pub fn reshape(
        &mut self,
        limits: BlockCapacityLimits,
    ) -> Result<(), InvalidBlockCapacityLimits> {
        Self::check_block_capacity_limits(limits)?;
        if self.len == 0 {
            self.trim_capacity();
        } else {
            self.deallocate_reserved_outside_limits(limits);
            let mut current = self.head;
            while let Some(group) = current {
                // SAFETY: Walk the active chain only until the first mismatch.
                unsafe {
                    let gp = group.as_ptr();
                    if (*gp).capacity < limits.min || (*gp).capacity > limits.max {
                        self.reshape_from(group, limits);
                        return Ok(());
                    }
                    current = (*gp).next;
                }
            }
        }
        self.min_block_capacity = limits.min;
        self.max_block_capacity = limits.max;
        Ok(())
    }

    // Keep staging and its unwind cleanup off the compatible path.
    // SAFETY: first is the first excluded active group. All reserves fit.
    #[inline(never)]
    unsafe fn reshape_from(&mut self, first: NonNull<Group<T, A>>, limits: BlockCapacityLimits) {
        let mut excluded = (*first.as_ptr()).capacity as usize;
        let mut current = (*first.as_ptr()).next;
        while let Some(group) = current {
            let gp = group.as_ptr();
            if (*gp).capacity < limits.min || (*gp).capacity > limits.max {
                excluded += (*gp).capacity as usize;
            }
            current = (*gp).next;
        }

        // Stage all allocations before unlinking. Even a panicking allocator
        // clone leaves the live chain intact and under the original limits.
        let mut staging = Self::new_in(self.allocator.clone());
        let retained = self.capacity - excluded;
        staging.reserve_compact(self.len.saturating_sub(retained), limits);
        // The retained and staged slots together fit every value.
        // No allocator or user code runs during the ownership transfer.
        self.capacity = retained + staging.capacity;
        self.evacuate_groups(first, limits, &mut staging);
        // Publish the limits before staging drops the retired groups, in
        // case a group allocator's destructor unwinds.
        self.min_block_capacity = limits.min;
        self.max_block_capacity = limits.max;
    }

    // SAFETY: All reserved groups must fit the limits and together with
    // surviving groups and staging provide capacity for the entire hive.
    unsafe fn evacuate_groups(
        &mut self,
        first: NonNull<Group<T, A>>,
        limits: BlockCapacityLimits,
        staging: &mut Self,
    ) {
        staging.capacity = 0;
        while let Some(group) = staging.reserved_groups {
            let gp = group.as_ptr();
            staging.reserved_groups = (*gp).next;
            (*gp).next = self.reserved_groups;
            self.reserved_groups = Some(group);
        }

        // Prepend in reverse order so a complete evacuation preserves order.
        // Keep the original skipfields intact until every value is moved.
        let mut current = self.tail;
        while let Some(group) = current {
            let gp = group.as_ptr();
            current = (*gp).prev;
            if (*gp).capacity < limits.min || (*gp).capacity > limits.max {
                self.unlink_group(group, true);
                self.len -= (*gp).active_count as usize;
                staging.capacity += (*gp).capacity as usize;
                (*gp).next = staging.reserved_groups;
                staging.reserved_groups = Some(group);
                if group == first {
                    break;
                }
            }
        }
        self.begin = match self.head {
            Some(head) => Cursor::at(head, Group::skipfield_at(head, 0) as usize),
            None => Cursor::null(),
        };

        let mut retired = staging.reserved_groups;
        while let Some(group) = retired {
            let gp = group.as_ptr();
            let mut cur = Cursor::at(group, Group::skipfield_at(group, 0) as usize);
            for remaining in (0..(*gp).active_count).rev() {
                // Disjoint slots. Avoid a T-sized temporary on the stack.
                self.insert_with_uninit_raw(|slot| {
                    core::ptr::copy_nonoverlapping(cur.element, slot.as_mut_ptr(), 1);
                });
                if remaining != 0 {
                    cur = cur.advance_forward();
                }
            }
            retired = (*gp).next;
        }
    }

    /// Deallocates all reserved (empty) groups, reducing capacity to the
    /// total capacity of groups currently holding live elements.
    ///
    /// This does not affect live elements or compact them. The hive can still
    /// grow afterward.
    pub fn trim_capacity(&mut self) {
        self.trim_capacity_to(0);
    }

    /// Releases whole empty groups until capacity is at most
    /// `retain_capacity` or only groups with live elements remain.
    ///
    /// Capacity can fall below the target because groups cannot be split.
    /// This never moves live elements.
    pub fn trim_capacity_to(&mut self, retain_capacity: usize) {
        while self.capacity > retain_capacity {
            let Some(group) = self.reserved_groups else {
                // The first reservation installs one empty active group.
                if self.is_empty() {
                    self.deallocate_empty_head();
                }
                break;
            };
            // SAFETY: Unlink the empty group before freeing it, including
            // when the group's allocator panics on drop.
            unsafe {
                self.reserved_groups = group.as_ref().next;
                self.capacity -= group.as_ref().capacity as usize;
                Group::deallocate_group(group);
            }
        }
    }
}

impl<T: Clone, A: Allocator + Clone> Hive<T, A> {
    /// Clears the hive and fills it with `len` copies of `value`.
    ///
    /// This is an O(len) operation.
    ///
    /// # Examples
    ///
    /// ```
    /// use hive::Hive;
    ///
    /// let mut hive = Hive::new();
    /// hive.assign(3, 7);
    /// assert_eq!(hive.len(), 3);
    /// ```
    pub fn assign(&mut self, len: usize, value: T) {
        self.clear();
        self.reserve(len);
        self.insert_many(core::iter::repeat_with(|| value.clone()).take(len));
    }
}

impl<T, A: Allocator + Clone> Hive<T, A> {
    /// Clears the hive and replaces its contents with elements from an iterator.
    ///
    /// Equivalent to `clear()` followed by `extend(iter)`, but avoids
    /// double-buffering.
    pub fn assign_from_iter<I: IntoIterator<Item = T>>(&mut self, iter: I) {
        self.clear();
        self.extend(iter);
    }

    /// Inserts all elements from an iterator without clearing existing
    /// contents.
    ///
    /// Unlike [`extend`](Hive::extend), this does not pre-reserve capacity based
    /// on the iterator's size hint. It is equivalent to repeated
    /// [`insert`](Hive::insert) calls.
    pub fn insert_many<I: IntoIterator<Item = T>>(&mut self, iter: I) {
        let mut iter = iter.into_iter();
        // SAFETY: consume holes in the same order as insert, always starting
        // at the head of a maximal erased run. Its first skipfield is its size.
        while let Some(group) = self.erasure_groups_head {
            unsafe {
                let gp = group.as_ptr();
                let index = (*gp).free_list_head;
                let count = Group::skipfield_at(group, index as usize);
                if count == 1 {
                    let Some(value) = iter.next() else { return };
                    self.insert_reuse_erased_with(|slot| slot.ptr.as_ptr().write(value), group);
                    continue;
                }
                let fill = BulkFill {
                    hive: self,
                    group,
                    next_free: Some(free_list::head_next(group)),
                    written: 0,
                };
                if !fill.fill(index, count, &mut iter) {
                    return;
                }
            }
        }

        while let Some(first) = iter.next() {
            // Reuse normal growth and allocation logic, and only link a new
            // group once we have a value for it.
            self.insert_raw(first);
            // SAFETY: the tail is now nonempty and has no erased slots.
            // Its unused suffix has a zeroed skipfield from allocation/reset.
            unsafe {
                let group = self.tail.unwrap();
                let gp = group.as_ptr();
                let start = (*gp).active_count;
                let count = (*gp).capacity - start;
                let fill = BulkFill {
                    hive: self,
                    group,
                    next_free: None,
                    written: 0,
                };
                if !fill.fill(start, count, &mut iter) {
                    return;
                }
            }
        }
    }

    /// Splices all elements from `source` into `self` by transferring whole
    /// groups.
    ///
    /// On success, existing element pointers into both hives remain valid and
    /// now refer to elements in `self`. `source` is left empty, except for any
    /// reserved capacity it already held.
    ///
    /// Self-splicing (passing `self` as `source`) is a no-op and returns
    /// `Ok(())`.
    ///
    /// Returns [`IncompatibleSplice`] if any active source group is outside the
    /// destination hive's current block capacity limits. On error, both hives
    /// are left unchanged.
    pub fn splice(&mut self, source: &mut Self) -> Result<(), IncompatibleSplice> {
        if core::ptr::eq(self, source) || source.is_empty() {
            return Ok(());
        }

        let limits = self.block_capacity_limits();
        let mut source_active_capacity = 0;
        let mut group = source.head;
        while let Some(g) = group {
            unsafe {
                let gp = g.as_ptr();
                if (*gp).capacity < limits.min || (*gp).capacity > limits.max {
                    return Err(IncompatibleSplice);
                }
                source_active_capacity += (*gp).capacity as usize;
                group = (*gp).next;
            }
        }

        if self.len == 0 {
            self.deallocate_empty_head();
        }

        unsafe {
            let source_head = source.head.unwrap();
            let source_tail = source.tail.unwrap();
            if self.len == 0 {
                self.head = Some(source_head);
                self.begin = source.begin;
            } else {
                self.mark_tail_unused_as_erased();
                let tail = self.tail.unwrap();
                (*tail.as_ptr()).next = Some(source_head);
                (*source_head.as_ptr()).prev = Some(tail);
            }
            self.append_erasures_list(source);
            self.tail = Some(source_tail);
            self.len += source.len;
            self.capacity += source_active_capacity;
            self.lookup_hint.set(None);

            source.head = None;
            source.tail = None;
            source.begin = Cursor::null();
            source.len = 0;
            source.capacity -= source_active_capacity;
            source.lookup_hint.set(None);
        }

        Ok(())
    }
}

impl<T: PartialEq, A: Allocator + Clone> Hive<T, A> {
    /// Removes consecutive duplicate elements (as determined by `==`).
    ///
    /// Returns the number of elements erased. The hive **must** be sorted (see
    /// [`sort`](Hive::sort)) before calling `unique`, or behavior is
    /// unspecified. See [`unique_by`](Hive::unique_by) for allocation and
    /// panic behavior.
    ///
    /// # Examples
    ///
    /// ```
    /// use hive::Hive;
    ///
    /// let mut hive = Hive::new();
    /// hive.extend([1, 1, 2, 3, 3]);
    /// hive.sort();
    /// let removed = hive.unique();
    /// assert_eq!(removed, 2);
    /// assert_eq!(hive.len(), 3);
    /// ```
    pub fn unique(&mut self) -> usize {
        self.unique_by(|a, b| a == b)
    }
}

impl<T, A: Allocator + Clone> Hive<T, A> {
    /// Removes consecutive duplicates using a custom equality predicate.
    ///
    /// Returns the number of elements erased. Like [`unique`](Hive::unique),
    /// this requires a sorted hive. Each element after the first is compared
    /// with the last survivor. Duplicates are dropped in place immediately,
    /// without allocating.
    ///
    /// If comparison panics, earlier duplicates stay erased and the current
    /// element remains. A panicking destructor still removes its element.
    /// Unvisited elements remain in their original slots.
    ///
    /// # Examples
    ///
    /// ```
    /// use hive::Hive;
    ///
    /// let mut hive = Hive::new();
    /// hive.extend(["a", "A", "b"]);
    /// hive.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    /// let removed = hive.unique_by(|a, b| a.eq_ignore_ascii_case(b));
    /// assert_eq!(removed, 1);
    /// ```
    pub fn unique_by<F>(&mut self, mut same_bucket: F) -> usize
    where
        F: FnMut(&T, &T) -> bool,
    {
        if self.len < 2 {
            return 0;
        }

        let original_len = self.len;
        let mut previous: Option<*mut T> = None;
        self.retain_by(|current| {
            if let Some(prev) = previous {
                // SAFETY: The last survivor stays in its slot across holes
                // and group retirements. The current slot is live and distinct.
                if unsafe { same_bucket(&*prev, &*current) } {
                    return false;
                }
            }
            previous = Some(current);
            true
        });
        original_len - self.len
    }
}

// ── Sort ──

impl<T, A: Allocator> Hive<T, A> {
    fn sort_small(&mut self, compare: impl FnMut(&T, &T) -> core::cmp::Ordering) {
        // Keep the guard local: until it runs, only the group's metadata may
        // be read and the scratch vector must retain exactly len values.
        struct SortBuffer<'a, T, A: Allocator> {
            hive: &'a mut Hive<T, A>,
            values: alloc::vec::Vec<T>,
        }

        impl<T, A: Allocator> Drop for SortBuffer<'_, T, A> {
            fn drop(&mut self) {
                // SAFETY: Slice sorting preserves all values even if comparison
                // panics. The exclusive borrow keeps the slot layout unchanged.
                unsafe {
                    self.hive
                        .transfer_sort_values::<true>(self.values.as_mut_ptr());
                    self.values.set_len(0);
                }
            }
        }

        let mut values = alloc::vec::Vec::with_capacity(self.len);
        // SAFETY: Allocate before moving anything. The transfer initializes
        // exactly len entries and no user code runs until the guard is ready.
        unsafe {
            self.transfer_sort_values::<false>(values.as_mut_ptr());
            values.set_len(self.len);
        }
        let mut buffer = SortBuffer { hive: self, values };
        buffer.values.sort_by(compare);
    }

    /// Moves values in iteration order without touching holes or unused slots.
    ///
    /// # Safety
    /// `buffer` must be disjoint storage for `self.len` values. Only the source
    /// (the buffer when restoring, the hive otherwise) may own those values.
    /// The caller must transfer ownership to the destination after the copy.
    unsafe fn transfer_sort_values<const RESTORE: bool>(&mut self, mut buffer: *mut T) {
        let transfer = |slot: *mut T, scratch: *mut T, count| {
            if RESTORE {
                core::ptr::copy_nonoverlapping(scratch, slot, count);
            } else {
                core::ptr::copy_nonoverlapping(slot, scratch, count);
            }
        };
        let mut current = self.head;
        while let Some(group) = current {
            let g = group.as_ref();
            let count = g.active_count as usize;
            let dense = g.free_list_head == Group::<T, A>::none_index();
            if dense && Group::<T, A>::SLOT_SIZE == core::mem::size_of::<T>() {
                transfer(Group::element_ptr(group, 0), buffer, count);
            } else {
                // Slots may be wider than T to accommodate free-list links.
                let mut index = 0;
                for offset in 0..count {
                    if !dense {
                        index += Group::skipfield_at(group, index) as usize;
                    }
                    transfer(
                        Group::element_ptr(group, index as u16),
                        buffer.add(offset),
                        1,
                    );
                    index += 1;
                }
            }
            buffer = buffer.add(count);
            current = g.next;
        }
    }
}

impl<T, A: Allocator + Clone> Hive<T, A> {
    /// Stably sorts the elements using a custom comparator.
    ///
    /// The same slots are occupied afterward, but a pointer to a slot may
    /// now identify a different value. Values may temporarily move to scratch
    /// storage. During sorting, access values only through the references
    /// passed to the comparator, which may differ from their slot addresses.
    /// Sorting takes O(n log n) time and O(n) additional space.
    ///
    /// # Panic safety
    ///
    /// If the comparator panics, the hive remains valid and destructible, but
    /// the order of elements is unspecified.
    ///
    /// # Examples
    ///
    /// ```
    /// use hive::Hive;
    ///
    /// let mut hive = Hive::new();
    /// hive.extend([3, 1, 2]);
    /// hive.sort_by(|a, b| a.cmp(b));
    /// let v: Vec<_> = hive.iter().copied().collect();
    /// assert_eq!(v, vec![1, 2, 3]);
    /// ```
    pub fn sort_by<F: FnMut(&T, &T) -> core::cmp::Ordering>(&mut self, mut compare: F) {
        let count = self.len;
        if count <= 1 || core::mem::size_of::<T>() == 0 {
            return;
        }
        // When a value fits in the space of an indirect entry, sorting it
        // directly avoids a pointer chase per comparison and a permutation.
        if core::mem::size_of::<T>() <= core::mem::size_of::<(*mut T, usize)>() {
            self.sort_small(compare);
            return;
        }

        let mut v: alloc::vec::Vec<(*mut T, usize)> = alloc::vec::Vec::with_capacity(count);
        let mut current = self.head;
        while let Some(group) = current {
            // SAFETY: Active groups remain allocated during sorting. The
            // dense range and the skipfield jumps visit only live slots.
            unsafe {
                let g = group.as_ref();
                if g.active_count == g.constructed {
                    let first = v.len();
                    v.extend((0..g.active_count).map(|index| {
                        (Group::element_ptr(group, index), first + usize::from(index))
                    }));
                } else {
                    let mut index = 0;
                    for _ in 0..g.active_count {
                        index += Group::skipfield_at(group, index) as usize;
                        v.push((Group::element_ptr(group, index as u16), v.len()));
                        index += 1;
                    }
                }
                current = g.next;
            }
        }

        v.sort_by(|a, b| unsafe { compare(&*a.0, &*b.0) });

        let Some(first_cycle) = v
            .iter()
            .enumerate()
            .position(|(index, entry)| index != entry.1)
        else {
            return;
        };
        // Allocate one aligned slot before moving any values. This keeps the
        // stack frame independent of T's size and avoids scratch for an identity
        // permutation.
        let mut temp = alloc::boxed::Box::<T>::new_uninit();
        let scratch = temp.as_mut_ptr();
        for index in first_cycle..v.len() {
            let (mut hole, mut source) = v[index];
            if source == index {
                continue;
            }
            v[index].1 = index;

            // SAFETY: The original ordinals form a permutation and the pointers
            // identify distinct live slots. Follow this cycle back to index,
            // marking each visited entry as fixed. The unchecked accesses stay
            // in bounds and avoid a panic path while a slot lacks a value.
            unsafe {
                core::ptr::copy_nonoverlapping(hole, scratch, 1);
                while source != index {
                    let entry = v.get_unchecked_mut(source);
                    core::ptr::copy_nonoverlapping(entry.0, hole, 1);
                    hole = entry.0;
                    core::mem::swap(&mut entry.1, &mut source);
                }
                core::ptr::copy_nonoverlapping(scratch, hole, 1);
            }
        }
    }
}

impl<T: Ord, A: Allocator + Clone> Hive<T, A> {
    /// Stably sorts the elements using the natural ordering of `T`.
    ///
    /// Slot addresses are preserved. See [`sort_by`](Hive::sort_by).
    pub fn sort(&mut self) {
        self.sort_by(|a, b| a.cmp(b))
    }
}

// ── Clone ──

impl<T: Clone, A: Allocator + Clone> Clone for Hive<T, A> {
    fn clone(&self) -> Self {
        let mut new = Self::new_in(self.allocator.clone());
        new.min_block_capacity = self.min_block_capacity;
        new.max_block_capacity = self.max_block_capacity;
        new.extend(self.iter().cloned());
        new
    }
}

// ── Collect / Extend ──

impl<T> FromIterator<T> for Hive<T, Global> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let mut hive = Self::new();
        hive.extend(iter);
        hive
    }
}

impl<T, A: Allocator + Clone> Extend<T> for Hive<T, A> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, iter: I) {
        let iter = iter.into_iter();
        let (lower, _) = iter.size_hint();
        self.reserve(lower);
        self.insert_many(iter);
    }
}

impl<'a, T: Copy + 'a, A: Allocator + Clone> Extend<&'a T> for Hive<T, A> {
    fn extend<I: IntoIterator<Item = &'a T>>(&mut self, iter: I) {
        self.extend(iter.into_iter().copied());
    }
}

// ── Drop ──

impl<T, A: Allocator> Drop for Hive<T, A> {
    fn drop(&mut self) {
        // SAFETY: begin and len describe the entire live range. This hive
        // owns both group lists and keeps its allocator alive through cleanup.
        unsafe {
            drop_elements_and_groups(
                self.begin,
                Cursor::null(),
                self.len,
                self.head,
                self.reserved_groups,
            )
        }
    }
}

// ── Debug ──

impl<T: core::fmt::Debug, A: Allocator> core::fmt::Debug for Hive<T, A> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "std")]
    #[test]
    fn lookup_misses_check_each_group_once_and_skip_null() {
        use crate::group::ADDRESS_CHECKS;
        let mut hive = Hive::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
        hive.extend(0..12);
        let middle = unsafe { hive.head.unwrap().as_ref().next };
        let foreign = 42;
        for hint in [None, hive.head, middle, hive.tail] {
            hive.lookup_hint.set(hint);
            ADDRESS_CHECKS.set(0);
            assert!(hive.get_raw(&foreign).is_none());
            assert_eq!(ADDRESS_CHECKS.get(), 3);
            ADDRESS_CHECKS.set(0);
            assert!(hive.get_raw(core::ptr::null()).is_none());
            assert_eq!(ADDRESS_CHECKS.get(), 0);
        }
    }

    #[test]
    fn retiring_the_hinted_group_preserves_unrelated_hints_and_falls_back_at_tail() {
        let limits = BlockCapacityLimits::new(4, 4);
        let mut hive = Hive::<u32>::try_new(limits).unwrap();
        hive.extend(0..16);
        let head = hive.head.unwrap();
        let tail = hive.tail.unwrap();
        hive.lookup_hint.set(Some(tail));
        // SAFETY: u32 needs no drop glue. Each live slot is erased once.
        unsafe {
            for index in 0..4 {
                hive.finish_erase(head, index);
            }
            assert_eq!(hive.lookup_hint.get(), Some(tail));

            let middle = (*tail.as_ptr()).prev.unwrap();
            hive.lookup_hint.set(Some(middle));
            for index in 0..4 {
                hive.finish_erase(middle, index);
            }
            assert_eq!(hive.lookup_hint.get(), Some(tail));

            for index in 0..4 {
                hive.finish_erase(tail, index);
            }
            let last = hive.head.unwrap();
            assert_eq!(hive.lookup_hint.get(), Some(last));
            for index in 0..4 {
                hive.finish_erase(last, index);
            }
        }
        assert_eq!(hive.lookup_hint.get(), None);
        assert!(hive.is_empty());
    }

    #[cfg(feature = "std")]
    #[test]
    fn lookup_alternates_around_hint_and_finishes_either_side() {
        use crate::group::ADDRESS_CHECKS;
        let mut hive = Hive::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
        let slots: alloc::vec::Vec<_> = (0usize..24).map(|i| hive.insert_raw(i)).collect();
        let foreign = 42usize;
        for (start, order) in [(2, [2, 3, 1, 4, 0, 5]), (4, [4, 5, 3, 2, 1, 0])] {
            assert!(hive.get_raw(slots[start * 4]).is_some());
            let hint = hive.lookup_hint.get();
            ADDRESS_CHECKS.set(0);
            assert!(hive.get_raw(&foreign).is_none());
            assert_eq!(ADDRESS_CHECKS.get(), order.len());
            assert_eq!(hive.lookup_hint.get(), hint);

            for (distance, target) in order.into_iter().enumerate() {
                assert!(hive.get_raw(slots[start * 4]).is_some());
                ADDRESS_CHECKS.set(0);
                assert_eq!(hive.get_raw(slots[target * 4]), Some(&(target * 4)));
                assert_eq!(ADDRESS_CHECKS.get(), distance + 1);
            }
        }
    }

    #[test]
    fn reversed_batches_keep_the_predecessor_hint() {
        let mut hive = Hive::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
        let slots: alloc::vec::Vec<_> = (0..32).map(|i| hive.insert_raw(i)).collect();
        for batch in slots.chunks(8) {
            for half in batch.rchunks(4) {
                for &slot in half.iter().rev() {
                    // SAFETY: Each inserted slot is erased exactly once.
                    unsafe { hive.erase_raw(slot) };
                }
                // Retiring the second group points back to the first.
                // Retiring the first falls back to the new head.
                assert_eq!(hive.lookup_hint.get(), hive.head);
            }
        }
        assert!(hive.is_empty());
    }

    #[test]
    fn retain_advances_hint_when_it_empties_a_middle_group() {
        for singleton in [false, true] {
            let mut hive = Hive::<u8>::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
            hive.extend(0..12);
            if singleton {
                // Leave only slot zero. Scalar erasure would prefer the previous
                // group here, but filtering always advances toward the tail.
                hive.retain(|x| !(5..8).contains(x));
            }
            let tail = hive.tail.unwrap();
            // SAFETY: The third group is live and still follows the second.
            hive.lookup_hint.set(unsafe { tail.as_ref().prev });
            hive.retain(|x| !(4..8).contains(x));
            assert_eq!(hive.lookup_hint.get(), Some(tail));
            assert!(hive.iter().copied().eq([0, 1, 2, 3, 8, 9, 10, 11]));
        }
    }

    #[test]
    fn unique_advances_hint_past_a_group_of_duplicates() {
        let mut hive = Hive::<u32>::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
        hive.extend([0, 1, 2, 3, 3, 3, 3, 3, 4, 5]);
        hive.lookup_hint
            .set(unsafe { hive.head.unwrap().as_ref().next });
        assert_eq!(hive.unique(), 4);
        assert_eq!(hive.lookup_hint.get(), hive.tail);
        assert!(hive.iter().copied().eq(0..6));
    }
}

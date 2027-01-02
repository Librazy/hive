//! Iterator types for [`Hive`](crate::Hive).
//!
//! This module provides three iterator types:
//!
//! | Iterator | Produces | Obtained via |
//! |---|---|---|
//! | [`Iter`] | `&T` | [`Hive::iter`], `for x in &hive` |
//! | [`IterMut`] | `&mut T` | [`Hive::iter_mut`], `for x in &mut hive` |
//! | [`IntoIter`] | `T` | `for x in hive` (consuming) |
//!
//! All three are double-ended, exact-size, and fused.

use crate::allocator::Allocator;
use crate::group::Group;
use crate::skipfield::Cursor;
use core::iter::FusedIterator;
use core::marker::PhantomData;
use core::mem::needs_drop;
use core::ops::ControlFlow;
#[cfg(all(hive_optimized_traversal, not(doc)))]
use core::ops::Try;
use core::ptr::NonNull;

// Both cursors point to live slots while remaining is nonzero. Each step
// consumes one slot before yielding, so even mixed-end mutable iteration
// and owning reads use each allocation-derived pointer at most once.
macro_rules! iter_next {
    ($self:expr, $front:ident, $as_type:expr) => {{
        if $self.remaining == 0 {
            return None;
        }
        $self.remaining -= 1;
        let result = $as_type;
        if $self.remaining > 0 {
            $self.$front = unsafe { $self.$front.advance_forward() };
        }
        Some(result)
    }};
}

macro_rules! iter_next_back {
    ($self:expr, $back:ident, $as_type:expr) => {{
        if $self.remaining == 0 {
            return None;
        }
        $self.remaining -= 1;
        let result = $as_type;
        if $self.remaining > 0 {
            $self.$back = unsafe { $self.$back.advance_backward() };
        }
        Some(result)
    }};
}

macro_rules! impl_nth {
    ($nth:ident, $next:ident, $cursor:ident, $back:literal) => {
        #[inline]
        fn $nth(&mut self, n: usize) -> Option<Self::Item> {
            if needs_drop::<Self::Item>() {
                // IntoIter must drop skipped values in order. Advance before
                // each drop so a panic leaves a resumable iterator.
                for _ in 0..n {
                    self.$next()?;
                }
            } else {
                // SAFETY: The cursor bounds this iterator's remaining range.
                // References and owned values without drop glue can be skipped.
                unsafe { self.$cursor.skip::<$back>(&mut self.remaining, n) };
            }
            self.$next()
        }
    };
}

// Keep the scan position local to a block. Commit it even if the callback
// panics, so a consuming iterator still drops exactly its unvisited elements.
struct BlockProgress<'a, T, A: Allocator> {
    front: &'a mut Cursor<T, A>,
    remaining: &'a mut usize,
    last_index: usize,
    visited: usize,
}

impl<T, A: Allocator> BlockProgress<'_, T, A> {
    #[inline]
    fn record(&mut self, index: usize) {
        self.last_index = index;
        self.visited += 1;
    }
}

impl<T, A: Allocator> Drop for BlockProgress<'_, T, A> {
    fn drop(&mut self) {
        *self.remaining -= self.visited;
        if *self.remaining != 0 && self.visited != 0 {
            unsafe {
                let last = Cursor::at(self.front.group.unwrap(), self.last_index);
                *self.front = last.advance_forward();
            }
        }
    }
}

/// Visits the live slots between the iterator's inclusive front and back.
///
/// The cursors and remaining count must describe a valid iterator range.
/// The callback gets each slot once and must preserve the block metadata.
/// With tracking disabled the caller must discard the iterator without
/// accessing the remaining slots, even on unwind.
#[inline]
unsafe fn fold_blocks<T, A: Allocator, B, E>(
    front: &mut Cursor<T, A>,
    back: Cursor<T, A>,
    remaining: &mut usize,
    track: bool,
    mut acc: B,
    mut visit: impl FnMut(B, *mut T) -> ControlFlow<E, B>,
) -> ControlFlow<E, B> {
    while *remaining != 0 {
        let block = front.group.unwrap();
        let group = block.as_ref();
        let start = front.index;
        let end = if front.group == back.group {
            back.index + 1
        } else {
            group.constructed as usize
        };
        // A dense run has a constant stride, including for padded and
        // zero-sized values. Keep the by-value loop free of cursor updates.
        if !track && group.active_count == group.constructed {
            let base = front.element.cast_mut().cast::<u8>();
            for offset in 0..end - start {
                acc = visit(acc, base.add(offset * Group::<T, A>::SLOT_SIZE).cast())?;
            }
            *remaining -= end - start;
            if *remaining != 0 {
                let next = group.next.unwrap();
                *front = Cursor::at(next, Group::skipfield_at(next, 0) as usize);
            }
            continue;
        }

        let mut progress = BlockProgress {
            front,
            remaining,
            last_index: start,
            visited: 0,
        };
        let mut visit_slot = |acc, index: usize| {
            progress.record(index);
            visit(acc, Group::element_ptr(block, index as u16))
        };

        if group.free_list_head == Group::<T, A>::none_index() {
            for index in start..end {
                acc = visit_slot(acc, index)?;
            }
        } else {
            let mut index = start;
            // With more than one in eight slots missing, the extra work on
            // mixed words can cost more than following the skipfield directly.
            if group.constructed - group.active_count <= group.constructed / 8 {
                let entry_size = Group::<T, A>::index_size();
                let entries_per_word = core::mem::size_of::<u64>() / entry_size;
                let entry_bits = entry_size as u32 * u8::BITS;
                let low_bits = if entry_size == 1 {
                    0x7f7f_7f7f_7f7f_7f7f
                } else {
                    0x7fff_7fff_7fff_7fff
                };
                let high_bits = !low_bits;

                while index + entries_per_word <= end {
                    // The word is within the initialized skipfield. Little-endian
                    // order puts lower slot indices in the low bits. The byte
                    // order within a u16 entry does not affect whether it is zero.
                    let word = u64::from_le(
                        Group::skipfield_ptr(block)
                            .add(index * entry_size)
                            .cast::<u64>()
                            .read_unaligned(),
                    );
                    if word == 0 {
                        let word_end = index + entries_per_word;
                        for slot in index..word_end {
                            acc = visit_slot(acc, slot)?;
                        }
                        index = word_end;
                    } else {
                        // Adding the low bits sets each nonzero entry's high bit
                        // unless it was already set. Masking prevents inter-entry carry.
                        let mut live = !(((word & low_bits) + low_bits) | word) & high_bits;
                        // This word starts on a live slot, so there is at least one set bit.
                        let last_live = (u64::BITS - 1 - live.leading_zeros()) / entry_bits;
                        while live != 0 {
                            let offset = live.trailing_zeros() / entry_bits;
                            acc = visit_slot(acc, index + offset as usize)?;
                            live &= live - 1;
                        }
                        index += last_live as usize + 1;
                    }

                    // Just past a live slot is another live slot, the start of
                    // an erased run, or the block sentinel. Jump over any run,
                    // including one that extends beyond the loaded word.
                    index += Group::skipfield_at(block, index) as usize;
                }
            }

            while index < end {
                acc = visit_slot(acc, index)?;
                index += 1;
                // The skipfield has a sentinel at the block's capacity.
                index += Group::skipfield_at(block, index) as usize;
            }
        }
    }
    ControlFlow::Continue(acc)
}

macro_rules! impl_traversal {
    (|$slot:ident| $item:expr) => {
        #[inline]
        fn fold<B, F>(mut self, init: B, mut f: F) -> B
        where
            F: FnMut(B, Self::Item) -> B,
        {
            // SAFETY: The iterator owns access to the remaining slots. Only
            // an owning iterator with drop glue needs its position on unwind.
            let result = unsafe {
                fold_blocks(
                    &mut self.front,
                    self.back,
                    &mut self.remaining,
                    needs_drop::<Self::Item>(),
                    init,
                    |acc, $slot| {
                        ControlFlow::<core::convert::Infallible, _>::Continue(f(acc, $item))
                    },
                )
            };
            match result {
                ControlFlow::Continue(acc) => acc,
                ControlFlow::Break(never) => match never {},
            }
        }

        #[cfg(all(hive_optimized_traversal, not(doc)))]
        #[inline]
        fn try_fold<B, F, R>(&mut self, init: B, mut f: F) -> R
        where
            F: FnMut(B, Self::Item) -> R,
            R: Try<Output = B>,
        {
            // SAFETY: Record each slot before invoking user code so the
            // iterator can resume after a short circuit or panic.
            let result = unsafe {
                fold_blocks(
                    &mut self.front,
                    self.back,
                    &mut self.remaining,
                    true,
                    init,
                    |acc, $slot| f(acc, $item).branch(),
                )
            };
            match result {
                ControlFlow::Continue(acc) => R::from_output(acc),
                ControlFlow::Break(residual) => R::from_residual(residual),
            }
        }
    };
}

/// A shared iterator over the elements of a [`Hive`](crate::Hive).
///
/// Yields `&T` in block and slot order, skipping vacant slots when traversing
/// forward. See [`Hive::iter`](crate::Hive::iter) for how slot reuse affects
/// iteration order. The iterator has a fixed remaining length and must not be
/// used after externally erasing elements through raw-pointer APIs.
///
/// This iterator is double-ended, exact-size, and fused.
pub struct Iter<'a, T: 'a, A: Allocator + 'a> {
    front: Cursor<T, A>,
    back: Cursor<T, A>,
    remaining: usize,
    _marker: PhantomData<&'a T>,
}

impl<'a, T, A: Allocator> Iter<'a, T, A> {
    pub(crate) unsafe fn new(begin: Cursor<T, A>, end: Cursor<T, A>, len: usize) -> Self {
        let back = if len == 0 {
            end
        } else {
            end.advance_backward()
        };
        Self {
            front: begin,
            back,
            remaining: len,
            _marker: PhantomData,
        }
    }
}

impl<'a, T, A: Allocator> Iterator for Iter<'a, T, A> {
    type Item = &'a T;
    impl_nth!(nth, next, front, false);
    fn next(&mut self) -> Option<&'a T> {
        iter_next!(self, front, unsafe { &*self.front.element })
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
    fn count(self) -> usize {
        self.remaining
    }

    impl_traversal!(|slot| &*slot);
}

impl<'a, T, A: Allocator> DoubleEndedIterator for Iter<'a, T, A> {
    impl_nth!(nth_back, next_back, back, true);
    fn next_back(&mut self) -> Option<&'a T> {
        iter_next_back!(self, back, unsafe { &*self.back.element })
    }
}

impl<'a, T, A: Allocator> ExactSizeIterator for Iter<'a, T, A> {}
impl<'a, T, A: Allocator> FusedIterator for Iter<'a, T, A> {}

/// A mutable iterator over the elements of a [`Hive`](crate::Hive).
///
/// Yields `&mut T` in the same order as [`Iter`]. Each element is yielded at
/// most once.
///
/// This iterator is double-ended, exact-size, and fused.
pub struct IterMut<'a, T: 'a, A: Allocator + 'a> {
    front: Cursor<T, A>,
    back: Cursor<T, A>,
    remaining: usize,
    _marker: PhantomData<&'a mut T>,
}

impl<'a, T, A: Allocator> IterMut<'a, T, A> {
    pub(crate) unsafe fn new(begin: Cursor<T, A>, end: Cursor<T, A>, len: usize) -> Self {
        let back = if len == 0 {
            end
        } else {
            end.advance_backward()
        };
        Self {
            front: begin,
            back,
            remaining: len,
            _marker: PhantomData,
        }
    }
}

impl<'a, T, A: Allocator> Iterator for IterMut<'a, T, A> {
    type Item = &'a mut T;
    impl_nth!(nth, next, front, false);
    fn next(&mut self) -> Option<&'a mut T> {
        iter_next!(self, front, unsafe { &mut *self.front.element.cast_mut() })
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
    fn count(self) -> usize {
        self.remaining
    }

    impl_traversal!(|slot| &mut *slot);
}

impl<'a, T, A: Allocator> DoubleEndedIterator for IterMut<'a, T, A> {
    impl_nth!(nth_back, next_back, back, true);
    fn next_back(&mut self) -> Option<&'a mut T> {
        iter_next_back!(self, back, unsafe { &mut *self.back.element.cast_mut() })
    }
}

impl<'a, T, A: Allocator> ExactSizeIterator for IterMut<'a, T, A> {}
impl<'a, T, A: Allocator> FusedIterator for IterMut<'a, T, A> {}

/// A consuming iterator over the elements of a [`Hive`](crate::Hive).
///
/// Yields `T` by value in the same order as [`Iter`], consuming the hive.
/// Dropping the iterator drops the remaining elements and frees all group
/// allocations.
///
/// This iterator is double-ended, exact-size, and fused.
pub struct IntoIter<T, A: Allocator> {
    front: Cursor<T, A>,
    back: Cursor<T, A>,
    remaining: usize,
    head: Option<NonNull<Group<T, A>>>,
    reserved_groups: Option<NonNull<Group<T, A>>>,
    _allocator: A,
    _marker: PhantomData<T>,
}

impl<T, A: Allocator> IntoIter<T, A> {
    pub(crate) unsafe fn new(
        begin: Cursor<T, A>,
        end: Cursor<T, A>,
        len: usize,
        head: Option<NonNull<Group<T, A>>>,
        reserved_groups: Option<NonNull<Group<T, A>>>,
        allocator: A,
    ) -> Self {
        let back = if len == 0 {
            end
        } else {
            end.advance_backward()
        };
        Self {
            front: begin,
            back,
            remaining: len,
            head,
            reserved_groups,
            _allocator: allocator,
            _marker: PhantomData,
        }
    }
}

impl<T, A: Allocator> Iterator for IntoIter<T, A> {
    type Item = T;
    impl_nth!(nth, next, front, false);
    fn next(&mut self) -> Option<T> {
        iter_next!(self, front, unsafe { self.front.element.read() })
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
    fn count(self) -> usize {
        self.remaining
    }

    impl_traversal!(|slot| slot.read());
}

impl<T, A: Allocator> DoubleEndedIterator for IntoIter<T, A> {
    impl_nth!(nth_back, next_back, back, true);
    fn next_back(&mut self) -> Option<T> {
        iter_next_back!(self, back, unsafe { self.back.element.read() })
    }
}

impl<T, A: Allocator> ExactSizeIterator for IntoIter<T, A> {}
impl<T, A: Allocator> FusedIterator for IntoIter<T, A> {}

impl<T, A: Allocator> Drop for IntoIter<T, A> {
    fn drop(&mut self) {
        // SAFETY: front, back and remaining describe the live range, even after
        // consuming values from both ends. This iterator owns both lists.
        unsafe {
            drop_elements_and_groups(
                self.front,
                self.back,
                self.remaining,
                self.head,
                self.reserved_groups,
            )
        }
    }
}

struct DropGuard<T, A: Allocator> {
    front: Cursor<T, A>,
    back: Cursor<T, A>,
    remaining: usize,
    head: Option<NonNull<Group<T, A>>>,
    reserved: Option<NonNull<Group<T, A>>>,
}

impl<T, A: Allocator> DropGuard<T, A> {
    fn drop_remaining(&mut self) {
        while self.remaining != 0 {
            let block = self.front.group.unwrap();
            let start = self.front.index;
            // SAFETY: The guard owns the blocks. The first slot is live and
            // the bound excludes slots consumed from the back of IntoIter.
            unsafe {
                let group = block.as_ref();
                let end = if self.back.group == Some(block) {
                    self.back.index + 1
                } else {
                    group.constructed as usize
                };
                let mut progress = BlockProgress {
                    front: &mut self.front,
                    remaining: &mut self.remaining,
                    last_index: start,
                    visited: 0,
                };
                // Record the slot before dropping it so the guard can resume
                // at the next live slot during unwinding.
                if group.active_count == group.constructed {
                    let base = progress.front.element.cast_mut().cast::<u8>();
                    for index in start..end {
                        progress.record(index);
                        base.add((index - start) * Group::<T, A>::SLOT_SIZE)
                            .cast::<T>()
                            .drop_in_place();
                    }
                } else {
                    let mut index = start;
                    while index < end {
                        progress.record(index);
                        Group::element_ptr(block, index as u16).drop_in_place();
                        index += 1;
                        index += Group::skipfield_at(block, index) as usize;
                    }
                }
            }
        }
    }

    fn release_groups(&mut self) {
        for current in [&mut self.head, &mut self.reserved] {
            while let Some(group) = *current {
                // SAFETY: Both lists are exclusively owned. Advance before
                // dropping the allocator so cleanup can resume on unwind.
                unsafe {
                    *current = group.as_ref().next;
                    Group::deallocate_group(group);
                }
            }
        }
    }
}

impl<T, A: Allocator> Drop for DropGuard<T, A> {
    fn drop(&mut self) {
        // Normally exhausted by the caller. If a destructor panicked, finish
        // the remaining suffix while both group lists are still allocated.
        self.drop_remaining();
        self.release_groups();
    }
}

/// Drops the owned live range and releases both group lists.
///
/// # Safety
/// The caller must exclusively own the disjoint group lists and keep the
/// allocator alive through cleanup. If remaining is nonzero, front and the
/// next remaining - 1 live slots must contain initialized, owned values.
/// Back must point to the last owned slot, or be null when the range extends
/// to the end of the active group list.
/// Neither the values nor the groups may be accessed again after this call,
/// including on unwind.
pub(crate) unsafe fn drop_elements_and_groups<T, A: Allocator>(
    front: Cursor<T, A>,
    back: Cursor<T, A>,
    remaining: usize,
    head: Option<NonNull<Group<T, A>>>,
    reserved: Option<NonNull<Group<T, A>>>,
) {
    let mut guard = DropGuard {
        front,
        back,
        remaining: if needs_drop::<T>() { remaining } else { 0 },
        head,
        reserved,
    };
    guard.drop_remaining();
    guard.release_groups();
}

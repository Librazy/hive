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
#[cfg(hive_optimized_traversal)]
use core::ops::Try;
use core::ptr::NonNull;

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

// Keep the scan position local to a block. Commit it even if the callback
// panics, so a consuming iterator still drops exactly its unvisited elements.
#[cfg(hive_optimized_traversal)]
struct BlockProgress<'a, T, A: Allocator> {
    front: &'a mut Cursor<T, A>,
    remaining: &'a mut usize,
    last_index: usize,
    visited: usize,
}

#[cfg(hive_optimized_traversal)]
impl<T, A: Allocator> Drop for BlockProgress<'_, T, A> {
    fn drop(&mut self) {
        *self.remaining -= self.visited;
        if *self.remaining != 0 && self.visited != 0 {
            unsafe {
                let group = self.front.group.unwrap().as_ref();
                let last = Cursor {
                    group: self.front.group,
                    element: group.element_ptr(self.last_index as u16).cast(),
                    skipfield: group.skipfield_ptr_at(self.last_index),
                    _marker: PhantomData,
                };
                *self.front = last.advance_forward();
            }
        }
    }
}

/// Visits the live slots between the iterator's inclusive front and back.
///
/// The cursors and remaining count must describe a valid iterator range.
/// The callback gets each slot once and must preserve the block metadata.
#[cfg(hive_optimized_traversal)]
#[inline]
unsafe fn try_visit<T, A: Allocator, R: Try<Output = ()>>(
    front: &mut Cursor<T, A>,
    back: Cursor<T, A>,
    remaining: &mut usize,
    mut visit: impl FnMut(*mut T) -> R,
) -> R {
    while *remaining != 0 {
        let group = front.group.unwrap().as_ref();
        let start = group.index_from_element_ptr(front.element) as usize;
        let end = if front.group == back.group {
            group.index_from_element_ptr(back.element) as usize + 1
        } else {
            group.capacity as usize
        };
        let mut progress = BlockProgress {
            front,
            remaining,
            last_index: start,
            visited: 0,
        };

        if group.free_list_head == Group::<T, A>::none_index() {
            for index in start..end {
                progress.last_index = index;
                progress.visited += 1;
                visit(group.element_ptr_mut(index as u16))?;
            }
        } else {
            let mut index = start;
            while index < end {
                progress.last_index = index;
                progress.visited += 1;
                visit(group.element_ptr_mut(index as u16))?;
                index += 1;
                // The skipfield has a sentinel at the block's capacity.
                index += group.skipfield_at(index) as usize;
            }
        }
    }
    R::from_output(())
}

#[cfg(hive_optimized_traversal)]
macro_rules! impl_traversal {
    (|$slot:ident| $item:expr) => {
        #[inline]
        fn for_each<F: FnMut(Self::Item)>(mut self, mut f: F) {
            let _: Option<()> = self.try_for_each(|item| {
                f(item);
                Some(())
            });
        }

        #[inline]
        fn try_for_each<F, R>(&mut self, mut f: F) -> R
        where
            F: FnMut(Self::Item) -> R,
            R: Try<Output = ()>,
        {
            // The iterator owns access to this range and the scan records
            // each slot as consumed before passing it to the callback.
            unsafe {
                try_visit(&mut self.front, self.back, &mut self.remaining, |$slot| {
                    f($item)
                })
            }
        }
    };
}

/// A shared iterator over the elements of a [`Hive`](crate::Hive).
///
/// Yields `&T` in insertion order (left-to-right across blocks). The iterator
/// has a fixed remaining length and must not be used after externally erasing
/// elements through raw-pointer APIs.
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
    fn next(&mut self) -> Option<&'a T> {
        iter_next!(self, front, unsafe {
            let g = self.front.group.unwrap().as_ref();
            let idx = g.index_from_element_ptr(self.front.element);
            &*(g.element_ptr(idx))
        })
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
    fn count(self) -> usize {
        self.remaining
    }

    #[cfg(hive_optimized_traversal)]
    impl_traversal!(|slot| &*slot);
}

impl<'a, T, A: Allocator> DoubleEndedIterator for Iter<'a, T, A> {
    fn next_back(&mut self) -> Option<&'a T> {
        iter_next_back!(self, back, unsafe {
            let g = self.back.group.unwrap().as_ref();
            let idx = g.index_from_element_ptr(self.back.element);
            &*(g.element_ptr(idx))
        })
    }
}

impl<'a, T, A: Allocator> ExactSizeIterator for Iter<'a, T, A> {}
impl<'a, T, A: Allocator> FusedIterator for Iter<'a, T, A> {}

/// A mutable iterator over the elements of a [`Hive`](crate::Hive).
///
/// Yields `&mut T` in insertion order. Because each element is yielded at most
/// once, mutable iteration is sound even in the presence of erased-slot reuse.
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
    fn next(&mut self) -> Option<&'a mut T> {
        iter_next!(self, front, unsafe {
            let g = self.front.group.unwrap().as_mut();
            let idx = g.index_from_element_ptr(self.front.element);
            &mut *(g.element_ptr_mut(idx))
        })
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
    fn count(self) -> usize {
        self.remaining
    }

    #[cfg(hive_optimized_traversal)]
    impl_traversal!(|slot| &mut *slot);
}

impl<'a, T, A: Allocator> DoubleEndedIterator for IterMut<'a, T, A> {
    fn next_back(&mut self) -> Option<&'a mut T> {
        iter_next_back!(self, back, unsafe {
            let g = self.back.group.unwrap().as_mut();
            let idx = g.index_from_element_ptr(self.back.element);
            &mut *(g.element_ptr_mut(idx))
        })
    }
}

impl<'a, T, A: Allocator> ExactSizeIterator for IterMut<'a, T, A> {}
impl<'a, T, A: Allocator> FusedIterator for IterMut<'a, T, A> {}

/// A consuming iterator over the elements of a [`Hive`](crate::Hive).
///
/// Yields `T` by value in insertion order, consuming the hive. Elements that
/// have not been exhausted when the iterator is dropped are still dropped
/// normally, and all group allocations are freed.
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
    fn next(&mut self) -> Option<T> {
        iter_next!(self, front, unsafe {
            let g = self.front.group.unwrap().as_mut();
            let idx = g.index_from_element_ptr(self.front.element);
            g.element_ptr(idx).read()
        })
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
    fn count(self) -> usize {
        self.remaining
    }

    #[cfg(hive_optimized_traversal)]
    impl_traversal!(|slot| slot.read());
}

impl<T, A: Allocator> DoubleEndedIterator for IntoIter<T, A> {
    fn next_back(&mut self) -> Option<T> {
        iter_next_back!(self, back, unsafe {
            let g = self.back.group.unwrap().as_mut();
            let idx = g.index_from_element_ptr(self.back.element);
            g.element_ptr(idx).read()
        })
    }
}

impl<T, A: Allocator> ExactSizeIterator for IntoIter<T, A> {}
impl<T, A: Allocator> FusedIterator for IntoIter<T, A> {}

impl<T, A: Allocator> Drop for IntoIter<T, A> {
    fn drop(&mut self) {
        while self.next().is_some() {}

        let mut g = self.head;
        while let Some(group) = g {
            unsafe {
                let next = group.as_ref().next;
                Group::deallocate_group(group);
                g = next;
            }
        }

        let mut g = self.reserved_groups;
        while let Some(group) = g {
            unsafe {
                let next = group.as_ref().next;
                Group::deallocate_group(group);
                g = next;
            }
        }
    }
}

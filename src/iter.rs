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
        if needs_drop::<T>() {
            while self.next().is_some() {}
        }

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

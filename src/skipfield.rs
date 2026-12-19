//! Jump-counting skipfield pattern and cursor types.

use crate::allocator::Allocator;
use crate::group::Group;
use core::ptr::NonNull;

pub(crate) struct Cursor<T, A: Allocator> {
    pub group: Option<NonNull<Group<T, A>>>,
    // Always derived from the group's allocation, never a caller's pointer.
    // Only live cursors may yield a reference or transfer ownership.
    pub element: *const T,
    pub index: usize,
}

// Manual Clone+Copy impl without bounds on T/A
impl<T, A: Allocator> Clone for Cursor<T, A> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T, A: Allocator> Copy for Cursor<T, A> {}

impl<T, A: Allocator> Cursor<T, A> {
    pub fn null() -> Self {
        Self {
            group: None,
            element: core::ptr::null(),
            index: 0,
        }
    }

    /// The group must be allocated and the index at or before its logical end.
    #[inline]
    pub unsafe fn at(group: NonNull<Group<T, A>>, index: usize) -> Self {
        let g = group.as_ref();
        debug_assert!(index <= g.constructed as usize);
        Self {
            group: Some(group),
            element: g.element_ptr(index as u16),
            index,
        }
    }

    /// The cursor must be live and have a live successor.
    #[inline]
    pub unsafe fn advance_forward(&self) -> Self {
        let group = self.group.expect("null cursor");
        let g = group.as_ref();
        let next = self.index + 1;
        // At capacity this reads the sentinel. A run ending the group
        // also lands exactly at the constructed boundary.
        let index = next + g.skipfield_at(next) as usize;
        if index < g.constructed as usize {
            Self::at(group, index)
        } else {
            let next = g.next.expect("advanced past end");
            Self::at(next, next.as_ref().skipfield_at(0) as usize)
        }
    }

    /// The cursor must be live or the end cursor and have a live predecessor.
    #[inline]
    pub unsafe fn advance_backward(&self) -> Self {
        let group = self.group.expect("null cursor");
        let g = group.as_ref();
        if let Some(i) = self.index.checked_sub(1) {
            if let Some(index) = i.checked_sub(g.skipfield_at(i) as usize) {
                return Self::at(group, index);
            }
        }
        let prev = g.prev.expect("retreated past begin");
        let pg = prev.as_ref();
        // Every preceding group has a live slot. An erased suffix stores
        // its full length at the last entry, so one jump is sufficient.
        let last = pg.constructed as usize - 1;
        Self::at(prev, last - pg.skipfield_at(last) as usize)
    }
}

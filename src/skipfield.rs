//! Jump-counting skipfield pattern and cursor types.

use crate::allocator::Allocator;
use crate::group::Group;
use core::ops::ControlFlow;
use core::ptr::NonNull;

/// Visits live indices in slot order, stopping on `Break`.
/// Use word scanning for lightly fragmented groups.
///
/// # Safety
///
/// The starting index must be a live slot or equal to `end`, and `end` must not exceed
/// the constructed boundary. The visitor must leave the group's skipfield and
/// metadata intact for the duration of the scan.
#[inline]
pub(crate) unsafe fn fold_skipfield<T, A: Allocator, B, E>(
    group: &Group<T, A>,
    mut index: usize,
    end: usize,
    scan_words: bool,
    mut acc: B,
    mut visit_slot: impl FnMut(B, usize) -> ControlFlow<E, B>,
) -> ControlFlow<E, B> {
    if scan_words {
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
                group
                    .skipfield_ptr()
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
            index += group.skipfield_at(index) as usize;
        }
    }

    while index < end {
        acc = visit_slot(acc, index)?;
        index += 1;
        // The skipfield has a sentinel at the block's capacity.
        index += group.skipfield_at(index) as usize;
    }
    ControlFlow::Continue(acc)
}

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

    /// Skip `n` items from one end of an iterator without reading their values.
    ///
    /// # Safety
    /// The cursor and remaining count must describe a valid iterator range in
    /// the requested direction. Skipped values must not require destruction.
    #[inline]
    pub(crate) unsafe fn skip<const BACK: bool>(&mut self, remaining: &mut usize, n: usize) {
        if n >= *remaining {
            *remaining = 0;
        } else if n != 0 {
            // A single step needs no block counting or edge checks.
            *self = if n == 1 {
                if BACK {
                    self.advance_backward()
                } else {
                    self.advance_forward()
                }
            } else {
                self.jump::<BACK>(n)
            };
            *remaining -= n;
        }
    }

    // The caller has established that the destination is live. In particular
    // a forward jump cannot reach the unconstructed suffix of a partial tail.
    unsafe fn jump<const BACK: bool>(&self, mut n: usize) -> Self {
        let mut group = self.group.unwrap();
        let first = group.as_ref();
        let mut index = self.index;

        // The initial block may already be partially consumed at either end.
        // Its entire live count applies only when starting at the near edge.
        let skip_first = n >= first.active_count as usize
            && if BACK {
                index + 1 + first.skipfield_at(index + 1) as usize == first.constructed as usize
            } else {
                index == first.skipfield_at(0) as usize
            };
        if skip_first {
            n -= first.active_count as usize;
        } else {
            match jump_within::<T, A, BACK>(first, index, n) {
                Ok(i) => return Self::at(group, i),
                Err(rest) => n = rest,
            }
        }

        loop {
            let g = group.as_ref();
            group = if BACK { g.prev } else { g.next }.unwrap();
            let g = group.as_ref();
            let count = g.active_count as usize;
            if n < count {
                // Crossing backwards always enters a non-tail group.
                index = if BACK {
                    let last = g.constructed as usize - 1;
                    last - g.skipfield_at(last) as usize
                } else {
                    g.skipfield_at(0) as usize
                };
                let target = jump_within::<T, A, BACK>(g, index, n).unwrap();
                return Self::at(group, target);
            }
            n -= count;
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

// Return the destination index, or the number still to skip in the next block.
unsafe fn jump_within<T, A: Allocator, const BACK: bool>(
    g: &Group<T, A>,
    mut index: usize,
    mut n: usize,
) -> Result<usize, usize> {
    if g.free_list_head == Group::<T, A>::none_index() {
        let available = if BACK {
            index + 1
        } else {
            g.active_count as usize - index
        };
        if n >= available {
            return Err(n - available);
        }
        return Ok(if BACK { index - n } else { index + n });
    }
    while n != 0 {
        n -= 1;
        if BACK {
            let prev = index.checked_sub(1).ok_or(n)?;
            index = prev.checked_sub(g.skipfield_at(prev) as usize).ok_or(n)?;
        } else {
            index += 1;
            index += g.skipfield_at(index) as usize;
            if index == g.constructed as usize {
                return Err(n);
            }
        }
    }
    Ok(index)
}

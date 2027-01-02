//! Inline free list stored in erased skipblock head slots.

use crate::allocator::Allocator;
use crate::group::Group;
use core::ptr::NonNull;

pub(crate) unsafe fn head_next<T, A: Allocator>(group: NonNull<Group<T, A>>) -> u16 {
    let gp = group.as_ptr();
    let index = (*gp).free_list_head;
    debug_assert_ne!(index, Group::<T, A>::none_index());
    read_next(group, index)
}

unsafe fn link_addr<T, A: Allocator>(
    group: NonNull<Group<T, A>>,
    index: u16,
    slot: usize,
) -> *mut u8 {
    Group::element_ptr(group, index)
        .cast::<u8>()
        .add(slot * Group::<T, A>::index_size())
}

unsafe fn read_prev<T, A: Allocator>(group: NonNull<Group<T, A>>, index: u16) -> u16 {
    Group::<T, A>::read_index_at(link_addr(group, index, 0))
}

unsafe fn read_next<T, A: Allocator>(group: NonNull<Group<T, A>>, index: u16) -> u16 {
    Group::<T, A>::read_index_at(link_addr(group, index, 1))
}

unsafe fn write_prev<T, A: Allocator>(group: NonNull<Group<T, A>>, index: u16, prev: u16) {
    Group::<T, A>::write_index_at(link_addr(group, index, 0), prev);
}

unsafe fn write_next<T, A: Allocator>(group: NonNull<Group<T, A>>, index: u16, next: u16) {
    Group::<T, A>::write_index_at(link_addr(group, index, 1), next);
}

unsafe fn write_links<T, A: Allocator>(
    group: NonNull<Group<T, A>>,
    index: u16,
    prev: u16,
    next: u16,
) {
    write_prev(group, index, prev);
    write_next(group, index, next);
}

unsafe fn push_node<T, A: Allocator>(group: NonNull<Group<T, A>>, index: u16) -> bool {
    let gp = group.as_ptr();
    let none = Group::<T, A>::none_index();
    let old = (*gp).free_list_head;
    write_links(group, index, none, old);
    if old != none {
        write_prev(group, old, index);
    }
    (*gp).free_list_head = index;
    old == none
}

unsafe fn remove_node<T, A: Allocator>(group: NonNull<Group<T, A>>, index: u16) {
    let gp = group.as_ptr();
    let none = Group::<T, A>::none_index();
    let prev = read_prev(group, index);
    let next = read_next(group, index);

    if prev != none {
        write_next(group, prev, next);
    } else {
        debug_assert_eq!((*gp).free_list_head, index);
        (*gp).free_list_head = next;
    }

    if next != none {
        write_prev(group, next, prev);
    }
}

unsafe fn move_node<T, A: Allocator>(group: NonNull<Group<T, A>>, old_index: u16, new_index: u16) {
    let gp = group.as_ptr();
    let none = Group::<T, A>::none_index();
    let prev = read_prev(group, old_index);
    let next = read_next(group, old_index);

    write_links(group, new_index, prev, next);
    if prev != none {
        write_next(group, prev, new_index);
    } else {
        debug_assert_eq!((*gp).free_list_head, old_index);
        (*gp).free_list_head = new_index;
    }
    if next != none {
        write_prev(group, next, new_index);
    }
}

pub(crate) unsafe fn mark_erased<T, A: Allocator>(group: NonNull<Group<T, A>>, index: u16) -> bool {
    let idx = index as usize;
    let prev_erased = index > 0 && Group::skipfield_at(group, idx - 1) != 0;
    let next_erased = Group::skipfield_at(group, idx + 1) != 0;

    if !prev_erased && !next_erased {
        Group::write_skipfield_at(group, idx, 1);
        push_node(group, index)
    } else if prev_erased && !next_erased {
        let left_len = Group::skipfield_at(group, idx - 1);
        let new_len = left_len + 1;
        Group::write_skipfield_at(group, idx - left_len as usize, new_len);
        Group::write_skipfield_at(group, idx, new_len);
        false
    } else if !prev_erased && next_erased {
        let right_len = Group::skipfield_at(group, idx + 1);
        let new_len = right_len + 1;
        let end = idx + new_len as usize - 1;
        Group::write_skipfield_at(group, idx, new_len);
        Group::write_skipfield_at(group, end, new_len);
        move_node(group, index + 1, index);
        false
    } else {
        let left_len = Group::skipfield_at(group, idx - 1);
        let right_len = Group::skipfield_at(group, idx + 1);
        let new_len = left_len + right_len + 1;
        let left_start = idx - left_len as usize;
        let right_start = index + 1;
        let end = idx + right_len as usize;

        Group::write_skipfield_at(group, idx, 1);
        Group::write_skipfield_at(group, left_start, new_len);
        Group::write_skipfield_at(group, end, new_len);
        remove_node(group, right_start);
        false
    }
}

/// Marks two or more contiguous, initialized-as-live slots as erased.
///
/// The values must already be destroyed. The group must remain active.
pub(crate) unsafe fn mark_erased_range<T, A: Allocator>(
    group: NonNull<Group<T, A>>,
    index: u16,
    len: u16,
) -> bool {
    debug_assert!(len >= 2);
    let gp = group.as_ptr();
    let start = usize::from(index);
    let end = start + usize::from(len);
    debug_assert!(end <= usize::from((*gp).constructed));
    let left = if start == 0 {
        0
    } else {
        Group::skipfield_at(group, start - 1)
    };
    let right = Group::skipfield_at(group, end);

    // Left-to-right scalar erasure pushes the first slot when there is no
    // left run, even if the last slot will merge with a right-side run.
    let added = left == 0 && push_node(group, index);
    if right != 0 {
        remove_node(group, end as u16);
    }

    // All interior entries must be nonzero for occupancy checks.
    let skipfield = Group::skipfield_ptr(group);
    if Group::<T, A>::index_size() == 1 {
        core::ptr::write_bytes(skipfield.add(start), 1, usize::from(len));
    } else {
        core::slice::from_raw_parts_mut(skipfield.cast::<u16>().add(start), usize::from(len))
            .fill(1);
    }
    let merged = left + len + right;
    Group::write_skipfield_at(group, start - usize::from(left), merged);
    Group::write_skipfield_at(group, end - 1 + usize::from(right), merged);
    added
}

pub(crate) unsafe fn consume_head_skipblock<T, A: Allocator>(
    group: NonNull<Group<T, A>>,
    index: u16,
) -> bool {
    consume_head_prefix(group, index, head_next(group), 1)
}

/// Consume `count` slots from the head run. The caller saves `next` before
/// overwriting the inline links with the first element.
pub(crate) unsafe fn consume_head_prefix<T, A: Allocator>(
    group: NonNull<Group<T, A>>,
    index: u16,
    next: u16,
    count: u16,
) -> bool {
    let gp = group.as_ptr();
    debug_assert_eq!((*gp).free_list_head, index);

    let idx = index as usize;
    let old_len = Group::skipfield_at(group, idx);
    debug_assert!(count > 0 && count <= old_len);

    let none = Group::<T, A>::none_index();
    core::ptr::write_bytes(
        Group::skipfield_ptr(group).add(idx * Group::<T, A>::index_size()),
        0,
        count as usize * Group::<T, A>::index_size(),
    );
    if old_len == count {
        (*gp).free_list_head = next;
        if next != none {
            write_prev(group, next, none);
        }
    } else {
        let new_len = old_len - count;
        let new_index = index + count;
        let end = idx + old_len as usize - 1;

        Group::write_skipfield_at(group, new_index as usize, new_len);
        Group::write_skipfield_at(group, end, new_len);
        (*gp).free_list_head = new_index;
        write_links(group, new_index, none, next);
        if next != none {
            write_prev(group, next, new_index);
        }
    }

    (*gp).free_list_head == none
}

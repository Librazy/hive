//! Internal group (block) type for the hive.

use crate::allocator::Allocator;
use core::alloc::Layout;
use core::marker::PhantomData;
use core::mem::{align_of, size_of};
use core::ptr::NonNull;

#[cfg(all(test, feature = "std"))]
std::thread_local! {
    pub(crate) static ADDRESS_CHECKS: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

pub(crate) struct Group<T, A: Allocator> {
    pub(crate) allocation: NonNull<u8>,
    pub(crate) next: Option<NonNull<Group<T, A>>>,
    pub(crate) prev: Option<NonNull<Group<T, A>>>,
    pub(crate) erasures_next: Option<NonNull<Group<T, A>>>,
    pub(crate) erasures_prev: Option<NonNull<Group<T, A>>>,
    pub(crate) free_list_head: u16,
    pub(crate) capacity: u16,
    pub(crate) active_count: u16,
    // Exclusive end of live or erased slots. Non-tail active groups cover
    // their entire capacity. From here through the sentinel all entries
    // are zero, even while reserved, so zero denotes a clean skipfield.
    pub(crate) constructed: u16,
    pub(crate) allocator: A,
    pub(crate) _marker: PhantomData<T>,
}

impl<T, A: Allocator> Group<T, A> {
    const fn uses_compact_index() -> bool {
        size_of::<T>() <= 2 && align_of::<T>() <= 2
    }

    pub(crate) const fn index_size() -> usize {
        if Self::uses_compact_index() {
            size_of::<u8>()
        } else {
            size_of::<u16>()
        }
    }

    pub(crate) const fn index_align() -> usize {
        if Self::uses_compact_index() {
            align_of::<u8>()
        } else {
            align_of::<u16>()
        }
    }

    pub(crate) const fn none_index() -> u16 {
        if Self::uses_compact_index() {
            u8::MAX as u16
        } else {
            u16::MAX
        }
    }

    // A vacant slot must hold two free-list indices. Round the stride up
    // so every slot and the following skipfield have the required alignment.
    pub(crate) const SLOT_SIZE: usize = {
        let links = 2 * Self::index_size();
        let size = if size_of::<T>() > links {
            size_of::<T>()
        } else {
            links
        };
        let align = Self::allocation_align();
        size.div_ceil(align) * align
    };

    pub(crate) const fn allocation_align() -> usize {
        if align_of::<T>() > Self::index_align() {
            align_of::<T>()
        } else {
            Self::index_align()
        }
    }

    fn compute_allocation_size(capacity: u16, slot_size: usize) -> usize {
        slot_size
            .checked_mul(capacity as usize)
            .and_then(|elements| elements.checked_add(Self::index_size() * (capacity as usize + 1)))
            .expect("hive: element allocation size overflow")
    }

    // Capacity stays fixed for the lifetime of the allocation, including
    // while reserved or spliced into a different hive.
    fn data_layout(capacity: u16) -> Layout {
        let size = Self::compute_allocation_size(capacity, Self::SLOT_SIZE);
        Layout::from_size_align(size, Self::allocation_align())
            .expect("hive: invalid element layout")
    }

    pub(crate) fn allocate(
        capacity: u16,
        prev: Option<NonNull<Group<T, A>>>,
        allocator: A,
    ) -> NonNull<Group<T, A>>
    where
        A: Clone,
    {
        // Reject invalid layouts before allocating the header, avoiding a leak.
        let elem_layout = Self::data_layout(capacity);
        let group_layout = Layout::new::<Group<T, A>>();
        let group_ptr = allocator
            .allocate(group_layout)
            .expect("hive: group allocation failed")
            .cast::<Group<T, A>>();

        // Until the data allocation succeeds, the uninitialized header
        // must also be released on an allocator panic.
        struct HeaderGuard<'a, T, A: Allocator>(&'a A, NonNull<Group<T, A>>);
        impl<T, A: Allocator> Drop for HeaderGuard<'_, T, A> {
            fn drop(&mut self) {
                // SAFETY: This is the original allocator and header layout.
                unsafe {
                    self.0
                        .deallocate(self.1.cast(), Layout::new::<Group<T, A>>())
                };
            }
        }
        let header = HeaderGuard(&allocator, group_ptr);
        let allocation = allocator
            .allocate(elem_layout)
            .expect("hive: element block allocation failed")
            .cast::<u8>();
        core::mem::forget(header);

        let skipfield_base =
            unsafe { allocation.as_ptr().add(Self::SLOT_SIZE * capacity as usize) };
        unsafe {
            core::ptr::write_bytes(
                skipfield_base,
                0,
                (capacity as usize + 1) * Self::index_size(),
            );
        }

        let group = Group {
            allocation,
            next: None,
            prev,
            erasures_next: None,
            erasures_prev: None,
            free_list_head: Self::none_index(),
            capacity,
            active_count: 0,
            constructed: 0,
            allocator,
            _marker: PhantomData,
        };

        unsafe {
            core::ptr::write(group_ptr.as_ptr(), group);
            group_ptr
        }
    }

    pub(crate) unsafe fn deallocate_group(this: NonNull<Group<T, A>>) {
        let g = this.as_ref();
        g.allocator
            .deallocate(g.allocation, Self::data_layout(g.capacity));
        let group_layout = Layout::new::<Group<T, A>>();
        // Move the allocator out before releasing its storage.
        let allocator = core::ptr::read(&g.allocator);
        allocator.deallocate(this.cast::<u8>(), group_layout);
    }

    pub(crate) unsafe fn reset(this: NonNull<Group<T, A>>, prev: Option<NonNull<Group<T, A>>>) {
        // Use raw-pointer access so we do not create overlapping `&mut Group`
        // borrows with callers that already hold a raw pointer to the group.
        let gp = this.as_ptr();
        (*gp).next = None;
        (*gp).prev = prev;
        (*gp).erasures_next = None;
        (*gp).erasures_prev = None;
        (*gp).free_list_head = Self::none_index();
        // A dense group transferred intact to the reserve has a zero
        // skipfield, just like a fresh allocation. Erasing the last live
        // slot can leave stale entries even after the free list is detached.
        let used = (*gp).constructed;
        debug_assert!((*gp).active_count <= used);
        if (*gp).active_count != used {
            core::ptr::write_bytes((*gp).skipfield_mut(), 0, used as usize * Self::index_size());
        }
        (*gp).active_count = 0;
        (*gp).constructed = 0;
    }

    // ── Accessors ──

    pub(crate) unsafe fn elements_base(&self) -> *mut u8 {
        self.allocation.as_ptr()
    }

    // Check addresses only. An old pointer may have different provenance
    // from the current allocation at the same address.
    pub(crate) unsafe fn contains_address(&self, element: *const u8) -> bool {
        #[cfg(all(test, feature = "std"))]
        ADDRESS_CHECKS.set(ADDRESS_CHECKS.get() + 1);
        let base = self.elements_base();
        let end = base.add(self.constructed as usize * Self::SLOT_SIZE);
        element >= base && element < end
    }

    pub(crate) unsafe fn element_ptr_mut(&self, index: u16) -> *mut T {
        self.elements_base().add(index as usize * Self::SLOT_SIZE) as *mut T
    }

    pub(crate) unsafe fn element_ptr(&self, index: u16) -> *const T {
        self.elements_base().add(index as usize * Self::SLOT_SIZE) as *const T
    }

    pub(crate) unsafe fn skipfield_mut(&self) -> *mut u8 {
        self.allocation
            .as_ptr()
            .add(Self::SLOT_SIZE * self.capacity as usize)
    }

    pub(crate) unsafe fn skipfield_ptr(&self) -> *const u8 {
        self.allocation
            .as_ptr()
            .add(Self::SLOT_SIZE * self.capacity as usize)
    }

    pub(crate) unsafe fn skipfield_at(&self, index: usize) -> u16 {
        let ptr = self.skipfield_ptr().add(index * Self::index_size());
        if Self::index_size() == 1 {
            *ptr as u16
        } else {
            *(ptr as *const u16)
        }
    }

    pub(crate) unsafe fn write_skipfield_at(&self, index: usize, value: u16) {
        debug_assert!(value <= Self::none_index());
        let ptr = self.skipfield_mut().add(index * Self::index_size());
        if Self::index_size() == 1 {
            *ptr = value as u8;
        } else {
            *(ptr as *mut u16) = value;
        }
    }

    pub(crate) unsafe fn read_index_at(&self, ptr: *const u8) -> u16 {
        if Self::index_size() == 1 {
            *ptr as u16
        } else {
            *(ptr as *const u16)
        }
    }

    pub(crate) unsafe fn write_index_at(&self, ptr: *mut u8, value: u16) {
        debug_assert!(value <= Self::none_index());
        if Self::index_size() == 1 {
            *ptr = value as u8;
        } else {
            *(ptr as *mut u16) = value;
        }
    }

    pub(crate) fn is_full(&self) -> bool {
        self.constructed == self.capacity
    }
}

#[cfg(test)]
mod tests {
    use super::Group;
    use crate::allocator::Global;

    #[test]
    fn stride_fits_links_and_preserves_alignment() {
        #[repr(align(64))]
        struct AlignedZst;

        assert_eq!(Group::<(), Global>::SLOT_SIZE, 2);
        assert_eq!(Group::<u8, Global>::SLOT_SIZE, 2);
        assert_eq!(Group::<u16, Global>::SLOT_SIZE, 2);
        assert_eq!(Group::<[u8; 3], Global>::SLOT_SIZE, 4);
        assert_eq!(Group::<[u8; 5], Global>::SLOT_SIZE, 6);
        assert_eq!(Group::<AlignedZst, Global>::SLOT_SIZE, 64);
    }

    #[test]
    fn reset_handles_intact_and_emptied_reserves() {
        fn check<T>() {
            let group = Group::<T, Global>::allocate(8, None, Global);
            // SAFETY: This test owns the allocation. Model the metadata
            // after values have been dropped, without reading any slots.
            unsafe {
                let gp = group.as_ptr();
                for (used, active) in [(0, 0), (5, 5), (8, 8), (5, 4), (8, 0)] {
                    (*gp).constructed = used;
                    (*gp).active_count = active;
                    if active < used {
                        (*gp).write_skipfield_at(1, 1);
                    }
                    Group::reset(group, None);
                    assert_eq!((*gp).active_count, 0);
                    assert_eq!((*gp).constructed, 0);
                    assert!((0..=8).all(|i| (*gp).skipfield_at(i) == 0));
                }
                Group::deallocate_group(group);
            }
        }
        check::<u8>();
        check::<u32>();
    }

    #[test]
    #[should_panic(expected = "element allocation size overflow")]
    fn allocation_size_rejects_multiplication_overflow() {
        Group::<u32, Global>::compute_allocation_size(2, usize::MAX / 2 + 1);
    }

    #[test]
    #[should_panic(expected = "element allocation size overflow")]
    fn allocation_size_rejects_addition_overflow() {
        Group::<u32, Global>::compute_allocation_size(1, usize::MAX - 1);
    }
}

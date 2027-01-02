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
    // so every slot is aligned for both T and the links.
    pub(crate) const SLOT_SIZE: usize = {
        let links = 2 * Self::index_size();
        let size = if size_of::<T>() > links {
            size_of::<T>()
        } else {
            links
        };
        let align = Self::slot_align();
        size.div_ceil(align) * align
    };

    const fn slot_align() -> usize {
        if align_of::<T>() > Self::index_align() {
            align_of::<T>()
        } else {
            Self::index_align()
        }
    }

    // One allocation: header | skipfield (including sentinel) | padding | slots.
    // The header contains u16 fields, so its end aligns both index widths.
    const ALIGN: usize = if align_of::<Self>() > Self::slot_align() {
        align_of::<Self>()
    } else {
        Self::slot_align()
    };

    pub(crate) fn max_capacity() -> u16 {
        // Layout rounds up to ALIGN. Both this budget and the slot stride
        // are multiples of slot_align, so any space left after the header,
        // skipfield and slots also covers the padding before the first slot.
        let budget = (isize::MAX as usize) & !(Self::ALIGN - 1);
        let available = budget.saturating_sub(size_of::<Self>() + Self::index_size());
        let slots = available / (Self::SLOT_SIZE + Self::index_size());
        slots.min(Self::none_index() as usize) as u16
    }

    fn skipfield_bytes(capacity: u16) -> usize {
        (capacity as usize + 1) * Self::index_size()
    }

    fn elements_offset(capacity: u16) -> usize {
        // Capacity has been bounded by max_capacity. Round up with a mask
        // so slot lookup needs only an addition and a bitwise AND.
        let mask = Self::slot_align() - 1;
        (size_of::<Self>() + Self::skipfield_bytes(capacity) + mask) & !mask
    }

    // Capacity never changes, including while reserved or spliced.
    fn layout(capacity: u16) -> Layout {
        assert!(
            capacity <= Self::max_capacity(),
            "hive: invalid group capacity"
        );
        let size = Self::elements_offset(capacity) + Self::SLOT_SIZE * capacity as usize;
        Layout::from_size_align(size, Self::ALIGN).expect("hive: invalid group layout")
    }

    pub(crate) fn allocate(
        capacity: u16,
        prev: Option<NonNull<Group<T, A>>>,
        allocator: A,
    ) -> NonNull<Group<T, A>>
    where
        A: Clone,
    {
        let group_ptr = allocator
            .allocate(Self::layout(capacity))
            .expect("hive: group allocation failed")
            .cast::<Self>();

        let group = Group {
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

        // SAFETY: The layout covers the header and the entire skipfield.
        // Slots stay uninitialized until a value or links are written.
        unsafe {
            group_ptr.as_ptr().write(group);
            Self::skipfield_ptr(group_ptr).write_bytes(0, Self::skipfield_bytes(capacity));
        }
        group_ptr
    }

    pub(crate) unsafe fn deallocate_group(this: NonNull<Group<T, A>>) {
        let g = this.as_ref();
        let group_layout = Self::layout(g.capacity);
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
            core::ptr::write_bytes(
                Self::skipfield_ptr(this),
                0,
                used as usize * Self::index_size(),
            );
        }
        (*gp).active_count = 0;
        (*gp).constructed = 0;
    }

    // Use the original pointer for all trailing storage. A reference to the
    // header covers only the header, even though the allocation is larger.
    // Callers must supply a live group and indices at most capacity. The slot
    // at capacity is one-past-end, whereas its skipfield entry is the sentinel.
    pub(crate) unsafe fn elements_base(this: NonNull<Self>) -> *mut u8 {
        this.cast::<u8>()
            .as_ptr()
            .add(Self::elements_offset(this.as_ref().capacity))
    }

    // Check addresses only. An old pointer may have different provenance
    // from the current allocation at the same address.
    pub(crate) unsafe fn contains_address(this: NonNull<Self>, element: *const u8) -> bool {
        #[cfg(all(test, feature = "std"))]
        ADDRESS_CHECKS.set(ADDRESS_CHECKS.get() + 1);
        let base = Self::elements_base(this);
        let end = base.add(this.as_ref().constructed as usize * Self::SLOT_SIZE);
        element >= base && element < end
    }

    pub(crate) unsafe fn element_ptr(this: NonNull<Self>, index: u16) -> *mut T {
        Self::elements_base(this)
            .add(index as usize * Self::SLOT_SIZE)
            .cast()
    }

    pub(crate) unsafe fn skipfield_ptr(this: NonNull<Self>) -> *mut u8 {
        this.as_ptr().add(1).cast()
    }

    pub(crate) unsafe fn skipfield_at(this: NonNull<Self>, index: usize) -> u16 {
        Self::read_index_at(Self::skipfield_ptr(this).add(index * Self::index_size()))
    }

    pub(crate) unsafe fn write_skipfield_at(this: NonNull<Self>, index: usize, value: u16) {
        Self::write_index_at(
            Self::skipfield_ptr(this).add(index * Self::index_size()),
            value,
        );
    }

    pub(crate) unsafe fn read_index_at(ptr: *const u8) -> u16 {
        if Self::index_size() == 1 {
            *ptr as u16
        } else {
            *(ptr as *const u16)
        }
    }

    pub(crate) unsafe fn write_index_at(ptr: *mut u8, value: u16) {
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
                        Group::write_skipfield_at(group, 1, 1);
                    }
                    Group::reset(group, None);
                    assert_eq!((*gp).active_count, 0);
                    assert_eq!((*gp).constructed, 0);
                    assert!((0..=8).all(|i| Group::skipfield_at(group, i) == 0));
                }
                Group::deallocate_group(group);
            }
        }
        check::<u8>();
        check::<u32>();
    }

    #[test]
    fn fused_layout_matches_checked_extensions() {
        use core::alloc::Layout;
        #[repr(align(64))]
        struct AlignedZst;

        fn check<T>() {
            type G<T> = Group<T, Global>;
            let max = G::<T>::max_capacity();
            for capacity in [3, 4, 127, max] {
                let n = capacity as usize;
                let skip =
                    Layout::from_size_align((n + 1) * G::<T>::index_size(), G::<T>::index_align())
                        .unwrap();
                let slots =
                    Layout::from_size_align(n * G::<T>::SLOT_SIZE, G::<T>::slot_align()).unwrap();
                let (prefix, skip_start) = Layout::new::<G<T>>().extend(skip).unwrap();
                let (expected, slot_start) = prefix.extend(slots).unwrap();
                assert_eq!(skip_start, size_of::<G<T>>());
                assert_eq!(slot_start, G::<T>::elements_offset(capacity));
                assert_eq!(expected, G::<T>::layout(capacity));
            }
        }
        check::<()>();
        check::<u16>();
        check::<[u8; 5]>();
        check::<u32>();
        check::<AlignedZst>();
        check::<[u8; 65536]>();
    }
}

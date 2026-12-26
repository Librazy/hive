//! Allocator abstraction layer.
//!
//! Hive needs to allocate memory for groups (blocks) and element storage. This
//! module abstracts over two allocation strategies:
//!
//! 1. **With `allocator_api`** (Rust 1.100+ or nightly): re-exports [`core::alloc::Allocator`]
//!    and [`alloc::alloc::Global`] directly, enabling custom allocators.
//!
//! 2. **Without `allocator_api`** (stable-compatible polyfill): provides a
//!    minimal, unsafe `Allocator` trait and a `Global` struct that delegates to
//!    the system allocator. This lets the rest of the crate compile without
//!    nightly feature gates.
//!
//! Pinned storage additionally requires [`StaticAllocator`]. With `allocator_api`,
//! Hive re-exports the standard marker when the compiler permits it. Otherwise
//! it provides a local marker with the same safety requirements.

#[cfg(feature = "allocator_api")]
pub use alloc::alloc::Global;
#[cfg(feature = "allocator_api")]
pub use core::alloc::{AllocError, Allocator};

// Rustdoc can have a different feature allowlist. Render the same contract
// locally when the standard marker would require an unstable feature.
#[cfg(all(hive_static_allocator, not(all(doc, hive_static_allocator_gate))))]
pub use core::alloc::StaticAllocator;

#[cfg(any(not(hive_static_allocator), all(doc, hive_static_allocator_gate)))]
pub use marker::StaticAllocator;

#[cfg(any(not(hive_static_allocator), all(doc, hive_static_allocator_gate)))]
mod marker {
    use super::{Allocator, Global};

    /// An allocator whose outstanding allocations survive even a forgotten owner.
    ///
    /// # Safety
    ///
    /// Only explicit deallocation or reallocation may invalidate a live block.
    /// Dropping the allocator, ending a borrow or calling a safe method such as
    /// an arena reset must never reclaim or reuse it. This must hold for all
    /// instances, including all supertypes and equivalent allocators. A `'static`
    /// bound alone does not establish this guarantee.
    pub unsafe trait StaticAllocator: Allocator {}

    // SAFETY: Global has no per-instance state and only releases blocks explicitly.
    unsafe impl StaticAllocator for Global {}

    // SAFETY: System also has no instance-owned storage.
    #[cfg(all(feature = "allocator_api", feature = "std"))]
    unsafe impl StaticAllocator for std::alloc::System {}

    // SAFETY: A reference cannot revoke the backing allocator's guarantee.
    #[cfg(feature = "allocator_api")]
    unsafe impl<A: StaticAllocator + ?Sized> StaticAllocator for &A where Self: Allocator {}
}

#[cfg(not(feature = "allocator_api"))]
mod polyfill {
    use core::alloc::Layout;
    use core::ptr::NonNull;

    /// Minimal trait mirroring the `core::alloc::Allocator`.
    ///
    /// Required methods are `allocate` (returns `NonNull<[u8]>` or
    /// [`AllocError`]) and `deallocate`.
    ///
    /// # Safety
    ///
    /// Implementors must uphold the same safety contracts as
    /// `core::alloc::Allocator`. In particular:
    /// - `allocate` must return a valid, non-null memory block for the given
    ///   `Layout`, or an error.
    /// - `deallocate` must only be called with a pointer and layout returned
    ///   by a prior `allocate` from the same allocator.
    pub unsafe trait Allocator {
        /// Attempts to allocate a block of memory described by `layout`.
        fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError>;

        /// Deallocates a block previously allocated by this allocator.
        ///
        /// # Safety
        ///
        /// `ptr` must have been allocated by this allocator with the given
        /// `layout`, and must not be used after this call.
        unsafe fn deallocate(&self, ptr: NonNull<u8>, layout: Layout);
    }

    /// The error type for failed allocations.
    /// Mirrors `core::alloc::AllocError`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct AllocError;

    impl core::fmt::Display for AllocError {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.write_str("memory allocation failed")
        }
    }

    /// The global memory allocator, mirroring `alloc::alloc::Global`.
    ///
    /// Delegates to [`alloc::alloc::alloc`] and [`alloc::alloc::dealloc`].
    #[derive(Debug, Clone, Copy, Default)]
    pub struct Global;

    unsafe impl Allocator for Global {
        fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
            if layout.size() == 0 {
                // SAFETY: `layout.align()` is guaranteed to be non-zero.
                let ptr = unsafe {
                    NonNull::new_unchecked(core::ptr::without_provenance_mut(layout.align()))
                };
                return Ok(NonNull::slice_from_raw_parts(ptr, 0));
            }
            // SAFETY: layout has non-zero size.
            let raw = unsafe { alloc::alloc::alloc(layout) };
            let ptr = NonNull::new(raw).ok_or(AllocError)?;
            Ok(NonNull::slice_from_raw_parts(ptr, layout.size()))
        }

        unsafe fn deallocate(&self, ptr: NonNull<u8>, layout: Layout) {
            if layout.size() != 0 {
                // SAFETY: caller guarantees ptr was allocated with this layout.
                unsafe { alloc::alloc::dealloc(ptr.as_ptr(), layout) };
            }
        }
    }
}

#[cfg(not(feature = "allocator_api"))]
#[allow(unused_imports)]
pub use polyfill::{AllocError, Allocator, Global};

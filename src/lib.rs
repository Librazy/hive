//! A Rust port of the C++ `plf::hive` container, a bucket-based unordered
//! collection standardized in C++26 as `std::hive`
//! ([P0447](https://wg21.link/p0447)).
//!
//! [`Hive<T>`] stores elements across multiple memory blocks and tracks erased
//! slots via a skipfield. Insertions reuse erased slots, so element addresses
//! remain stable across insertions and across erasure of other elements. This
//! makes it well-suited for object pools, entity-component systems, particle
//! systems, and workloads that need stable references with frequent insertion
//! and erasure.
//!
//! # Quick start
//!
//! ```
//! use hive::Hive;
//!
//! let mut hive = Hive::new();
//! *hive.insert(1) += 1; // A short ordinary borrow
//!
//! let mut view = hive.stable_access();
//! let mut a = view.insert(10);
//! let b = view.insert(20);
//! let r = &mut *a;
//! view.insert_many(0..1_000);
//! view.erase(b).unwrap(); // Consumes b and drops its value in place
//! *r += 1;
//!
//! assert_eq!(*a, 11);
//! assert_eq!(hive.len(), 1_002);
//! ```
//!
//! # Choosing how to borrow
//!
//! - [`Hive::insert`] returns a short-lived mutable reference.
//! - [`Hive::stable_access`] issues unique [`Element`] handles. Dropping a
//!   handle leaves the element in place. [`StableAccess::erase`] consumes it
//!   and destroys the value. Use [`Hive::retain_mut`] to edit and filter a hive.
//! - [`PinnedHive`] pins values through in-place destruction. [`PinnedAccess`]
//!   can issue multiple pinned handles. Pinning itself needs no feature flag.
//! - [`Pool`] gives each [`Pooled`] guard responsibility for destroying its value.
//!
//! # Raw access
//!
//! [`Hive::insert_raw`] and [`Hive::insert_raw_mut`] return pointers without a
//! borrow. Insertions, erasures of other values and trimming unused capacity
//! preserve live addresses. [`Hive::reshape`] invalidates pointers only in
//! groups outside the new limits, compaction during [`Hive::shrink_to_fit`]
//! invalidates all pointers, and sorting can change the occupant of a slot.
//! [`Hive::get_raw`] safely checks any address without dereferencing the input
//! pointer. A reused address can select a replacement. [`Hive::erase_raw`] is
//! unsafe and requires a pointer to the current live element and exclusive
//! access to it.
//!
//! # Crate features
//!
//! | Feature | Default | Description |
//! |---|---|---|
//! | `std` | Yes | Enables `std` support (disabling gives `no_std` + `alloc`) |
//! | `allocator_api` | No | Unlocks custom allocator support via the `Allocator` trait |
//! | `pin-init` | No | Enables in-place initialization in both collections and their views, plus pinned pool guards |
//!
//! # Toolchain support
//!
//! Default builds work on stable Rust. The `allocator_api` feature requires
//! Rust 1.100+ or nightly for custom allocator support. Hive uses block-wise traversal for
//! `Iterator::fold` and `Iterator::for_each` on stable Rust. It also specializes
//! `Iterator::try_fold` and `Iterator::try_for_each` when the compiler supports
//! overriding `try_fold` with the `Try` trait.
//!
//! # Object pools
//!
//! [`Pool<T>`] supports independent insertion and guard destruction through
//! a shared borrow of the pool.
//!
#![cfg_attr(
    feature = "std",
    doc = "The `std` feature also provides the thread-safe [`SyncPool<T>`] with [`SyncPooled`] guards."
)]
#![cfg_attr(
    not(feature = "std"),
    doc = "Enable the `std` feature to use the thread-safe `SyncPool<T>` with `SyncPooled` guards."
)]
#![no_std]
#![cfg_attr(hive_allocator_gate, feature(allocator_api))]
// The probes use rustc flags, while rustdoc receives its own flags.
#![cfg_attr(all(hive_static_allocator_gate, not(doc)), feature(allocator_ext))]
#![cfg_attr(all(hive_try_trait_v2, not(doc)), feature(try_trait_v2))]

#[cfg(feature = "std")]
extern crate std;

extern crate alloc;

mod access;
pub mod allocator;
mod free_list;
mod group;
mod skipfield;

pub mod hive;
mod iter;
mod pinned;
pub mod pool;

pub use access::{Element, StableAccess};
pub use hive::{BlockCapacityLimits, Hive, IncompatibleSplice, InvalidBlockCapacityLimits};
pub use pinned::{PinnedAccess, PinnedHive};
pub use pool::{Pool, Pooled};
#[cfg(feature = "std")]
pub use pool::{SyncPool, SyncPooled};

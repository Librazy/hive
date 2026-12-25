//! A Rust port of `plf::hive`, the bucket-based unordered container proposed
//! as `std::hive` in [P0447](https://wg21.link/p0447).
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
//! let a = hive.insert(10);
//! let b = hive.insert(20);
//!
//! unsafe { hive.erase(b); }
//! let reused = hive.insert(30);
//! assert_eq!(reused, b); // erased slot is reused
//! ```
//!
//! # Pointer stability
//!
//! Raw pointers returned by [`insert`](Hive::insert) and
//! [`insert_mut`](Hive::insert_mut) remain valid until the corresponding element
//! is erased or an operation explicitly compacts/reallocates groups, such as
//! [`reshape`](Hive::reshape) or some [`shrink_to_fit`](Hive::shrink_to_fit)
//! calls. Inserting new elements never moves existing ones.
//!
//! # Safety around erasure
//!
//! [`erase`](Hive::erase) takes a `*const T` rather than `&T` or `&mut T` to
//! avoid Stacked/Tree Borrows protector violations — the function overwrites
//! erased-slot memory for the free-list. The caller must ensure no Rust
//! references (`&T` or `&mut T`) to the same element are live.
//!
//! # Crate features
//!
//! | Feature | Default | Description |
//! |---|---|---|
//! | `std` | Yes | Enables `std` support (disabling gives `no_std` + `alloc`) |
//! | `allocator_api` | No | Unlocks custom allocator support via the `Allocator` trait |
//! | `pin-init` | No | Enables in-place initialization for `Unpin` values in `Hive` and pinned pool guards |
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
//! [`Pool<T>`] offers a safe, restricted wrapper around `Hive` that hands out
//! [`Pooled`] guards instead of raw pointers. It is appropriate when the caller
//! does not need direct index-based access or fine-grained iteration.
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
// The traversal probe uses rustc flags, while Rustdoc receives its own flags.
#![cfg_attr(all(hive_try_trait_v2, not(doc)), feature(try_trait_v2))]

#[cfg(feature = "std")]
extern crate std;

extern crate alloc;

// Keep benchmark-only optional dependencies out of Miri test builds.
#[cfg(feature = "benchmarks")]
use criterion as _;
#[cfg(all(feature = "benchmarks", target_os = "linux"))]
use gungraun as _;

pub mod allocator;
mod free_list;
mod group;
mod skipfield;

pub mod hive;
mod iter;
pub mod pool;

pub use hive::{BlockCapacityLimits, Hive, IncompatibleSplice, InvalidBlockCapacityLimits};
pub use pool::{Pool, Pooled};
#[cfg(feature = "std")]
pub use pool::{SyncPool, SyncPooled};

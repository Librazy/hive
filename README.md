<p align="center">
  <img src="assets/logos/ferris-honeycomb-arrows.svg" width="256" alt="Hive’s honeycomb Ferris with two-way arrows">
</p>

# hive

[![License](https://img.shields.io/badge/license-Zlib-blue.svg)](LICENSE.md)

A Rust port of the C++ [`plf::hive`](https://github.com/mattreecebentley/plf_hive) container, a bucket-based unordered collection standardized in C++26 as `std::hive` ([P0447](https://wg21.link/p0447)).

`Hive<T>` stores elements in a doubly linked list of groups. Each group has contiguous slots and a skipfield that tracks erasures. Its capacity stays fixed once allocated. New groups can grow geometrically up to a configured maximum. The public API calls these groups “blocks” in names such as `BlockCapacityLimits`.

Inserting values and erasing other values preserve the addresses of surviving elements. Compaction can invalidate pointers. This makes `Hive` well-suited for object pools, entity-component systems, particle systems, and workloads that need stable addresses with frequent insertion and erasure.

The [visual guide](docs/diagrams/README.md) shows how groups link together, how a particle pool reuses them, and how individual operations work.

## Getting Started

Run `cargo run --example basic` from the checkout to try the collection.

```rust
use hive::Hive;

let mut hive = Hive::new();
*hive.insert(1) += 1; // A short ordinary borrow

let mut view = hive.stable_access();
let mut a = view.insert(10);
let b = view.insert(20);
let r = &mut *a;
view.insert_many(0..1_000);
view.erase(b).unwrap(); // Consumes b and drops its value in place
*r += 1;

assert_eq!(*a, 11);
assert_eq!(hive.len(), 1_002);
```

## Choosing an interface

| Goal | API | Lifetime |
|---|---|---|
| Edit a newly inserted value | `Hive::insert` returns `&mut T` | Borrows the collection until the last use |
| Keep direct access across insertions | `StableAccess::insert` returns `Element<'_, T>` | Borrows the owner independently of individual view calls |
| Keep a value pinned until destruction | `PinnedHive::insert` returns `Pin<&mut T>` | The owner maintains the pin after the borrow ends |
| Keep several pinned handles | `PinnedAccess::insert` returns `Pin<Element<'_, T>>` | Acquire the view with `pinned_access()` |
| Destroy on guard drop | `Pool::insert` or `SyncPool::insert` | Each guard controls its own value's lifetime |

Dropping an `Element` leaves the value in the hive. To destroy it, pass the
handle to its view's `erase`. A different hive returns the handle in `Err`.
Each handle is unique. Calling `into_ref` or `into_mut` consumes an ordinary
handle and trades its erase capability for a reference. Even if the view
is dropped first, the original hive stays borrowed through the last use of
its handles and references. To update and remove existing elements in one
pass, use `Hive::retain_mut`.

See the [particle simulation](examples/object_pool.rs), [pool guards](examples/safe_object_pool.rs)
and [pinned future and self-referential value](examples/pinned.rs).

## Stability rules

**A view keeps every other live slot in place when inserting or erasing an
element.** The owner may perform additional operations once all borrows end.
Ordinary mutable access allows the caller to replace a value. Only a pinned
owner enforces pinning for `!Unpin` values through destruction.

| Operation | Effect on existing slots |
|---|---|
| Insert, extend, reserve, trim unused capacity | Live slots stay in place |
| Erase, retain, deduplicate | Removed values are destroyed. Survivors stay in place |
| Clear, assign, drop | Original values are destroyed |
| Splice | Source groups and their live slots transfer to the destination |
| Sort | Slot addresses survive. Values can move to scratch storage and return in different slots |
| Reshape | Only pointers into groups outside the new limits are invalidated. Iteration order may change. |
| Shrink to fit | Compaction moves all live elements and invalidates their old pointers. |

A raw pointer carries no borrow. Respect aliasing and provenance on every
access. After erasure, `get_raw` may find a replacement at the same address.
Use a fresh pointer to erase that replacement. During sorting, access elements
only through the comparator arguments. The borrowing views exclude iteration
because filling holes changes the range that iterators traverse.

## Migrating pointer callers

The pre-publication API changed without compatibility aliases. Safe
`insert`, `emplace`, and `insert_with` now return `&mut T`, which coerces
to `&T`. Successful `Hive::insert_pin_init` returns an ordinary mutable
reference and requires `T: Unpin`. Use these explicit names to keep raw access.

| Previous methods | Raw methods |
|---|---|
| `insert`, `insert_mut` | `insert_raw`, `insert_raw_mut` |
| `emplace`, `emplace_mut` | `emplace_raw`, `emplace_raw_mut` |
| `insert_with`, `insert_with_mut` | `insert_with_raw`, `insert_with_raw_mut` |
| `insert_with_uninit`, `insert_with_uninit_mut` | `insert_with_uninit_raw`, `insert_with_uninit_raw_mut` |
| `insert_pin_init`, `insert_pin_init_mut` | `insert_pin_init_raw`, `insert_pin_init_raw_mut` |
| `erase`, `get`, `get_mut` | `erase_raw`, `get_raw`, `get_raw_mut` |
| `iter_from`, `iter_mut_from` | `iter_from_raw`, `iter_mut_from_raw` |

The four address lookups remain safe. The `raw` suffix describes their pointer
argument. `erase_raw` is unsafe and requires exclusive access to a live element.
The stable and pinned views restrict access to protect outstanding handles.

## Features

- **Stable addresses** — inserting and erasing other elements preserves live slot addresses. See [stability rules](#stability-rules) for raw access and compaction.
- **Amortized O(1) insertion** — vacant slots are reused.
- **Address lookup and targeted erasure** — the search alternates between successors and predecessors of a cached group. A target `d` links away takes at most `2d + 1` group checks. Without a hint the search starts at the head. A miss checks each active group at most once.
- **Bidirectional iteration** — `iter`, `iter_mut`, and `IntoIterator`.
- **Iterator jumps** — `nth` and `nth_back` skip whole groups using live counts. Consuming iterators drop skipped values in order when `T` needs destruction.
- **In-place construction** — `insert_with_uninit_raw` and `insert_with_uninit_raw_mut` using `MaybeUninit`.
- **Bulk operations** — `insert_many`, `assign`, `assign_from_iter`, `Extend`, `FromIterator`.
- **Stable sorting** — `sort` and `sort_by` keep occupied slot addresses stable while rearranging their values. A `sort_by` comparator should access elements through its arguments, which may refer to temporary scratch storage.
- **Retain and deduplicate** — `retain`, `retain_mut`, `unique`, `unique_by`.
- **Group splice** — `splice` transfers compatible source groups without moving elements.
- **Capacity management** — `reserve`, `trim_capacity`, `trim_capacity_to`, `shrink_to_fit`.
- **Group capacity** — set the minimum and maximum slots per group with `BlockCapacityLimits` and adjust them at runtime with `reshape`.
- **Checked address lookup** — `get_raw`, `get_raw_mut`, `iter_from_raw` and `iter_mut_from_raw` accept arbitrary raw pointers and return `None` on a miss.
- **`no_std` compatible** — with `default-features = false`.

## Looking up an address from FFI

Given a valid borrow of the hive, pass the foreign pointer directly to
`hive.get_raw(ptr)`. Use the returned reference to access the value. Hive checks
the address against occupied slots without dereferencing the incoming pointer.

A match identifies the current occupant. If you need to authenticate a handle
or detect replacement after slot reuse, check an independent ID or generation.
Foreign code must respect the hive borrow and avoid conflicting access.

## Toolchain support

Builds on stable Rust by default. Shared, mutable and consuming iterators
process whole groups in `fold`, including through `for_each` and `map(...).sum()`.
For example, `iter().skip(n).fold(...)` uses `nth` to jump over the prefix
and scans the remaining groups. Consuming iterators still drop skipped values
in order when needed.

Hive also specializes `try_fold` and thus `try_for_each` when the compiler
supports the `Try` trait. A short circuit leaves the iterator positioned
after the item that stopped the fold.

If you restrict nightly features with Cargo's `-Zallow-features` and the
allowlist excludes `try_trait_v2`, set `HIVE_DISABLE_OPTIMIZED_TRAVERSAL=1`
to disable the `try_fold` override. The optimized `fold` still processes one group at a time.

## Crate Features

| Feature | Default | Description |
|---|---|---|
| `std` | Yes | Enables `std` support (disabling gives `no_std` + `alloc`) |
| `allocator_api` | No | Unlocks custom allocator support (Rust 1.100+ or nightly) |
| `pin-init` | No | Enables fallible in-place initialization in both collections and their views, plus pinned pool guards |

Default builds use Hive's allocator shim. Enable `allocator_api` to use
Rust's `Allocator` trait.

```sh
cargo +nightly test --features allocator_api
```

### Allocators for pinned values

`PinnedHive` and the `insert_pin_init` methods on `Pool` and `SyncPool`
require `hive::allocator::StaticAllocator`. A forgotten owner can leave a
pinned value alive indefinitely. An arena that reclaims its blocks on reset
or drop cannot uphold this guarantee. Ordinary Hive and pool operations
continue to accept such allocators.

With `allocator_api`, Hive re-exports `core::alloc::StaticAllocator` when
the compiler permits it. A standard implementation then works directly.
Crates naming or implementing the unstable standard marker need
`#![feature(allocator_ext)]` on current nightly. Earlier nightlies such as
`nightly-2026-08-27` expose it through `#![feature(allocator_api)]` alone.
Using the default allocator needs no gate.
Other builds provide a local unsafe trait with the same safety requirements.

If Cargo's `-Zallow-features` excludes `allocator_ext`, set
`HIVE_DISABLE_ALLOCATOR_EXT=1` to skip the gated implementation. The compiler
probe already respects restrictions passed through `RUSTFLAGS`.

## Differences from the C++ API

- `reserve(additional)` follows Rust collection semantics (additional capacity), not C++ total-capacity semantics.
- `splice` returns `Result<(), IncompatibleSplice>` instead of throwing when source group capacities are incompatible with the destination limits.
- No public C++-style iterator handle with ordering comparisons.
- Use `nth` or `nth_back` to skip and yield a value. To measure distance to the end from a live pointer, `iter_from_raw` and `iter_mut_from_raw` compute the remaining length (including that slot) using each group's live count. Once constructed, the iterator reports `len()` in constant time.
- Range erasure by iterator pair and `merge` are not currently exposed.

## Benchmarks

See the [paired comparison guide](benches/README.md) for revision comparisons,
allocation accounting and optional Linux instruction profiles.

```sh
cargo bench -p hive-benches --bench comparison
```

The `element_access` group compares raw pointers, ordinary references, handles and pins.
Other benchmarks compare `Hive` against `Vec`, `VecDeque`, and `LinkedList`.
The unpublished `hive-benches` package keeps benchmark dependencies out of
the library. Add `--features pin-init` to include in-place initializers.

For Gungraun on x86-64 Linux with LLD, use the following command if
Valgrind needs a single read-only segment for symbol resolution:

```sh
RUSTFLAGS="-Clink-arg=-Wl,--no-rosegment" cargo bench -p hive-benches --bench gungraun_comparison
```

## Development

See [CONTRIBUTING.md](CONTRIBUTING.md) for branch and commit conventions,
low-level safety invariants, Miri targets, and benchmark attribution guidelines.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test
```

Use Rust 1.100+ or nightly for feature combinations that include `allocator_api`:

```sh
cargo +nightly clippy --workspace --all-targets --all-features -- -D warnings
cargo +nightly test --all-features
```

## License

Zlib. See [LICENSE.md](LICENSE.md).

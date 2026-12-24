# hive

[![License](https://img.shields.io/badge/license-Zlib-blue.svg)](LICENSE.md)

A Rust port of [`plf::hive`](https://github.com/mattreecebentley/plf_hive), the bucket-based unordered container proposed as `std::hive` in [P0447](https://wg21.link/p0447).

`Hive<T>` stores elements across multiple memory blocks and tracks erased slots via a skipfield. Insertions reuse erased slots, so element addresses remain stable across insertions and across erasure of other elements. Operations that explicitly compact or reshape blocks may invalidate pointers. This makes `Hive` well-suited for object pools, entity-component systems, particle systems, and workloads that need stable references with frequent insertion and erasure.

Builds on stable Rust by default. Shared, mutable and consuming iterators
process whole blocks in `fold`, including through `for_each` and `map(...).sum()`.
For example, `iter().skip(n).fold(...)` uses `nth` to jump over the prefix
and scans the remaining blocks. Consuming iterators still drop skipped values
in order when needed.

Hive also specializes `try_fold` and thus `try_for_each` when the compiler
supports the `Try` trait. A short circuit leaves the iterator positioned
after the item that stopped the fold.

If you restrict nightly features with Cargo's `-Zallow-features` and the
allowlist excludes `try_trait_v2`, set `HIVE_DISABLE_OPTIMIZED_TRAVERSAL=1`
to disable the `try_fold` override. Block-wise `fold` remains available.

## Getting Started

```toml
[dependencies]
hive = "0.1"
```

```rust
use hive::Hive;

let mut hive = Hive::new();

let a = hive.insert_raw(10);
let b = hive.insert_raw(20);
let c = hive.insert_raw(30);

for i in 0..1_000 {
    hive.insert_raw(i);
}

// Safe address lookup borrows the current occupant from the hive.
assert_eq!(hive.get_raw(a), Some(&10));
assert_eq!(hive.get_raw(b), Some(&20));
assert_eq!(hive.get_raw(c), Some(&30));

// erasure by raw pointer reuses the slot
unsafe { hive.erase_raw(b); }
let reused = hive.insert_raw(40);
assert_eq!(reused, b);
```

See the [examples](./examples/) directory for more complete usage, including an object pool and a safe wrapper API.

## Features

- **Stable addresses** — pointers returned by `insert_raw` and `insert_raw_mut` remain valid until the element is erased or a compaction operation such as `reshape`/`shrink_to_fit` moves elements.
- **O(1) amortized insertion and erasure** — erased slots are immediately reused.
- **Bidirectional iteration** — `iter`, `iter_mut`, and `IntoIterator`.
- **Iterator jumps** — `nth` and `nth_back` skip whole blocks using live counts. Consuming iterators drop skipped values in order when `T` needs destruction.
- **In-place construction** — `insert_with_uninit_raw` and `insert_with_uninit_raw_mut` using `MaybeUninit`.
- **Erased-slot reuse** — an old address can select a replacement. Erased pointers must not be dereferenced.
- **Bulk operations** — `insert_many`, `assign`, `assign_from_iter`, `Extend`, `FromIterator`.
- **Stable sorting** — `sort` and `sort_by` keep occupied slot addresses stable while rearranging their values. A `sort_by` comparator should access elements through its arguments, which may refer to temporary scratch storage.
- **Retain and deduplicate** — `retain`, `unique`, `unique_by`.
- **Group splice** — `splice` transfers compatible source blocks without moving elements.
- **Capacity management** — `reserve`, `trim_capacity`, `trim_capacity_to`, `shrink_to_fit`.
- **Block limits** — configure minimum and maximum block sizes via `BlockCapacityLimits`; reshape at runtime.
- **Checked address lookup** — `get_raw`, `get_raw_mut`, `iter_from_raw` and `iter_mut_from_raw` accept arbitrary raw pointers and return `None` on a miss.
- **`no_std` compatible** — with `default-features = false`.

## Looking up an address from FFI

Given a valid borrow of the hive, pass the foreign pointer directly to
`hive.get_raw(ptr)`. Use the returned reference to access the value. Hive checks
the address against occupied slots without dereferencing the incoming pointer.

A match identifies the current occupant. If you need to authenticate a handle
or detect replacement after slot reuse, check an independent ID or generation.
Foreign code must respect the hive borrow and avoid conflicting access.

## Crate Features

| Feature | Default | Description |
|---|---|---|
| `std` | Yes | Enables `std` support (disabling gives `no_std` + `alloc`) |
| `allocator_api` | No | Unlocks custom allocator support (Rust 1.100+ or nightly) |
| `pin-init` | No | Enables in-place initialization for `Unpin` values in `Hive` and pinned guards in `Pool` and `SyncPool` |

Default builds use the crate's stable-compatible global allocator shim. Enable
`allocator_api` only when you need Rust's `Allocator` trait and custom
allocator constructors:

```sh
cargo +nightly test --features allocator_api
```

## Differences from the C++ API

- `reserve(additional)` follows Rust collection semantics (additional capacity), not C++ total-capacity semantics.
- `splice` returns `Result<(), IncompatibleSplice>` instead of throwing when source block capacities are incompatible with the destination limits.
- No public C++-style iterator handle with ordering comparisons.
- Use `nth` or `nth_back` to skip and yield a value. To measure distance to the end from a live pointer, `iter_from_raw` and `iter_mut_from_raw` compute the remaining length (including that slot) using block counts. Once constructed, the iterator reports `len()` in constant time.
- Range erasure by iterator pair and `merge` are not currently exposed.

## Benchmarks

```sh
cargo bench -p hive-benches --bench comparison
```

Benchmarks compare `Hive` against `Vec`, `VecDeque`, and `LinkedList`.
The unpublished `hive-benches` package keeps benchmark dependencies out of
the library. Add `--features pin-init` to include in-place initializers.

For Gungraun on x86-64 Linux with LLD, use the following command if
Valgrind needs a single read-only segment for symbol resolution:

```sh
RUSTFLAGS="-Clink-arg=-Wl,--no-rosegment" cargo bench -p hive-benches --bench gungraun_comparison
```

## Development

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test
```

Use Rust 1.100+ or nightly for feature combinations that include `allocator_api`:

```sh
cargo +nightly clippy --all-targets --all-features -- -D warnings
cargo +nightly test --all-features
```

## License

Zlib. See [LICENSE.md](LICENSE.md).

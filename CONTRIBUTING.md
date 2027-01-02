# Contributing to `hive`

`hive` is a low-level, `#![no_std]`-capable (`alloc`) Rust container modeled on
`plf::hive` / C++26 `std::hive` (P0447). Its value comes from predictable
slot-address stability, compact group and skipfield invariants, sound `unsafe`
boundaries, and honest engineering trade-offs rather than broad feature sprawl.

Every non-trivial change should make its **trade-offs**, **verification**, and
**performance attribution** explicit and reproducible from a clean checkout.

## Branches and Commits

- **Conventional branch names without vendor prefixes:** Name branches after the
  change category and topic—`feat/<topic>`, `fix/<topic>`, `perf/<topic>`,
  `refactor/<topic>`, `test/<topic>`, `docs/<topic>`, `ci/<topic>`, or
  `bench/<topic>`. Do not prefix branch names with an author handle, AI tool, or
  model vendor (for example, avoid `codex/...`, `claude/...`, `gemini/...`, or
  `agy/...`).
- **Atomic Conventional Commits:** Format commit titles as
  `<type>[optional (scope)]: <imperative summary>` (for example,
  `perf(hive): ...`, `fix(pool): ...`, `test(bench): ...`, `docs: ...`).
  - Keep each commit self-contained so it compiles and passes tests on its own.
  - Separate orthogonal refactors, benchmark-harness updates, and production
    optimizations into distinct commits (or separate PRs when baselines are
    involved).
  - Do not modify `Cargo.lock` unless dependencies intentionally change.

## Low-Level Invariants and Portability

When touching `src/`, preserve the container's core invariants:

1. **Aliasing and pointer provenance:**
   - Mutate linked `Group` headers through raw pointers (`*mut Group`) whenever
     nested helpers can reach the same group, avoiding overlapping `&Group` /
     `&mut Group` references under Stacked Borrows and Tree Borrows.
   - Never dereference untrusted `*const T` inputs in `*_raw` lookup APIs.
     Match addresses against active group ranges first, then re-derive writable
     or readable slot pointers from the owning `Group` allocation.
2. **Unwind, destructor, and re-entrancy safety:**
   - Maintain consistent `len`, `active_count`, `constructed`, `begin`,
     skipfields, and group lists if a user predicate, `T::drop`, or custom
     `Allocator` panics.
   - In `Pool` and `SyncPool`, never invoke user callbacks (`Iterator::next`,
     initializers, or `T::drop`) while `RefCell::borrow_mut()` or
     `Mutex::lock()` is held unless a dedicated drop guard restores invariants
     and releases the borrow/lock on unwind.
   - Avoid `T`-sized stack temporaries on relocation paths (`ptr::copy_nonoverlapping`
     slot-to-slot so multi-megabyte in-place types cannot overflow the stack).
3. **Layout, ABI, and target coverage:**
   - Account for 1-byte (`u8`, cap 255 for 1–2 byte types and ZSTs) vs 2-byte
     (`u16`) skipfields, minimum vacant-slot link strides (`SLOT_SIZE`),
     over-aligned types, 32-bit pointer/alignment layouts (`i686` vs `armv7`),
     and big-endian word-wise skipfield scans (`s390x`).
   - Keep default builds compiling on stable Rust and `#![no_std]`; gate nightly
     capabilities cleanly through `build_probe.rs` and optional features
     (`std`, `allocator_api`, `pin-init`).

## Verification and Validation

Run checks matching the scope of your change before opening or updating a PR.
All validation commands reported in a PR must be self-contained and reproducible
from a clean checkout.

### 1. Formatting, lints, docs, and feature matrix

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo clippy --workspace --all-targets --no-default-features -- -D warnings
cargo clippy --workspace --all-targets --no-default-features --features pin-init -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features
cargo +stable test --locked --all-features
cargo test --all-features
cargo test --no-default-features --features pin-init
cargo check --locked --lib --no-default-features --target thumbv7em-none-eabi
```

### 2. Miri (`unsafe`, memory layout, borrowing, or drop paths)

Exercise both Stacked Borrows and Tree Borrows, and cover distinct target
layouts when changing group layout, pointer arithmetic, or skipfield word scans
(see [`.github/workflows/rust.yml`](.github/workflows/rust.yml)):

```sh
cargo miri test --features allocator_api,pin-init
MIRIFLAGS="-Zmiri-tree-borrows" cargo miri test --features allocator_api,pin-init \
  --test group_layout --test address_lookup --test stable_access --test pinned
```

For layout or word-scan changes, also test `--target i686-unknown-linux-gnu`,
`--target armv7-unknown-linux-gnueabihf`, and
`--target s390x-unknown-linux-gnu`.

### 3. Performance changes and attribution

Performance claims require **mechanism and attribution**, not just a single
wall-clock number. Follow [`benches/README.md`](benches/README.md) and
[`benches/STUDY.md`](benches/STUDY.md):

- **Pair base and candidate in the same session:** Compare committed revisions
  with `python3 -B benches/compare.py <base> <candidate> ...` (always pass `-B`
  so Python never writes `__pycache__` into `benches/`).
- **Separate work from timing:** Report what deterministic work changed
  (allocator calls, requested/peak/scratch bytes, retained capacity, lookup or
  structural counters, and simulated Callgrind events where applicable)
  alongside native paired ratios and same-binary `A/A` control ranges.
- **Investigate codegen and layout sensitivity:** Microbenchmarks of tight loops
  can shift substantially due to caller inlining, ABI return conventions
  (`Scalar` / `ScalarPair` vs memory `sret`), or basic-block alignment. When
  results reverse across callers, platforms, or isolated-vs-cycle workloads,
  use `--vary noinline,align=5 --inspect` and examine disassembly before making
  design or merge decisions.
- **Keep the benchmark suite self-verifying:** When modifying `benches/`,
  preserve dual-revision work-hook compatibility (failing explicitly on unknown
  signatures rather than silently reporting zero), pin historical baseline
  commits before changing files hashed by `compare.harness()`, and run:

  ```sh
  cargo test --locked -p hive-benches --all-targets
  python3 -B -X warn_default_encoding -W error::EncodingWarning benches/test_compare.py
  ```

## Pull Requests and Issue Notes

- State the motivation, trade-offs (including cases that do *not* improve or pay
  extra memory/complexity), exact commit SHAs compared, toolchain/LLVM version,
  target/CPU, and reproduction commands.
- Keep temporary diagnostic binaries, scratch scripts, and benchmark output
  folders inside gitignored `target/`, leaving the tracked tree clean.
- Never include machine-local links (`file://`) or tool/editor-specific URIs in
  commits, PR descriptions, or issue comments.

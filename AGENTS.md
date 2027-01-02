# Agent Development Guidelines

Follow [`CONTRIBUTING.md`](CONTRIBUTING.md) as the canonical engineering and
verification guide for this repository. `hive` is a `#![no_std]`-capable low-level
collection where subtle aliasing, drop-order, ABI, and microarchitectural
trade-offs matter more than surface features.

## Workflow Rules

1. **Vendor-free conventional branches:** Create branches named
   `<type>/<short-topic>` (`feat/`, `fix/`, `perf/`, `refactor/`, `test/`,
   `docs/`, `ci/`, `bench/`). Never use vendor, harness, or model prefixes
   (`codex/`, `claude/`, `gemini/`, `agy/`).
2. **Atomic Conventional Commits:** Use `<type>[optional (scope)]: <summary>`
   (e.g., `perf(hive): ...`, `fix(pool): ...`, `test(bench): ...`, `docs: ...`).
   Every commit must build and pass tests independently; keep orthogonal
   refactors and benchmark-harness changes separate from library optimizations,
   and leave `Cargo.lock` untouched unless dependencies intentionally change.
3. **Clean working tree & scratch isolation:** Put ad-hoc scripts, assembly
   dumps, and benchmark outputs under gitignored `target/`. Always invoke Python
   with `-B` (`python3 -B ...`) so `__pycache__` is never created under
   `benches/`. Never emit `file://` or editor/harness-specific URIs in Git
   commits, PRs, or GitHub comments.

## Soundness and Portability Checklist

- **Provenance & borrows:** Access linked `Group` metadata via raw `*mut Group`
  when helpers may re-enter the same group; never dereference caller-supplied
  `*const T` in `*_raw` lookups and always re-derive slot pointers from the
  matched `Group` allocation.
- **Unwind & re-entrancy:** Preserve container invariants across panicking
  predicates, `T::drop`, and `Allocator` methods; never hold `Pool` `RefCell`
  borrows or `SyncPool` `Mutex` locks across user callbacks or `T::drop`
  without unwind-safe release; avoid `T`-sized stack temporaries when moving
  slots.
- **Targets & features:** Respect compact `u8` (<= 255 slots) vs `u16`
  skipfields, ZST link strides, over-aligned types, 32-bit targets (`i686`,
  `armv7`), big-endian word scans (`s390x`), stable Rust compilation, and
  `--no-default-features` / `pin-init` / `allocator_api` feature combinations.

## Self-Contained Verification and Attribution

- **Code & doc changes:** Run `cargo fmt --all --check`, feature-matrix
  `cargo clippy --workspace --all-targets ... -- -D warnings`,
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features`, and
  `cargo +stable test --locked --all-features` + nightly feature-matrix tests
  (see [`CONTRIBUTING.md`](CONTRIBUTING.md#verification-and-validation)).
- **`unsafe`, layout, borrowing, or drop changes:** Run `cargo miri test` under
  both default Stacked Borrows and `MIRIFLAGS="-Zmiri-tree-borrows"`, plus
  cross-target Miri (`i686`, `armv7`, `s390x`) when layout or word-scan code is
  affected.
- **Performance & benchmark changes:** Pair committed `base` and `candidate`
  revisions in the same session via `python3 -B benches/compare.py` (see
  [`benches/README.md`](benches/README.md)). Report deterministic work and
  allocation deltas alongside paired timing ratios and `A/A` controls, use
  `--vary noinline,align=5 --inspect` to separate codegen/placement artifacts
  from algorithmic wins or regressions, and verify
  `cargo test --locked -p hive-benches --all-targets` and
  `python3 -B -X warn_default_encoding -W error::EncodingWarning benches/test_compare.py`.

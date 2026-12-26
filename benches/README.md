# Comparing Hive revisions

Run from the repository root with Git, Python 3.10+ and the Rust toolchain installed.
For a clean-checkout smoke test of the post-#54 baseline, use a new output directory.

```sh
python3 benches/compare.py 482142a 482142a --quick --rounds 2 --out target/control
```

For a comparison of two **committed** revisions, use the same command without
`--quick`. On Windows use `python` in place of `python3`. Select a toolchain with
`RUSTUP_TOOLCHAIN` and optionally pass a logical CPU number with `--cpu`.

```sh
python3 benches/compare.py origin/main HEAD --out target/comparison
```

The runner exports both revisions under the system temporary directory outside
the checkout. Set `TMPDIR` to an external directory if needed. Cargo and rustup
can still read configuration from the snapshots, their shared ancestors and
your user settings. The runner normalizes CRLF to LF before hashing and overlaying
the same local benchmark sources on each revision, then builds the bench profile with
`--locked` and default features. Both commits must support the harness API and
workspace layout. Uncommitted library edits are excluded. Save any local
harness edits needed to reproduce the recorded SHA-256. Each benchmark build
records Cargo's target, the full `rustc -vV` output from its compiler and wrappers,
and the ordered arguments in `CARGO_ENCODED_RUSTFLAGS`. This includes flags
selected by each snapshot's `.cargo/config.toml`. If any of these differ, the
runner writes both records to `build-mismatch.json` and stops before profiling
or timing. The report also records the caller's Hive build switches, compiler
wrappers, bootstrap and target overrides. Keep other Cargo settings such as
profile overrides consistent.

The runner copies the compiler probe into each benchmark package. This keeps
the library build logic at its own revision, including on older commits without
the shared probe. The benchmark library and allocation executable check for
the `allocator_api` gate because workspace builds can enable Hive's standard
allocator types through Cargo feature unification.

On older nightlies, Cargo's own `-Zallow-features` restriction is invisible to
the probe. For a restricted build using Hive's default allocator polyfill,
disable the benchmark gate and optional traversal features explicitly.

```sh
HIVE_DISABLE_BENCH_ALLOCATOR_GATE=1 HIVE_DISABLE_OPTIMIZED_TRAVERSAL=1 \
  cargo +nightly-2026-08-27 -Zallow-features= check --locked -p hive-benches --lib --bin allocations
```

Leave the benchmark gate enabled when using `hive/allocator_api` on a nightly
that still requires that feature.

## Reading the results

- `report.md` summarizes time per operation, paired ratios and peak scratch
  bytes. A ratio below 1 means less time. Ranges span observed process pairs
  and are not confidence intervals.
- `comparison.json` includes revision and harness identifiers, host, compiler,
  flags, features, workload sizes, allocations, throughput, per-round timings
  and optional simulated events. The `rustflags.base` and `rustflags.candidate`
  arrays preserve Cargo's argument boundaries and order. Each round has a directory per process with
  the Criterion log and raw `operations/<case>/new/sample.json` files.
- Odd rounds run baseline then candidate. Even rounds run candidate then
  baseline. The **same baseline executable** runs again as a control, last in
  rounds 1 and 2, first in rounds 3 and 4. The cycle repeats every four rounds.
  Use a multiple of four to balance early and late controls. A two-round smoke
  test always runs the control last. The control/base range includes process
  noise and position effects. It cannot diagnose code placement. The candidate
  is built separately even when both revisions are identical.
- The runner selects the first available CPU on Linux and Windows unless
  overridden. Other platforms run unpinned. Each process warms up every case.
  By default four rounds use 20 samples, 0.5 s warm-up and a 1 s measurement
  target per case. Quick mode uses 10 samples, 50 ms and 100 ms respectively.
  Use quick mode to check the harness, not to make merge decisions.
- Each process estimate divides total measured nanoseconds by total completed
  operations across its samples. Reported means are geometric across rounds.
  Check absolute values, paired ratios and controls together. Investigate
  changes that switch direction across callers or builds.

## Operations

Criterion and Gungraun run the same one-shot batch. Inputs start full with
fixed group limits and deterministic `u64` values from the recorded seed.
Setup, checksum or final-state validation, and disposal happen outside the
measurement. A batch has one timing interval, including the dispatch and
optimization barriers at its boundaries.

| Case | Input | Unit |
| --- | --- | --- |
| `reverse_*` | 64, 128, 256 or 512 groups of 4 | Erase one slot in reverse order |
| `forward_512` | 512 groups of 4 | Erase one slot in forward order |
| `retain_half` | 32 groups of 256 | Visit one value, keeping even values |
| `read` | 32 groups of 256 | Read one pointer into a wrapping sum |
| `erase_insert` | Every tenth value of 8,192 | One erase and one later insertion |
| `mixed` | First half of 8,192 | One erase immediately followed by insertion |

The separate `element_access` group uses 4,096 values. Compare growth from
empty with insertion after reservation. Each insertion result is observable.
Raw and handle read pairs share their live values. Erasure excludes input
vector creation and deallocation. The default handle cases call `.unwrap()`
and the `_checked` controls use `assert!(result.is_ok())`.

```sh
cargo bench --locked -p hive-benches --bench comparison -- element_access
cargo bench --locked -p hive-benches --bench operations
cargo run --locked --profile bench -p hive-benches --bin allocations
```

## Allocation accounting

The single-threaded allocation executable forwards Hive requests through
`Global` to `System`. Each request is counted once. Setup counts only Hive
storage, excluding harness vectors and batch storage. During the operation,
other global requests count as scratch. The current workloads have no
element-owned allocations. A successful resize counts as a free and a new
request for its full size. Peaks track live requested bytes including the
initial storage for `peak_live`, and temporary global storage alone for
`scratch_peak`. They exclude allocator overhead and internal resize copies.
Capacity is measured in retained slots. Neither requested bytes nor capacity
measures memory traffic or resident memory.

## Optional Linux profiles

Install Valgrind with matching debug symbols and the runner matching
`Cargo.lock`. On x86-64 Linux with LLD, use `-Clink-arg=-Wl,--no-rosegment`
in `RUSTFLAGS` if Valgrind needs it. The flags apply to both revisions and
their native measurements.

```sh
cargo install --locked gungraun-runner --version 0.19.0
python3 benches/compare.py origin/main HEAD --callgrind --out target/profile
```

The runner keeps raw profiles and reports **simulated** Callgrind instructions
(`Ir`), conditional plus indirect branches (`Bc + Bi`), data reads (`Dr`) and
writes (`Dw`) per operation. Missing profiles or events fail the requested
profile run. Omit `--callgrind` for independent native timings and allocation
measurements. The separate Gungraun `hive_end_to_end` group includes container
construction and population. Destruction of returned objects occurs outside
the profiled function.

CI checks correctness and accounting. Wall-clock changes never gate CI.

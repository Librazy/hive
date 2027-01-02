# Comparing Hive revisions

Use the opt-in `--study` workloads for the [consolidated Phase 2 baseline index](results/README.md),
[#17 scanner study](STUDY.md), [#39/#46 erasure and filtering baselines](results/39-46/README.md),
[pool guard cycles](#pool-guard-cycles), [#45 pool release and contention](results/45/README.md),
[#47 group layout](results/47/README.md) and
[#48 reshape and splice](#reshape-and-splice) ([historical baseline](results/48/README.md)).
The commands below run the original 21 cases.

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
the same local benchmark sources on each revision, then builds the release profile with
`--locked` and default features. Both commits must support the harness API and
workspace layout. Uncommitted library edits are excluded. Save any local
harness edits needed to reproduce the recorded SHA-256. Each benchmark build
records Cargo's target, the full `rustc -vV` output from its compiler and wrappers,
and the ordered arguments in `CARGO_ENCODED_RUSTFLAGS`. This includes flags
selected by each snapshot's `.cargo/config.toml`. Each build records Cargo's
version, target features reported by rustc, the archived `Cargo.lock` SHA-256
and effective profiles for Hive, the benchmark library, the timing executable
and the allocation probe. Profiles combine Cargo artifact data with optimization,
LTO, bitcode, codegen-unit and related switches from verbose rustc commands.
Each target records whether incremental compilation is enabled. Its temporary
cache path is excluded from profile comparisons.
Absent switches use compiler defaults. If these records differ, the
runner writes both records to `build-mismatch.json` and stops before profiling
or timing. The report also records the caller's Hive build switches, compiler
wrappers, bootstrap and target overrides. Use `--profile bench` for the previous
profile with debug info. Keep other settings such as linker configuration
consistent. Historical revisions need compatible dependencies. The runner
never rewrites archived lockfiles to accommodate a newer harness.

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
  arrays preserve Cargo's argument boundaries and order. For Criterion benchmarks each round has a directory per process with
  the Criterion log and raw `operations/<case>/new/sample.json` files. Keep the
  output directory while investigating an active comparison; raw run folders are
  disposable once the paired summary or checked-in CSVs are recorded, because
  deterministic counts and profiles are reproducible from the pinned revisions
  and wall-clock comparisons must pair base and candidate in the same session.
- Odd rounds run baseline then candidate. Even rounds run candidate then
  baseline. The **same baseline executable** runs again as a control, last in
  rounds 1 and 2, first in rounds 3 and 4. The cycle repeats every four rounds.
  Use a multiple of four to balance early and late controls. A two-round smoke
  test always runs the control last. The control/base range includes process
  noise and position effects. It cannot diagnose code placement. The candidate
  is built separately even when both revisions are identical.
- The runner selects the first available CPU on Linux and Windows unless
  overridden. The `--study contention` suite keeps the allowed CPU set or
  takes `--cpus` and reports wall time with worker counts in `workloads`.
  It omits allocation and event counters. Other platforms run unpinned.
  Each process warms up every case.
  By default four Criterion rounds use 20 samples, 0.5 s warm-up and a 1 s measurement
  target per case. Quick mode uses 10 samples, 50 ms and 100 ms respectively.
  Use quick mode to check the harness, not to make merge decisions.
- Each process estimate divides total measured nanoseconds by total completed
  operations across its samples. Reported means are geometric across rounds.
  Check absolute values, paired ratios and controls together. Investigate
  changes that switch direction across callers or builds.

## Reshape and splice

Run `--study blocks` with the same checkout of the harness for both revisions.
The 30 cases use three timing windows.

- `reshape_*` times one reshape of 64 groups. Setup joins dense groups, then
  uses a single `retain` pass for the cases with holes. This keeps the
  fragmented splice path out of setup. Older implementations walked the
  growing erasure list on every fragmented splice, warming the group headers
  just before the timed scan. The work probe rejects such scans during setup.
- `splice_reshape_dense` and `splice_reshape_holes` time **one batch** of 64
  splices followed by one compatible reshape. Each prepared source has
  128 slots. The fragmented case removes every eighth value before timing.
  Compare with `reshape_all_dense_full` and `reshape_all_holes_full` for the
  same live values and capacity. The combined window includes any effect
  the splices have on the following scan.
- The other `splice_*` cases report time **per splice** across 1,024–8,192
  groups, including controls for source reserves and multi-group sources.

```sh
python3 benches/compare.py origin/main HEAD --study blocks --rounds 4 \
  --cases reshape_all_dense_full,reshape_all_holes_full,reshape_all_holes_partial,splice_reshape_dense,splice_reshape_holes \
  --out target/blocks
```

The [historical #75 baseline](results/48/README.md) uses the earlier setup.
Use its pinned harness to reproduce those timings. Rerun both revisions with
the current harness when evaluating changes.

## Pool guard cycles

Use `--study cycles` to compare work done between guard construction and
`Vec::push`, including the cost of storing and releasing the guards.

```sh
python3 benches/compare.py origin/main HEAD --study cycles --rounds 8 --out target/cycles
```

The 12 cases combine `pool` or single-threaded `sync`, one of the three
fill loops below, and `forward` or `random` clear order. Select exact names
with e.g. `--cases pool_push_forward,pool_update_random`.

- `push` inserts successive integers and immediately stores each guard.
- `read` consumes the same value with `black_box(*guard)` before the push.
- `update` inserts precomputed prices, applies a 10% discount for prices
  of at least 10,000 and sums the adjusted values before storing the guards.
  Only the price slice and batch total need barriers for this computation.
  The guard itself stays visible to the optimizer.

Each case reuses a vector and a pool of 100 groups of 1,000 plain `u64`
values. One untimed pass grows the pool and checks the stored values.
The [cycle executable](cycles.rs) then times complete passes for at least
250 ms per case (25 ms with `--quick`). It uses its own phase clock instead
of Criterion so each fill, optional shuffle (seed `0x520067`) and clear
comes from the same pass. The update loop checks its total on every pass.
The executable verifies the empty pool and retained capacity after timing.

Each process saves aggregate nanoseconds and pass counts in `cycles.csv`.
In `comparison.json`, each round records ns/guard under the case name for
the total and suffixes `.fill`, `.shuffle` and `.clear` for the phases.
The report takes geometric means of process estimates, so the phase means
may not add up to the mean total. Forward cases skip the shuffle.
The suite reports guard sizes and elapsed time only. Use `--study pool`
for isolated release and allocation counts, or `--study contention` for
worker threads.

## Sensitivity across builds

Start with the release profile and default target on each machine.
Check for local environment or Cargo overrides before calling this a default
build. Pin the primary toolchain with `RUSTUP_TOOLCHAIN`. A targeted run uses
the same two SHAs and inputs for each build.

```sh
python3 benches/compare.py origin/main HEAD --quick --rounds 4 \
  --cases clear_owned,traverse_owned,cycle_owned,particles_random \
  --vary noinline,align=5 --inspect --out target/sensitivity
```

Each variant changes one factor relative to the primary run. Select only those
relevant to the hypothesis. Drop `--quick` for a confirmation run.

| Option in `--vary` | Change |
| --- | --- |
| `native` | Append `-Ctarget-cpu=native` to the primary build's effective flags |
| `opt=2`, `opt=3`, `opt=s`, `opt=z` | Set the selected Cargo profile's optimization level |
| `lto=thin`, `lto=fat` | Set the selected Cargo profile's LTO mode |
| `toolchain=1.100.1`, `toolchain=nightly-2026-08-27` | Select an installed, pinned rustup toolchain |
| `noinline` | Mark `Batch::run` with `#[inline(never)]` in the harness |
| `align=3` through `align=6` | Pass LLVM's diagnostic `-align-all-blocks=N` (2 to the N bytes) |

Check the recorded settings. Explicit `RUSTC`, wrappers or `-C` flags can
override Cargo and rustup choices. A normal build can already leave a call
out of line. Inspect the generated code before attributing a change to inlining.

Each build directory contains its own paired report and raw data.
`builds` in `comparison.json` records executable SHA-256 and file size.
Each round reuses the corresponding executable. Build variants compile
fresh copies. A different file digest alone does not establish a layout
change. With `--inspect`, compare the saved binaries in `inspect-base` and
`inspect-candidate`. When LLVM or GNU objdump is available, `assembly.txt`
includes sections, symbols and disassembly. Check the actual loop, its
address modulo the alignment, byte span, branches and inlined callees.
File size includes non-code sections.

The top-level `report.md` and `sensitivity.json` flag sign changes across
builds, smaller relative slowdowns accompanied by slower baselines, and
isolated results that run opposite to a whole cycle. These are prompts for
investigation, even for ratios near one. Look at absolute times and A/A
ranges first. Keep each host's results separate. The
[#17 inlining experiment](https://github.com/Librazy/hive/pull/17#issuecomment-7907408794)
shifted a dense slowdown between element types. In the
[dense skip_sum comparison](https://github.com/Librazy/hive/pull/17#issuecomment-8004103686),
alignment narrowed the gap by slowing the baseline. Diagnostic alignment
is never enabled in production.

### Example control run

This smoke run compared `482142a` with `2945bfe` on Windows 11, i9-12900KF,
logical CPU 8, nightly-2026-12-26, release profile and default target.
The two revisions have identical Hive sources under `src/`. The harness
at measurement time had SHA-256 prefix `be6d0a3550cb`. AMD and Apple
Silicon were untested. Other activity on the host can affect these results.

```sh
python3 benches/compare.py 482142a 2945bfe --quick --rounds 4 --cpu 8 \
  --cases clear_owned,traverse_owned,cycle_owned,particles_periodic,particles_random,particles_clustered \
  --vary noinline,align=5 --inspect --out target/example
```

| Case | Build | Base ns | Candidate ns | Paired ratio [range] | A/A range |
| --- | --- | ---: | ---: | ---: | ---: |
| Clear one box | Default | 9.939 | 10.018 | 1.008 [0.877, 1.151] | 0.994–1.008 |
| Clear one box | No inline | 10.004 | 9.622 | 0.962 [0.869, 1.016] | 0.991–1.053 |
| Clear one box | Align 32 B | 9.776 | 10.230 | 1.046 [0.954, 1.287] | 0.975–1.028 |
| Whole boxed cycle | Default | 92,317 | 90,510 | 0.980 [0.923, 1.006] | 0.920–1.023 |
| Whole boxed cycle | No inline | 93,680 | 91,357 | 0.975 [0.910, 1.009] | 0.922–1.023 |
| Whole boxed cycle | Align 32 B | 94,108 | 93,080 | 0.989 [0.961, 1.004] | 0.967–1.156 |

The default run suggests slower clear yet faster whole cycles. All six
paired ranges include parity. Extracting the saved executables' `.text`
sections with GNU objcopy showed identical code for both revisions and
both default and no-inline builds (2,232,664 bytes, SHA-256 prefix
`490d761faa44e08c`). Alignment changed the section to 3,370,264 bytes
(`689eb53c2d884ad6`) on both sides. The clear reversal between default
and no-inline builds therefore cannot be attributed to a changed instruction
sequence. Before acting on an apparent tradeoff, repeat with longer runs
and a different caller or host.

## Operations

Criterion and Gungraun run the same one-shot batch. Inputs use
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
| `particles_{periodic,random,clustered}` | 1,024 stable handles, 16 frames | One frame, including amortized initial population and final scan |
| `clear_*` | 2,048 live values | One element cleared |
| `traverse_*` | 2,048 live values | One element read |
| `cycle_*` | 2,048 reserved slots | One complete fill, checksum, clear and refill |

Each particle session starts with reserved storage. The schedule is generated
before timing. Each frame erases 128 handles, updates the 896 survivors through
their handles and fills the vacancies. The periodic pattern rotates every
eighth index, the seeded random pattern samples without replacement and the
clustered pattern rotates a consecutive block. The session finishes with a Hive
traversal. Verification compares the checksum and surviving values with an
independent vector model outside the timer.

The reuse cases compare `plain` integers, `cheap` destructors that expose the
value to an optimization barrier, and `owned` boxed integers. The isolated
clear and traversal start full. A cycle starts empty, fills reserved storage
twice and leaves the second fill live. Final destruction is outside the timer.
Compare ratios across the three phases because their units differ.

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
`Global` to `System`. Each request is counted once. Setup tracks Hive storage
and element-owned boxes separately, excluding harness vectors and batch
storage. `payload_setup` records live payload bytes at entry. The probe carries
this balance through clear and reports payload calls, frees, requested bytes
and peak separately. Other global requests during the operation count as
scratch. A successful resize counts as a free and a new
request for its full size. `peak_live` starts with the Hive and payload bytes
still live at batch entry. It excludes transient setup peaks. `scratch_peak`
tracks temporary global storage alone. Both exclude allocator overhead and
internal resize copies.
Capacity is measured in retained slots. Neither requested bytes nor capacity
measures memory traffic or resident memory.

## Optional native counters

Add `--counters` to request Linux perf user-space cycles, retired instructions,
branch misses and cache misses in a separate pass. The runner selects the same
CPU as the timed processes. After warm-up, the operations executable uses
perf control FIFOs to enable and disable counting around 16 prepared batches.
Counts per unit include user-space control overhead. Very short batches
can be dominated by this overhead. Check the perf logs for scaling and
unavailable events. On hybrid CPUs the parser keeps the numeric reading when
the other PMU reports no count. If no PMU reports a number, the report shows
each distinct status in alphabetical order. If multiple PMUs report scaled counts for the
same event, the report marks it unavailable and leaves the readings in the log.
Unsupported hosts or missing events are marked explicitly.
Native counts, simulated events and allocation records have separate fields.
`--cases` filters native timings and counters. Allocation probes cover the
full suite. With `--study`, Callgrind profiles only the selected cases.
The original 21 cases always run together under Gungraun.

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

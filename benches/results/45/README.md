# Pool guard release and contention

[Issue #45](https://github.com/Librazy/hive/issues/45) proposes retaining
slot coordinates in each guard. **Random release is worth investigating.**
With 4,096 guards, raising the group count from 64 to 512 increased address
checks per release from 31.89 to 226.16. Forward release needed only one
check throughout. Keep forward throughput and guard size as regression
controls when evaluating the proposed change.

This is the [#69](https://github.com/Librazy/hive/issues/69) baseline before
[#39](https://github.com/Librazy/hive/issues/39) changes group lookup.
Both builds use the same post-#54 revision. No optimization was measured.

## Single-thread release

Each operation drops one previously inserted guard. Cases use full groups
of fixed capacity. For each of 64, 128, 256 and 512 groups, one sweep keeps
four slots per group and the other keeps 4,096 guards total. Both pool
types and all three payloads run in all four orders. Six more cases shuffle
100,000 guards across 100 groups of 1,000. The [198 batch records](counts.csv)
include setup, release, capacity, destructor and address check counts.
[Process estimates](rounds.csv) cover selected cases. Times below are
geometric means of the four Windows base processes in ns/release.
Ir is simulated Linux instructions per release.

### Random order with plain `u64`

| Groups | Checks at 4 slots | Pool ns | SyncPool ns | Checks at 4,096 guards | Pool ns | Pool Ir at 4,096 guards |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 64 | 26.10 | 66.28 | 68.56 | 31.89 | 67.63 | 325 |
| 128 | 53.34 | 92.53 | 98.91 | 62.46 | 100.17 | 550 |
| 256 | 104.50 | 148.16 | 159.80 | 120.39 | 166.89 | 982 |
| 512 | 203.43 | 254.92 | 268.49 | 226.16 | 289.05 | 1,789 |

### Order and payload at 512 groups of four

| Order | Checks/release | Pool plain | Pool cheap | Pool owned | SyncPool plain | SyncPool cheap | SyncPool owned |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Forward | 1.000 | 3.95 | 4.20 | 12.84 | 14.72 | 26.19 | 35.57 |
| Reverse | 64.875 | 85.72 | 84.70 | 98.68 | 88.96 | 96.86 | 109.83 |
| Alternate | 17.062 | 23.32 | 24.26 | 32.61 | 32.74 | 42.83 | 51.46 |
| Random | 203.430 | 254.92 | 257.01 | 285.20 | 268.49 | 275.48 | 291.21 |

Forward and reverse follow insertion order in opposite directions.
Alternate drains odd-numbered groups in ascending order, then even groups,
counting from zero. Random uses a Fisher–Yates shuffle with seed `0x520067`.
The same permutation applies to each payload and pool type at equal size.

Both [guard drops](../../../src/pool.rs) eventually call
[`release_slot_without_drop`](../../../src/hive.rs). The lookup first tries
a hint and can walk the group list. With reverse order, the measured total
is `N + G * (G - 1) / 2` address checks for N guards and G groups. Changing
the order changes locality and when groups empty. A check counts one call
to `Group::contains_address`, including hint probes. It does not measure
mutex wait time.

### Random order with 100,000 guards

| Payload | Pool ns | Pool M releases/s | SyncPool ns | SyncPool M releases/s |
| --- | ---: | ---: | ---: | ---: |
| Plain | 74.75 | 13.38 | 78.67 | 12.71 |
| Cheap destructor | 77.75 | 12.86 | 83.70 | 11.95 |
| Owned box | 107.70 | 9.28 | 121.10 | 8.26 |

All six batches averaged 50.524 address checks per guard. Both guard types
occupied 16 bytes on these targets, or 1.6 MB for 100,000 guards before any
vector spare capacity. Each pool retained all 100,000 slots. Hive requested
1,005,000 bytes in setup. The owned case also freed 100,000 boxed `u64`
values totaling 800,000 requested bytes. The cheap destructor passes a
`u64` to `black_box`. Plain values have no destructor.

Timing excludes pool creation, insertion, ordering, vector disposal, result
checks and pool teardown. The allocation probe separately tracks Hive and
payload requests. Setup excludes guard vectors and the shared ownership
allocation. No measured release batch requested Hive or scratch allocations.
The runner counts work in a separate instrumented snapshot build and checks
the original timing executable's hash. On a new revision, check the
instrumentation sites in [study.py](../../study.py) if lookup changes.
Keep an equivalent group probe counter if the search moves.

## SyncPool contention

All cases share one pool of 100,000 guards. Each worker gets an equal
contiguous part of the ordered guard vector. Threads start and meet at
a barrier after distribution. The parent sends the barrier only after every
worker has started. If a launch fails, the waiting workers exit without
consuming their inputs. Wall time runs from the earliest worker
start after the barrier to the last release, including scheduling skew,
mutex waits, destructors and guard reference count updates. Forward order
is local to each worker. Interleaving is scheduler-dependent. Workers share
the process mask of logical CPUs 2, 4, 6 and 8. There is no per-thread
pinning or assumption about physical cores.

| Payload and order | 1 worker M releases/s | 2 workers | 4 workers | 4 workers ns/release | 4 workers control/base range |
| --- | ---: | ---: | ---: | ---: | ---: |
| Plain forward | 68.03 | 15.33 | 11.17 | 89.49 | 0.946–1.134 |
| Plain random | 12.59 | 6.08 | 5.27 | 189.69 | 0.943–1.023 |
| Cheap random | 12.15 | 5.03 | 3.72 | 269.02 | 1.006–1.084 |
| Owned random | 9.07 | 3.13 | 2.49 | 401.27 | 0.973–1.046 |

Aggregate throughput fell with more workers, even for forward release.
Plain `SyncPooled` takes the lock once. With a destructor it takes the lock
before removal and again after dropping the value outside the lock.
The worker experiment includes that synchronization and any allocator
contention. It cannot isolate the cost of the search. The thread-local
allocation meter is disabled for this suite. Worker counts and guard sizes
come from an inventory pass. The harness also supports cheap and owned
forward cases for all three worker counts.

## Controls and reproduction

- Both inputs are `482142abde507fe91904c3ee855230f289181ae1`, with default
  features, system allocator and default target ISA. Harness SHA-256 is
  `d20b3095e5e63b8e53452fdf1ced82bb821021c42da86db0965802cace11a54f`.
- Intel Core i9-12900KF, Windows 11 x86-64 MSVC, release profile,
  nightly-2026-12-26, LLVM 23.1.8. Isolated cases use logical CPU 8.
  All six Windows executables had identical PE `.text` section bytes
  (SHA-256 of the raw section including padding
  `62dfa8ecd5eada1ec3703d99ff698088f3c186a853600236484c9c2e1c73ccb7`).
- Same host under WSL2, Linux x86-64 GNU, bench profile,
  nightly-2026-08-27, LLVM 23.1.0. Both builds matched on all 22 Callgrind
  cases. Blank event columns mean unprofiled. The two Linux timing rounds
  used guest CPU 16. Host and guest activity overlapped. Linux control
  ratios ranged from 0.292 to 2.000. Use that run for simulated events.
- Each [paired round](../../README.md) runs two independent builds of the
  same source and repeats the base executable as a control. The CSV stores
  ns/release for each process. Zero workers means the calling thread.
  Across Windows cases, control/base spanned 0.801–1.336 for single-thread
  release and 0.796–1.213 for workers. Independent build/base spanned
  0.762–1.341 for plain and 100,000-guard runs, 0.855–1.113 for the
  additional destructor runs, and 0.791–1.236 for workers.
  These are observed ranges across short runs with background activity. Repeat without `--quick`
  on an idle machine before drawing conclusions about small differences.
  Native hardware counters, other physical CPUs and end-to-end insertion
  plus release costs remain untested.

To reproduce the recorded harness, use a checkout of
`e6254255f347036c27970cd87a96795e0f031367` (merged #73).
From the repository root, use a fresh output path for each run. On Windows
with PowerShell, use the following commands.

```powershell
$env:RUSTUP_TOOLCHAIN = "nightly-2026-12-26"
$rows = Import-Csv benches/results/45/rounds.csv
foreach ($run in "single", "payload", "workers") {
    $cases = ($rows | Where-Object { $_.run -eq $run -and $_.round -eq "1" }).case -join ","
    $options = @("--study", "pool", "--cpu", "8")
    if ($run -eq "workers") { $options = @("--study", "contention", "--cpus", "2,4,6,8") }
    python -B benches/compare.py 482142a 482142a @options --quick --rounds 4 --inspect --cases $cases --out "target/repeat-$run"
    if ($LASTEXITCODE) { throw "Benchmark failed for $run" }
}
```

On Linux with Valgrind and matching debug symbols, adjust the CPU numbers
to the available set.

```sh
export RUSTUP_TOOLCHAIN=nightly-2026-08-27
export RUSTFLAGS=-Clink-arg=-Wl,--no-rosegment
cases=$(python3 -c 'import csv
with open("benches/results/45/rounds.csv", encoding="utf-8") as f:
    print(",".join(r["case"] for r in csv.DictReader(f)
                   if r["run"] == "linux" and r["round"] == "1"))')
taskset -c 16-23 python3 -B benches/compare.py 482142a 482142a --study pool \
  --profile bench --callgrind --quick --rounds 2 --cpu 16 --cases "$cases" \
  --out target/repeat-linux
```

Omit `--cases` to run all 198 isolated or all 18 worker cases. For future
changes, pass two committed revisions to the same runner. Keep the raw
`comparison.json`, Criterion `new/sample.json` files and Callgrind `.out`
files with each run. CI exercises the workloads without timing thresholds.

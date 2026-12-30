# Erasure and filtering baselines

This supplement to [#69](https://github.com/Librazy/hive/issues/69) measures
the same [post-#54 implementation](https://github.com/Librazy/hive/commit/482142abde507fe91904c3ee855230f289181ae1)
in two independent builds per platform. It sets regression controls for
[#39](https://github.com/Librazy/hive/issues/39) and
[#46](https://github.com/Librazy/hive/issues/46). The original
[scanner study](../69/README.md) retains its own 255-case inventory.

- Removing the first slot from each of 8,192 groups took **33,566,719
  address checks in reverse** against **16,383 forward**.
  Reversing the slots in pairs of groups behaved differently. Those batches
  emptied all groups in just 36,864 checks.
- With 200,000 elements, default growth produced 786 groups for `u8`
  and `u16` and 32 for `u32`. Fixing capacity at 255 slots gave all
  three widths **78,189,988 checks** for the same random permutation.
- Rejecting one million `u32` values with `retain` made **19 global
  scratch requests**, totaling **16,777,184 bytes** and peaking at
  **8 MiB**. The Hive allocator made no requests inside the filter.

[Batch counts](counts.csv) contain all 427 allocation and structural
records. The four simulated events for both Linux builds are per operation.
Blank event fields indicate cases outside the 112-case timing selection.
[Process measurements](rounds.csv) give nanoseconds per operation for each
base, candidate and repeated-base control. The `order` column records
execution order. Below, time
is the geometric mean of base processes with the observed range in
brackets. Ir is simulated Linux instructions per operation. Units for
time vary by table. The two environments share one physical host.

## Erasure order and group count

Each group holds four `u32` values. The first two orders erase one slot
per group. `alternate` empties odd groups and `batches` empties both
groups in each pair in reverse slot order. Compare whole batches across
group counts within an order. The number of erasures differs across orders.

| Order | Groups | Erasures | Checks | Ir/erase | Windows µs/batch | Linux µs/batch |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| firstforward | 1,024 | 1,024 | 2,047 | 109.0 | 6.91 [6.75, 7.14] | 4.22 [4.13, 4.31] |
| firstforward | 2,048 | 2,048 | 4,095 | 109.0 | 14.20 [13.77, 14.58] | 8.31 [8.27, 8.35] |
| firstforward | 4,096 | 4,096 | 8,191 | 109.0 | 29.99 [28.40, 34.42] | 16.13 [15.88, 16.39] |
| firstforward | 8,192 | 8,192 | 16,383 | 109.0 | 61.99 [60.95, 62.90] | 38.90 [38.73, 39.07] |
| firstreverse | 1,024 | 1,024 | 525,823 | 3,185.7 | 1,069.65 [1,059.60, 1,091.94] | 594.07 [593.64, 594.50] |
| firstreverse | 2,048 | 2,048 | 2,100,223 | 6,255.9 | 6,401.65 [5,903.05, 7,843.81] | 2,324.65 [2,322.89, 2,326.41] |
| firstreverse | 4,096 | 4,096 | 8,394,751 | 12,398.9 | 26,268.08 [25,484.42, 26,911.60] | 8,868.50 [8,821.96, 8,915.27] |
| firstreverse | 8,192 | 8,192 | 33,566,719 | 24,686.5 | 109,687.29 [108,335.02, 110,872.73] | 36,239.69 [35,906.42, 36,576.06] |
| alternate | 1,024 | 2,048 | 133,376 | 734.6 | 169.05 [162.79, 177.11] | 172.05 [169.13, 175.01] |
| alternate | 2,048 | 4,096 | 528,896 | 1,374.8 | 1,283.22 [1,247.01, 1,351.93] | 748.78 [743.51, 754.08] |
| alternate | 4,096 | 8,192 | 2,106,368 | 2,654.9 | 6,302.45 [6,174.19, 6,571.81] | 2,794.55 [2,759.36, 2,830.19] |
| alternate | 8,192 | 16,384 | 8,407,040 | 5,214.9 | 26,518.50 [25,112.92, 27,462.38] | 10,481.65 [10,405.02, 10,558.84] |
| batches | 1,024 | 4,096 | 4,608 | 105.5 | 21.08 [20.35, 22.73] | 19.39 [19.21, 19.58] |
| batches | 2,048 | 8,192 | 9,216 | 105.5 | 41.07 [40.07, 43.89] | 39.33 [39.08, 39.59] |
| batches | 4,096 | 16,384 | 18,432 | 105.5 | 80.51 [79.71, 81.30] | 77.20 [76.39, 78.01] |
| batches | 8,192 | 32,768 | 36,864 | 105.5 | 162.88 [160.96, 165.05] | 153.11 [151.85, 154.39] |

The lookup scans to the tail before checking the previous group.
With G groups, the reverse sweep makes G(G+1)/2 + G − 1 checks.
Emptying every odd group discards the hint and repeatedly scans the
surviving prefix. With H = G/2, that costs 2G + H(H+1)/2 checks.
`firstforward` takes 2G − 1 and `batches` takes 4G + H.
Keep both linear controls when changing neighbor selection. An
unconditional next-group hint could make the just-emptied group's
predecessor expensive to reach if lookup still scans forward first.

### Access paths

The same `u16` permutations at 512 groups give identical structural
counts for raw, element and pinned erasure. Compare costs per erase.
The CSV files also cover 64, 128 and 256 groups and raw `u8` and `u32`.

| Order | Access | Checks/batch | Ir/erase | Windows ns/erase | Linux ns/erase |
| --- | --- | ---: | ---: | ---: | ---: |
| forward | raw | 2,048 | 94.8 | 3.49 [3.36, 3.78] | 4.02 [3.78, 4.27] |
| forward | handle | 2,048 | 95.8 | 3.65 [3.39, 3.79] | 3.63 [3.54, 3.72] |
| forward | pinned | 2,048 | 95.8 | 3.44 [3.39, 3.52] | 3.65 [3.61, 3.68] |
| alternate | raw | 33,920 | 400.7 | 43.81 [42.99, 45.83] | 38.70 [38.23, 39.18] |
| alternate | handle | 33,920 | 401.7 | 45.29 [43.51, 47.44] | 38.12 [37.69, 38.57] |
| alternate | pinned | 33,920 | 401.7 | 46.05 [43.70, 49.08] | 38.07 [37.78, 38.35] |
| random | raw | 416,625 | 1,668.0 | 266.35 [261.06, 272.50] | 258.06 [257.53, 258.59] |
| random | handle | 416,625 | 1,669.0 | 259.14 [256.78, 260.97] | 260.07 [259.06, 261.08] |
| random | pinned | 416,625 | 1,669.0 | 263.74 [256.03, 281.07] | 262.10 [260.51, 263.69] |

### Random erasure at fixed input size

Natural growth uses default limits. `k255` fixes both limits at 255.
All slots are erased, so the number of retired groups equals the initial
number of active groups.

| Type | Policy | Groups | Checks | Ir/erase | Windows ms/batch | Linux ms/batch |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| u8 | natural | 786 | 78,203,683 | 2,967.9 | 95.59 [91.21, 101.07] | 100.67 [100.39, 100.96] |
| u8 | k255 | 785 | 78,189,988 | 2,967.4 | 95.10 [91.05, 99.19] | 104.75 [103.10, 106.43] |
| u16 | natural | 786 | 78,203,683 | 2,957.8 | 93.91 [92.48, 96.10] | 108.34 [107.24, 109.46] |
| u16 | k255 | 785 | 78,189,988 | 2,957.4 | 93.48 [91.33, 94.71] | 111.12 [110.30, 111.94] |
| u32 | natural | 32 | 2,621,589 | 195.3 | 6.45 [6.23, 6.63] | 6.56 [6.55, 6.57] |
| u32 | k255 | 785 | 78,189,988 | 2,969.1 | 95.70 [93.26, 98.55] | 109.59 [109.54, 109.65] |

Under default growth, `u16` required about 30 times as many address
checks as `u32`. The fixed-capacity control isolates the effect of group
count on lookup work. Equal check counts still allow different memory
traffic and timings. For a directory-based lookup, also account for
directory probes, storage and maintenance on the forward path.

## Filtering

All cases here use 256-slot `u32` groups. The first table counts scratch
requests and bytes per batch. Time and Ir divide by live inputs. `mutate`
calls `retain_mut` and updates each visited value. `unique` calls
`unique_by` with one constant-key run for maximum removal, keeping its
first element. The `retain` maximum-removal predicate is constant false.
The `all` suffix always denotes maximum removal.

| Operation | Live inputs | Removed | Requests | Cumulative B | Peak B | Ir/input | Windows ns/input | Linux ns/input |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| retain all | 1,024 | 1,024 | 9 | 16,352 | 8,192 | 26.2 | 1.71 [1.68, 1.76] | 1.53 [1.51, 1.55] |
| retain all | 8,192 | 8,192 | 12 | 131,040 | 65,536 | 23.0 | 1.46 [1.38, 1.53] | 1.43 [1.41, 1.46] |
| retain all | 65,536 | 65,536 | 15 | 1,048,544 | 524,288 | 24.5 | 1.46 [1.41, 1.53] | 1.34 [1.34, 1.34] |
| retain all | 1,000,000 | 1,000,000 | 19 | 16,777,184 | 8,388,608 | 22.5 | 4.09 [3.95, 4.25] | 1.66 [1.63, 1.70] |
| mutate all | 1,000,000 | 1,000,000 | 19 | 16,777,184 | 8,388,608 | 39.5 | 4.31 [4.17, 4.55] | 1.62 [1.60, 1.64] |
| unique all | 1,000,000 | 999,999 | 19 | 16,777,184 | 8,388,608 | 28.5 | 4.04 [3.97, 4.08] | 1.54 [1.53, 1.55] |

At 8,192 inserted values, setup holes reduce the fragmented case to
6,144 live inputs. The table gives `retain` work per batch. The other
two APIs use the same masks and have their own records in both CSVs.

| Pattern | Live inputs | Removed | Lookups | Singles | Ranges | Whole groups | Peak B | Ir/input |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| keep | 8,192 | 0 | 0 | 0 | 0 | 0 | 0 | 18.0 |
| sparse | 8,192 | 512 | 32 | 512 | 0 | 0 | 4,096 | 36.2 |
| cluster | 8,192 | 512 | 32 | 0 | 32 | 0 | 4,096 | 33.9 |
| dense | 8,192 | 7,680 | 32 | 0 | 512 | 0 | 65,536 | 52.1 |
| whole | 8,192 | 4,096 | 16 | 0 | 0 | 16 | 32,768 | 33.3 |
| fragmented | 6,144 | 3,072 | 32 | 1,024 | 1,024 | 0 | 32,768 | 66.1 |
| all | 8,192 | 8,192 | 32 | 0 | 0 | 32 | 65,536 | 23.0 |

Windows time per input for `retain` rose from 1.46 ns at 65,536 inputs
to 4.09 ns at one million. Linux rose from 1.34 to 1.66 ns. Simulated
instructions per input fell slightly. Check both sizes when measuring
the impact of eliminating scratch storage.

Sparse and clustered rejection remove the same number of values and
use the same scratch space. Clustering lets the second pass erase
contiguous ranges. For #46 check both allocators, preserve the cheap
keep-all path and measure pre-existing holes and whole groups separately.
Predicate and destructor panic safety require separate tests.

## Controls and limitations

All four builds agreed on every allocation and work record.
Both Linux builds agreed on instructions, branches, data reads
and writes in all 112 profiles. Each work probe instruments a separate
build, checks allocation rows against the original probe and verifies
the timing executable's digest. The simulated region includes callback
dispatch. Native timing excludes setup, result checks and teardown.

The two builds alternate order between rounds. Each round repeats
the base executable as a control. Ranges below include every case and
round. Deviation is the median absolute distance of the paired ratio from one.

| Run | Candidate/base | Deviation | Control/base | Deviation |
| --- | ---: | ---: | ---: | ---: |
| win | 0.772–1.373 | 3.1% | 0.760–1.427 | 2.7% |
| linux | 0.662–1.270 | 2.6% | 0.670–1.247 | 2.3% |

The Windows executables had identical PE `.text` sections. Even so,
the repeated base ran at 9.73 ns/erase versus 6.82 ns/erase in round
one of `erase_raw_firstforward_u32_g1024_k4`. In Linux round two of
`erase_raw_alternate_u32_g64_k4`, base, candidate and control took
10.775, 7.128 and 7.221 ns/erase. Both comparisons include all samples.
Differences between platforms also combine compiler, profile, operating
system and CPU affinity effects.

These short runs screen for scaling. The ranges describe observed
process variation. Other CPUs, 32-bit targets, native hardware
counters and ISA or layout variations remain untested here.
Repeat on a quiet host without `--quick` before drawing speedup conclusions.

## Reproduction

Use a checkout of [3191d84](https://github.com/Librazy/hive/commit/3191d8422f5e5a369168e78462c92578c8dd3934)
for the measured harness. The [runner](../../compare.py)
overlays its own harness on two clean snapshots of `482142a`.
Harness SHA-256 is `de65ae5b4f87d89dd4451222cb9394c82af94ff7654d2e9305701832e25b9662`.
Both builds use the default ISA and benchmark features on an Intel Core
i9-12900KF with the system allocator. The input seed is 5374055.
The [runbook](../../STUDY.md)
defines the workloads, measurement windows and counters.

Run from the repository root with fresh output directories. The commands
select all 112 profiled cases in the published order. The probes
always check all 427 cases. Adjust logical CPU IDs for your host.

Windows 11 MSVC, release profile, LLVM 23.1.8

```powershell
$env:RUSTUP_TOOLCHAIN = "nightly-2026-12-26"
$cases = (Import-Csv benches/results/39-46/rounds.csv | Where-Object { $_.run -eq 'win' -and $_.round -eq '1' }).case -join ','
python -B benches/compare.py 482142a 482142a --study baseline --work --cases $cases --quick --rounds 4 --cpu 8 --inspect --out target/erasure-win
```

Linux GNU under WSL2, bench profile, LLVM 23.1.0, Valgrind 3.24.0 with
matching debug symbols

```sh
export RUSTUP_TOOLCHAIN=nightly-2026-08-27
export RUSTFLAGS=-Clink-arg=-Wl,--no-rosegment
cases=$(awk -F, '$1=="linux" && $3==1 {print $2}' benches/results/39-46/rounds.csv | paste -sd, -)
taskset -c 16-23 python3 -B benches/compare.py 482142a 482142a --study baseline --work \
  --cases "$cases" --quick --profile bench --callgrind --rounds 2 --cpu 16 --out target/erasure-linux
```

For each optimization use its immediate base and candidate revisions.
Adapt the work hooks to match both implementations explicitly and fail
if either is unknown. Keep workload inputs fixed and report changes in
work, allocations and retained capacity as outputs.

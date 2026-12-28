# Hive #69 · scanner study and initial baselines

**Defer [#17](https://github.com/Librazy/hive/pull/17) until an independent
CPU and caller reproduce or narrow down the dense traversal regression.**
Extracting the scanner alone slowed dense `u32` traversal by 79% in the
default build. Changing the caller reversed the combined patch's effect.
Cheap byte clear at 1/16 holes took about half the time across builds, but
the complete cycle saved only 6–9% and the random boxed cycle changed
direction. Recheck the word-width cutoff across hole patterns. Keep scanner
tuning in a separate production PR.

Revisions and case definitions are in the [runbook](../../STUDY.md).
The [process measurements](rounds.csv) retain all four base, candidate and
control estimates in ns/unit. [Batch counts](counts.csv) hold the Linux
allocation measurements, work counters and per-unit Callgrind events. Blank
event cells mean unprofiled. No timing threshold gates CI.

## #17 on i9-12900KF

Windows 11 x86-64 MSVC, logical CPU 8, nightly-2026-12-26, LLVM 23.1.8,
release profile, default ISA. The same A executable ran again as a control
each round in AC. Numbers below are geometric means from the longer AC
experiment. Brackets give the observed paired ratio range, not a confidence
interval. The last two columns are ratios from separate diagnostic builds.

| Case | A | C | C/A [range] | A/A range | No inline | Align 32 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Dense byte clear, ns/live | 0.263 | 0.272 | 1.035 [0.950, 1.311] | 0.952–1.091 | 0.969 | 0.939 |
| Byte clear 1/16, ns/live | 1.173 | 0.601 | 0.512 [0.467, 0.651] | 0.945–0.973 | 0.505 | 0.557 |
| Word clear 1/8, ns/live | 1.124 | 1.074 | 0.956 [0.905, 0.996] | 0.993–1.029 | 0.933 | 0.910 |
| Byte for_each 1/16, ns/live | 0.586 | 0.591 | 1.008 [0.939, 1.057] | 0.930–0.984 | 1.067 | 0.987 |
| Byte cycle 1/16, µs | 15.070 | 14.074 | 0.934 [0.927, 0.940] | 0.966–1.019 | 0.938 | 0.911 |
| Boxed random cycle 1/16, µs | 104.212 | 100.496 | 0.964 [0.791, 1.055] | 0.806–1.008 | 1.021 | 1.011 |

All cases above have 16 full groups of capacity 128, periodic holes starting
at zero unless marked random. At 1/16, C clears the 1,920 cheap byte values
with 128 fully occupied word reads, 112 mixed word reads and 112 scalar tail
visits. A and B take 1,920 scalar visits. All three destroy 1,920 values.
With nine holes per group the byte clear falls back to 1,904 scalar visits.
Iteration uses the same work counts in A and B.

### Separating extraction from clear

The short four-round runs screen for effects worth confirming. Each column
comes from its own paired run. Do not multiply ratios from different runs.

| Case | AB (B/A) | BC (C/B) | AC (C/A) |
| --- | ---: | ---: | ---: |
| Dense byte clear | 0.920 | 0.878 | 1.039 |
| Dense word clear | 1.079 | 0.988 | 1.199 |
| Byte clear 1/16 | 0.936 | 0.441 | 0.468 |
| Word clear 1/16 | 1.113 | 0.578 | 0.614 |
| Word clear 1/8 | 1.002 | 0.930 | 0.888 |
| Boxed clear 1/16 | 1.026 | 0.984 | 0.982 |
| Byte for_each 1/16 | 0.952 | 1.068 | 0.932 |
| Word for_each, 240 slots, tail 61 | 1.044 | 1.014 | 0.984 |
| Dense u32 skip_sum, 4,096 slots/group | 1.000 | 0.822 | 1.004 |
| Byte cycle 1/16 | 0.977 | 0.938 | 0.989 |
| Boxed random cycle 1/16 | 0.989 | 0.992 | 0.987 |

The big change for cheap destructors at 1/16 appeared when the clear path
changed in BC. Extraction alone left work counts unchanged across all 255
cases. For byte clear at 1/16, AC ratios ranged from 0.411 to 0.503 across
the four hole layouts. At 1/8 the **word** ratios ranged from 0.463 for
one contiguous run to 1.004 for offset holes. The same density can expose
very different numbers of occupied words and jumps. For 1,792 live values,
the contiguous run yielded 448 occupied words, no mixed words and 16 jumps.
The offset pattern yielded 256 occupied words, 256 mixed words and 256 jumps.

The longer default-build confirmation reversed the apparent 19.9% dense
word clear regression (0.28 → 0.27 ns/live, ratio 0.973 [0.948, 0.998]).
For 1/8 holes, offset clear reached 1.16 → 1.11 ns/live (0.953) and random
clear 1.17 → 0.84 (0.715). Dense skip_sum remained uncertain, at 1.047
[0.997, 1.094] with an A/A range of 0.992–1.491. Keep this caller in the
regression set.

### Dense traversal depends on the caller

The short AC run flagged a 1.512× slowdown for `each_u32_g128_h0_first_t0`
across 2,048 live values. Longer runs of the saved binaries reproduced it.
Times are ns/live. The control repeats the first binary of each pair.

| Pair and build | Base | Candidate | Ratio [range] | Control range |
| --- | ---: | ---: | ---: | ---: |
| AB default | 0.0930 | 0.1667 | 1.793 [1.645, 2.061] | 0.989–1.108 |
| BC default | 0.1523 | 0.1446 | 0.950 [0.900, 0.982] | 0.975–1.102 |
| AC default | 0.0930 | 0.1565 | 1.683 [1.549, 1.821] | 0.945–1.105 |
| AC noinline | 0.1463 | 0.0940 | 0.643 [0.591, 0.726] | 0.882–1.173 |
| AC align 32 | 0.0965 | 0.1543 | 1.598 [1.475, 1.670] | 1.017–1.116 |

Dense traversal bypasses the fragmented scanner in all three variants.
The default builds contain the same 36-byte vector loop at relative virtual
address 0x5180 in A and 0x50b0 in both B and C. The aligned builds place it
at 0x8640 and 0x84e0. The noinline builds share a 38-byte loop at 0x4020 and
0x3f40. The slowdown appeared in AB before changing clear. These comparisons
show sensitivity to the surrounding code and placement, without establishing
which difference caused it.

The short 1.316 ratio for byte traversal with eight offset holes per group
did not hold up. The longer default run gave 1.042 [0.930, 1.114], with
1.012 for noinline and 0.925 for align 32. The latter overlapped the
unchanged control range of 0.900–0.952.

### Code generation and work

The Windows release executable's `.text` was identical across rebuilds of
the same variant. A, B and C respectively occupied 2,342,648, 2,342,264 and
2,343,432 virtual bytes. With the non-inlined batch callback A and C used
2,320,584 and 2,321,336 bytes. Forcing alignment enlarged both beyond
3.56 MB. In C, LLVM objdump from nightly-2026-08-27 shows the byte clear
routine (the 1/16 threshold shift, byte mask, bit scans and chain reset) at
0x1400120b0 in default, 0x14000c850 in noinline and 0x14001f680 in align=5.
It remained out of line in all three, with six, two and six direct call sites
respectively. The three builds change callers and placement together. They
cannot isolate the effect of one instruction's alignment.

On the same host in WSL2 x86-64 Linux, nightly-2026-08-27, LLVM 23.1.0,
bench profile with debug info, the disassembly shows direct calls from
the timed byte case to `Hive::clear` at 0xa8c90 in A and 0xa8fd0 in C.
C includes `bsr` and `tzcnt` in the clear body, with no standalone call to
`fold_skipfield`. This observation is specific to these Linux builds.
Callgrind 3.24 simulated 4.04 → 1.39 reads and 12.14 → 11.65 instructions
per live byte value at 1/16. For word clear at 1/8 it simulated 4.04 → 1.66
reads but 12.15 → 14.69 instructions and 1.03 → 1.88 branches. Inspect
random and run-shaped holes before accepting one density cutoff. The caller
used for profiling includes a callback boundary absent from normal timing.

## #39 · address lookup before optimization

With G groups and N slots, fully emptying groups in reverse took exactly
N + G(G−1)/2 address tests for raw, handle and pinned erasure. Forward
emptying took N. The two sweeps distinguish growing search cost from growth
in the live input. At fixed N, total requested Hive storage still grew
from 44,160 to 66,560 bytes as group metadata accumulated. Cache effects
remain possible.

| Groups | 4 slots/group, checks/erase | Simulated Ir/erase | 4,096 slots total, checks/erase | Simulated Ir/erase |
| ---: | ---: | ---: | ---: | ---: |
| 64 | 8.875 | 156.45 | 1.492 | 107.93 |
| 128 | 16.875 | 249.10 | 2.984 | 122.85 |
| 256 | 32.875 | 415.42 | 8.969 | 182.70 |
| 512 | 64.875 | 738.59 | 32.938 | 422.39 |

At 512 groups of four, removing just one slot per group took 1,023
forward checks versus 131,839 reverse. Emptying alternate groups took
33,920 checks for 1,024 erases. Shuffling all slots took 416,625 checks.
Watch for regressions in forward emptying (106.02 simulated instructions
per raw erase) and the cost of maintaining any new index during insertion.
The handle and pinned loops retain `unwrap()` and both measured 739.59
instructions per reverse erase versus 738.59 for raw pointers.

In the short unchanged Windows comparison, the base took 21.57 → 88.40
ns/erase (5.52 → 181.05 µs per batch) going from 64 to 512 groups of four
in reverse. With 4,096 slots total it took 5.10 → 46.20 ns/erase. Forward
emptying stayed at 5.05 → 4.74 ns/erase for groups of four. Use the
operation counts for scaling conclusions. Across the two identical builds,
the latter forward case alone ranged from 0.945 to 1.224 in process ratios.

## #46 · scratch before optimization

Each API visited 8,192 input values. The dense pattern removed 7,680.
Sparse and clustered each removed 512. The scratch totals agree across
APIs even though their work differs.

| Pattern | Scratch peak B | Cumulative B | Ir/input retain | Ir/input retain_mut | Ir/input unique_by |
| --- | ---: | ---: | ---: | ---: | ---: |
| Sparse | 4,096 | 8,160 | 32.04 | 36.11 | 27.11 |
| Cluster | 4,096 | 8,160 | 29.83 | 33.89 | 23.83 |
| Dense | 65,536 | 131,040 | 48.14 | 53.08 | 43.08 |

The Windows base needed 2.26, 1.49 and 2.69 ns/input for sparse, clustered
and dense retain respectively. For dense retain the second unchanged build
was 12.5% slower on average. Treat small differences in these screenings as
unresolved until a longer run reproduces them.

Check scratch and instructions separately. Removing the vector could still
increase per-item work on sparse or clustered inputs. Check predicate and
destructor unwind behavior separately from performance.

## Reproduction and limits

All rows use `482142abde507fe91904c3ee855230f289181ae1`, seed `0x520067`,
the system allocator and harness SHA-256
`2d55fb495a66241629c10f9951742e6778edbf6b8c7c624006c72ab76ed82167`.
After measurement, the benchmark moved `Global` into the library to support
workspace builds with `allocator_api` on older nightlies. Rebuilding A, B
and C on Windows preserved all 255 allocation records per variant but
changed the release executables' `.text` hashes. The runner also started
disabling Git's automatic line-ending conversion for snapshots. After the
erasure accounting and scanner counter fixes, a fresh A/B/C check matched
the published allocation and work counts for every case. Timings and
Callgrind events still refer to the original builds.

For historical reproduction only, apply the [source patch](measured-harness.patch)
once in a disposable LF checkout of `f0335e4730be71ac10dda104a2e54f400a56432b`.
It restores the measured harness for the standalone runner.
Use a fresh shell with the settings below
so the historical runner also archives LF sources. Use the unpatched tree
for tests and new comparisons.

```sh
export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.autocrlf GIT_CONFIG_VALUE_0=false
git apply benches/results/69/measured-harness.patch
```

The script below selects each run's exact cases from the CSV. Run from the
repository root after fetching the [pinned scanner patch](../../STUDY.md).
Choose an unused output directory. Use logical CPU 0 for the Linux run.

```sh
run=win-AB
cases=$(python3 -c 'import csv,sys
with open("benches/results/69/rounds.csv", encoding="utf-8") as f:
    print(",".join(r["case"] for r in csv.DictReader(f) if r["run"] == sys.argv[1]))' "$run")
python3 -B benches/compare.py 482142a 482142a --study AB --cases "$cases" \
  --quick --rounds 4 --cpu 8 --inspect --out target/repeat-AB
```

* For `win-AB`, `win-BC`, `win-AC` and `win-AA`, change both the run name
  and pair. AA compares independent unchanged builds for the Phase 2 rows.
* For `confirm-default`, select AC, omit `--quick` and add
  `--vary noinline,align=5`. This also produces the other two confirm rows.
* For `confirm-guard`, select AC and omit `--quick`. For `replay-default`,
  use the same matrix as `confirm-default` with the two replay cases.
  For `replay-AB` and `replay-BC`, select AB and BC respectively, omit
  `--quick` and run four rounds without `--vary` using the case in the CSV.
  The recorded replays reused the saved executables after checking their
  SHA-256 against the original build records, then used the same process
  schedule, warm-up and 20-sample settings.
* For `linux-AC`, use AC with `--quick --profile bench --callgrind` and
  `RUSTFLAGS=-Clink-arg=-Wl,--no-rosegment`. Simulated counts are the main
  evidence from this run. The guest and host had overlapping activity, and
  some short-run controls are noisy. Neither Linux nor Windows was isolated
  from background work. Native PMU counts, AMD and Apple Silicon are untested.
  A second physical CPU and repeated dense, partial-tail and boxed confirmations
  would make the #17 decision stronger.

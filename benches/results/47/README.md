# Group storage and traversal baseline

[Issue #47](https://github.com/Librazy/hive/issues/47) proposes combining
each group's header and data allocations. **Check allocation count and
bytes together.** A smaller header can change the default first group,
so compare fixed limits first, then measure natural growth separately.
This [#69](https://github.com/Librazy/hive/issues/69) study uses the same
unmodified Hive revision on both sides. It measures the starting point
for the proposed change.

## What occupies the storage?

The [120 batch records](counts.csv) agree across both builds on both
platforms. Every group took two allocations and a 48-byte header on these
x86-64 targets. At 128 slots per group, growing to 4,113 live elements
required 33 groups, 66 calls and 4,224 slots. Each group has one extra
skipfield entry for the sentinel. All columns below are requested bytes
except index width (bytes per entry) and the final column (bytes per live
element).

| Type | Index | Headers | Skipfields | Link overhead | Slot padding | Requested | B/live |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| zst | 1 | 1584 | 4257 | 8448 | 0 | 14289 | 3.474 |
| u8 | 1 | 1584 | 4257 | 4224 | 0 | 14289 | 3.474 |
| u16 | 1 | 1584 | 4257 | 0 | 0 | 14289 | 3.474 |
| u32 | 2 | 1584 | 8514 | 0 | 0 | 26994 | 6.563 |
| odd | 2 | 1584 | 8514 | 0 | 4224 | 35442 | 8.617 |
| aligned | 2 | 1584 | 8514 | 0 | 0 | 280434 | 68.182 |

The current separate allocations have zero additional layout padding.
This excludes allocator metadata and rounding. The five-byte array needs
a six-byte stride to align the next slot for two-byte free-list indices.
A zero-sized value still needs two bytes of slot storage for the two
one-byte links. Each aligned value has Rust size and alignment 64, including
its own internal padding. Under the proposed combined layout, measure the
gap before the first element separately from per-slot overhead.

### Adaptive growth and retention

Compare repeated insertion from empty with one reservation for 4,113
elements followed by individual inserts. The table counts **all** calls
through setup and insertion. A preallocated append needed no additional
Hive allocations in its measured window.

| Type | Growth slots | Calls | B/live | Reserved slots | Calls | B/live |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| zst | 4352 | 36 | 3.389 | 4216 | 34 | 3.278 |
| u8 | 4352 | 36 | 3.389 | 4216 | 34 | 3.278 |
| u16 | 4352 | 36 | 3.389 | 4216 | 34 | 3.278 |
| u32 | 4352 | 14 | 6.434 | 4113 | 2 | 6.012 |
| odd | 5760 | 16 | 11.301 | 4113 | 2 | 8.012 |
| aligned | 8192 | 22 | 131.588 | 4113 | 2 | 66.012 |

The partial tail is deliberate. In particular, incremental growth for
64-byte-aligned values retained 8,192 slots compared with 4,113 after
reservation. A change in the growth sequence can exceed the cost of a
header. Report both capacity and requests per live element when comparing
revisions. For fragmented traversal, the same storage holds 3,855 live
elements after removing every sixteenth value starting at position zero.

## Timing and work

The [process measurements](rounds.csv) contain ns per unit. The tables use
geometric means of the four Windows base processes. The independent build
and same-executable control use the same source. The observed ranges
describe process variation. They are not confidence intervals.

| Case | Grow ns | Append ns | Refill ns | Reserve µs | Trim µs | Drop µs | Grow Ir/insert | Grow control/base |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| zst k128 | 2.01 | 1.43 | 1.43 | 1.66 | 0.79 | 0.73 | 34.3 | 0.876–1.042 |
| zst natural | 1.68 | 1.37 | 1.33 | 0.84 | 0.43 | 0.35 | 32.3 | 0.933–1.040 |
| u8 k128 | 2.30 | 1.81 | 1.87 | 1.54 | 0.84 | 0.82 | 37.3 | 0.921–0.983 |
| u8 natural | 1.96 | 1.70 | 1.71 | 0.84 | 0.37 | 0.45 | 35.3 | 1.016–1.044 |
| u16 k128 | 2.25 | 1.71 | 1.80 | 1.55 | 0.82 | 0.82 | 37.3 | 0.963–1.279 |
| u16 natural | 2.07 | 1.69 | 1.71 | 0.89 | 0.38 | 0.35 | 35.3 | 0.952–1.820 |
| u32 k128 | 2.11 | 1.64 | 1.66 | 1.68 | 0.83 | 0.73 | 37.3 | 0.975–1.062 |
| u32 natural | 1.77 | 2.38 | 1.83 | 0.11 | 0.13 | 0.19 | 36.4 | 0.957–1.056 |
| odd k128 | 2.54 | 2.63 | 2.08 | 1.72 | 1.09 | 0.72 | 47.0 | 0.839–0.978 |
| odd natural | 1.97 | 1.73 | 1.79 | 0.12 | 0.08 | 0.23 | 46.0 | 0.943–1.037 |
| aligned k128 | 3.80 | 3.33 | 3.48 | 1.49 | 0.73 | 0.88 | 54.6 | 0.871–1.115 |
| aligned natural | 4.66 | 3.41 | 3.34 | 0.16 | 0.14 | 1.44 | 53.6 | 0.999–1.932 |

| Case | Dense ns/value | Holes ns/value | Dense ns/nth | Holes ns/nth | Dense Ir/value | Holes Ir/value |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| zst k128 | 0.40 | 0.71 | 10.91 | 75.84 | 6.24 | 17.14 |
| zst natural | 0.40 | 0.72 | 7.02 | 128.13 | 6.14 | 17.08 |
| u8 k128 | 0.16 | 0.58 | 14.46 | 75.93 | 3.07 | 12.01 |
| u8 natural | 0.17 | 0.59 | 7.32 | 136.90 | 2.97 | 12.02 |
| u16 k128 | 0.12 | 0.57 | 12.23 | 77.28 | 3.09 | 12.01 |
| u16 natural | 0.12 | 0.59 | 7.41 | 133.08 | 2.97 | 12.02 |
| u32 k128 | 0.09 | 0.70 | 11.32 | 74.66 | 2.59 | 14.25 |
| u32 natural | 0.08 | 0.74 | 5.95 | 738.31 | 2.33 | 14.06 |
| odd k128 | 0.20 | 0.75 | 13.67 | 78.52 | 3.34 | 14.37 |
| odd natural | 0.16 | 0.76 | 6.64 | 579.64 | 3.10 | 14.17 |
| aligned k128 | 0.41 | 0.83 | 12.89 | 79.48 | 2.36 | 13.46 |
| aligned natural | 0.38 | 0.95 | 8.91 | 801.18 | 2.13 | 13.23 |

### Longer Windows measurements

Some short controls differed severalfold. After the host and guest sweeps
finished, the runner replayed eight cases on CPU 8 using the same two Windows
executables after verifying their SHA-256 hashes. Four balanced rounds
used 20 samples per process, a 0.5 s warm-up and a 1 s measurement target.
These rows are tagged `confirm` in the CSV. Use them for the cases below.
All times are ns per unit.

| Case | Quick base ns | Longer base ns | Longer second build ns | Build/base range | Control/base range |
| --- | ---: | ---: | ---: | ---: | ---: |
| nth_aligned_natural | 8.91 | 7.96 | 8.42 | 1.035–1.098 | 0.993–1.105 |
| append_odd_k128 | 2.63 | 2.02 | 2.02 | 0.975–1.020 | 0.964–1.014 |
| grow_aligned_natural | 4.66 | 4.35 | 4.33 | 0.985–1.003 | 0.951–1.022 |
| drop_aligned_natural | 1437.97 | 1220.73 | 1134.77 | 0.860–1.059 | 0.930–1.011 |
| nthholes_u32_natural | 738.31 | 731.68 | 732.94 | 0.967–1.048 | 0.975–1.010 |
| nthholes_u32_k128 | 74.66 | 76.79 | 77.58 | 1.001–1.018 | 0.961–1.055 |
| nth_u32_natural | 5.95 | 5.87 | 6.18 | 0.992–1.123 | 1.006–1.030 |
| nth_u32_k128 | 11.32 | 11.79 | 11.91 | 0.925–1.104 | 0.938–1.007 |

### Why fragmented jumps need a separate control

Dense groups allow [direct indexing](../../../src/skipfield.rs#L149-L181)
within the destination group. With holes, Hive skips whole groups using
their live counts and follows the skipfield inside the destination group.
For the same 64 fragmented `u32` queries, a separate replay recorded each
capacity increase and counted survivors per group. Natural growth gave
7 groups with live counts of 63, 64, 128, 255, 510, 1,020 and 1,815.
Fixed limits gave 32 groups of 120 and a tail of 15. Subtract each full
group's live count from the query rank until the destination is reached.
The remainder counts within-group steps.

| Policy | Mean group boundaries crossed | Mean within-group steps | Simulated Ir/query |
| --- | ---: | ---: | ---: |
| Fixed 128 | 15.50 | 67.00 | 762 |
| Natural | 4.97 | 607.20 | 5,010 |

Larger groups reduced pointer hops but increased within-group work in
this fragmented case. A change to the default block sizing could alter
these results without changing the traversal code.

For #47, check whether lower allocation counts reduce growth, reservation,
trim and destruction time. Keep reserved append, clear/refill, dense and
fragmented reads and jumps as controls for layout and pointer arithmetic
costs. Compare the same phase across revisions. Values of different sizes
exercise different code and memory footprints. The zero-sized read uses
an opaque reference and has no payload load.

## Inputs and boundaries

[Cases](../../src/layout.rs) use `layout_<operation>_<type>_<policy>`.
Types are `zst` (unit), `u8`, `u16`, `u32`, `odd` (five bytes) and
`aligned` (a `u64` with 64-byte alignment). Policy `k128` fixes both
block limits at 128. Policy `natural` uses Hive's defaults for each type
and revision. Its CSV `slots_per_group` marker is zero.

| Operation | Timed region | Unit |
| --- | --- | --- |
| `grow` | Insert 4,113 elements one by one into an empty hive | insertion |
| `reserve` | Reserve for 4,113 elements from empty | call |
| `append` | Insert after an untimed reservation | insertion |
| `refill` | Clear a full batch, then refill with fresh values | replacement, including its share of clear |
| `trim` | After growth and reservation for 4,113 **additional** elements, trim unused groups | call |
| `drop` | Destroy the populated hive, including group deallocation | hive |
| `each`, `holes` | Sum values with `for_each` on dense or fragmented input | live value |
| `nth`, `nthholes` | Start a fresh iterator at each of 64 evenly spaced rank queries | query |

All types are free of drop glue. Fragmentation, result checks and teardown
are outside timing except for explicit destruction. Setup includes Hive
storage allocated before timing. For trim and drop, use the pre-release
footprint for bytes per live element and `hive_live` for retained bytes.
Reserve has no live elements, so its per-live cell is blank. The comparison
report shows setup calls and measured calls and frees separately.

The [runner](../../study.py) counts group creation and deallocation in a
separate temporary build. It checks the allocation rows against the
uninstrumented probe and verifies the timing binary is unchanged. Group
counts come from the allocation path directly, independently of allocator
calls. Layout padding is requested storage minus headers, slot strides and
skipfields. Slot padding excludes the minimum extra space needed for vacant
links. These batches finish all group creation before releasing any groups.
If #47 changes private group definitions, adapt the hook sites and verify
that the counts still cover every group, including reserved groups.

## Reproduction and limitations

Use a checkout of [a01c107](https://github.com/Librazy/hive/commit/a01c107598c2b412ed1da4585608c8eec86a3ac9)
for the measured harness. The runner takes benchmark sources from that checkout.

Both inputs are `482142abde507fe91904c3ee855230f289181ae1`, the post-#54
reference. Harness SHA-256 is
`4957a450f4d3df900603cb2268a28fca9ba43d570a35ce00f8a3a2974090c8a4`. Both builds use default features, the system allocator and
the default target ISA. Follow the [paired runner protocol](../../README.md)
from the repository root with a fresh output path per invocation.

Ir counts simulated instructions in the Linux base build, including the
profiling callback and any allocator work in the measured window. Both
builds' per-unit instructions, reads, writes and branches are in the CSV.
The two builds matched on all four events in 116 of 120 cases. The four
exceptions involved allocation or release (natural odd growth, fixed
aligned reservation, natural aligned growth and natural aligned drop).
The largest relative instruction difference was 46 instructions per aligned drop
batch, about 1.5%. The measured group and byte counts still agreed.
Use the controls below to gauge timing noise over all cases. Median
deviation is the median absolute distance of each ratio from one.

| Run | Build/base range | Median deviation | Control/base range | Median deviation |
| --- | ---: | ---: | ---: | ---: |
| win | 0.228–4.198 | 3.3% | 0.216–2.901 | 4.0% |
| linux | 0.192–1.406 | 2.3% | 0.211–1.430 | 2.3% |
| confirm | 0.860–1.123 | 3.1% | 0.930–1.105 | 1.8% |

Windows 11 x86-64 MSVC on an Intel Core i9-12900KF, logical CPU 8,
nightly-2026-12-26, LLVM 23.1.8, release profile.

```powershell
$env:RUSTUP_TOOLCHAIN = "nightly-2026-12-26"
python -B benches/compare.py 482142a 482142a --study layout --quick --rounds 4 --cpu 8 --inspect --out target/layout-win
```

To repeat the longer selection with fresh builds, use the same Windows
environment and the case list from the saved rounds.

```powershell
$rows = Import-Csv benches/results/47/rounds.csv
$cases = ($rows | Where-Object { $_.run -eq "confirm" -and $_.round -eq "1" }).case -join ","
python -B benches/compare.py 482142a 482142a --study layout --rounds 4 --cpu 8 --inspect --cases $cases --out target/layout-confirm
```

Linux x86-64 GNU under WSL2 on the same host, guest CPU 16,
nightly-2026-08-27, LLVM 23.1.0, bench profile, Valgrind 3.24.0 with matching
debug symbols. Adjust CPU IDs to the available set.

```sh
export RUSTUP_TOOLCHAIN=nightly-2026-08-27
export RUSTFLAGS=-Clink-arg=-Wl,--no-rosegment
taskset -c 16-23 python3 -B benches/compare.py 482142a 482142a --study layout \
  --profile bench --callgrind --quick --rounds 2 --cpu 16 --out target/layout-linux
```

For a production comparison, pass the immediate base and candidate commits,
omit `--quick` and repeat under quiet conditions. Keep raw Criterion samples,
comparison JSON and Callgrind dumps. Use `--cases` to select matched
workloads. Host and guest activity overlapped in these short runs. The
Linux guest provides simulated events on the same physical machine.
Native hardware counters, other CPUs and 32-bit targets remain untested.

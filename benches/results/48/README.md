# Reshape and splice baseline

[Issue #48](https://github.com/Librazy/hive/issues/48) proposes keeping
compatible groups during reshape and reducing list walks during splice.
This [#69](https://github.com/Librazy/hive/issues/69) baseline measures
the existing implementation on both sides.

- **Reshape moved 8,192 values when only 256 were in incompatible groups.**
  In this dense, full case with two incompatible groups, Hive copied 32
  times their payload and requested another 84,520 bytes of storage.
- **Repeated fragmented splice scanned the growing destination.**
  At 8,192 single-group sources the destination walk visited 33,550,336
  nodes. The two active source passes together visited 16,384. Prioritize
  the destination walk and keep dense splice as a regression control.

[Batch counts](counts.csv) include allocation, capacity and structural
counters, plus Linux Callgrind events per API call for both builds.
[Process measurements](rounds.csv) give nanoseconds per call for each
paired round. Tables below show **whole batches**. Times are geometric
means across base processes with observed minima and maxima in brackets.
Windows uses the separate repeat described below. Ir is the simulated
instruction count for one Linux batch, including the profiling callback.

## Reshape

Build 64 groups of `u64` with 8,192 total slots by splicing individual
groups before measurement. Tighten the limits from 64–192 to 96–160.
The all-compatible case uses only 128-slot groups. The few case has one 64-slot
group at the front and one 192-slot group at the back. The many case
has 24 of each. All remaining groups have 128 slots. Both incompatible
cases fail the initial limits check on the first group. The compatible
case checks all 64.

Holes remove each value congruent to 3 modulo 8. A partial tail leaves
the final 17 slots unconstructed before removal. The two factors vary
independently. Verify limits, length, capacity bounds and the full set
of unique values after each call. The table counts live values in
incompatible groups, actual payload copies, Hive allocation calls and
requested bytes during reshape. Peak includes existing Hive storage.

| Case | Live outside limits | Moved | Moved B | Calls | Requested B | Peak B | Windows µs | WSL µs | Ir |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| all dense full | 0 | 0 | 0 | 0 | 0 | 85120 | 0.174 [0.131–0.258] | 0.166 [0.165–0.168] | 586 |
| all dense partial | 0 | 0 | 0 | 0 | 0 | 85120 | 0.152 [0.134–0.170] | 0.174 [0.172–0.176] | 586 |
| all holes full | 0 | 0 | 0 | 0 | 0 | 85120 | 0.107 [0.100–0.122] | 0.109 [0.107–0.110] | 586 |
| all holes partial | 0 | 0 | 0 | 0 | 0 | 85120 | 0.113 [0.102–0.140] | 0.109 [0.109–0.109] | 586 |
| few dense full | 256 | 8192 | 65536 | 104 | 84520 | 169640 | 17.375 [16.839–17.652] | 16.528 [15.844–17.242] | 311016 |
| few dense partial | 239 | 8175 | 65400 | 104 | 84350 | 169470 | 18.508 [16.970–21.126] | 16.422 [15.599–17.289] | 310472 |
| few holes full | 224 | 7168 | 57344 | 90 | 73930 | 159050 | 18.520 [16.150–20.791] | 15.809 [15.253–16.387] | 274453 |
| few holes partial | 209 | 7153 | 57224 | 90 | 73780 | 158900 | 16.614 [15.338–18.796] | 15.013 [14.896–15.131] | 273963 |
| many dense full | 6144 | 8192 | 65536 | 104 | 84520 | 169640 | 17.349 [16.345–19.041] | 16.040 [15.952–16.129] | 310617 |
| many dense partial | 6127 | 8175 | 65400 | 104 | 84350 | 169470 | 17.559 [17.012–18.414] | 16.740 [15.696–17.854] | 310073 |
| many holes full | 5376 | 7168 | 57344 | 90 | 73930 | 159050 | 15.516 [14.655–16.507] | 14.203 [13.874–14.541] | 274382 |
| many holes partial | 5361 | 7153 | 57224 | 90 | 73780 | 158900 | 16.029 [14.946–18.318] | 14.024 [13.655–14.403] | 273892 |

The current compaction frees all 128 original allocations and leaves
capacity equal to the live count in these incompatible cases. Compatible
inputs retain all 8,192 slots. When evaluating a selective implementation,
check retained space alongside fewer copies and allocations. Verify that
values in compatible groups keep their addresses, including around holes
and a partial tail. Compare many-incompatible and all-compatible costs too.

## Splice

Start with an empty destination. Each source has **S** active groups of
eight `u64` slots and **R** additional reserved groups. Fill each active
group, reserve, then erase one interior slot per group for the holes cases.
Time one successful splice per source. Check every value and its address
in destination order, destination capacity, and the empty state and exact
retained capacity of every source. No splice batch requested or freed
Hive storage or allocated scratch.

| Input | Groups | S | R | Calls | Destination visits | Retained slots | Windows ms | WSL ms | Ir |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| dense | 1024 | 1 | 0 | 1024 | 0 | 0 | 0.004 [0.004–0.005] | 0.004 [0.004–0.005] | 102434 |
| holes | 1024 | 1 | 0 | 1024 | 523776 | 0 | 1.010 [0.961–1.048] | 0.665 [0.646–0.685] | 2204699 |
| holes | 1024 | 1 | 2 | 1024 | 523776 | 16384 | 1.029 [1.007–1.057] | 0.633 [0.628–0.638] | 2218011 |
| holes | 1024 | 16 | 0 | 64 | 32256 | 0 | 0.062 [0.060–0.064] | 0.048 [0.047–0.049] | 149339 |
| dense | 2048 | 1 | 0 | 2048 | 0 | 0 | 0.009 [0.009–0.009] | 0.009 [0.009–0.009] | 204834 |
| holes | 2048 | 1 | 0 | 2048 | 2096128 | 0 | 5.819 [5.717–6.050] | 2.596 [2.579–2.613] | 8603675 |
| holes | 2048 | 1 | 2 | 2048 | 2096128 | 32768 | 5.877 [5.723–6.163] | 2.619 [2.536–2.706] | 8630299 |
| holes | 2048 | 16 | 0 | 128 | 130048 | 0 | 0.365 [0.347–0.387] | 0.213 [0.211–0.215] | 560795 |
| dense | 4096 | 1 | 0 | 4096 | 0 | 0 | 0.020 [0.019–0.020] | 0.021 [0.020–0.021] | 409634 |
| holes | 4096 | 1 | 0 | 4096 | 8386560 | 0 | 25.269 [24.532–26.399] | 9.670 [9.547–9.794] | 33984539 |
| holes | 4096 | 1 | 2 | 4096 | 8386560 | 65536 | 25.554 [24.841–26.902] | 10.428 [10.385–10.472] | 34037787 |
| holes | 4096 | 16 | 0 | 256 | 522240 | 0 | 1.582 [1.507–1.628] | 0.890 [0.887–0.893] | 2170139 |
| dense | 8192 | 1 | 0 | 8192 | 0 | 0 | 0.047 [0.045–0.048] | 0.050 [0.048–0.052] | 819234 |
| holes | 8192 | 1 | 0 | 8192 | 33550336 | 0 | 102.968 [100.553–106.331] | 38.236 [37.684–38.797] | 135077915 |
| holes | 8192 | 1 | 2 | 8192 | 33550336 | 131072 | 106.320 [104.513–109.315] | 41.926 [40.215–43.709] | 135184411 |
| holes | 8192 | 16 | 0 | 512 | 2093056 | 0 | 6.777 [6.260–8.261] | 3.577 [3.420–3.741] | 8534555 |

With G active groups and C = G / S calls, every batch made G source
limit checks, G more active visits to sum capacity and R × C visits
to reserved groups. Fragmented batches visited S × C × (C − 1) / 2
destination erasure nodes, including the terminal node of each scan.
Doubling G at fixed S roughly quadrupled these visits. Grouping 16
blocks per source reduced the number of appends but left the quadratic
growth. Dense batches skipped that list entirely. For the implementation,
look for linear total work at fixed S and preserved source reservations.

## Measurement and controls

Both inputs are `482142abde507fe91904c3ee855230f289181ae1`. The runner
overlays this checkout's harness (SHA-256
`822fd2cd9049fa1bc6e06995267af8b263adce3785f15ec865ab6ea5401d90c8`) on two clean snapshots.
Each process measures the operation window only. Setup, validation and
destruction are outside it. The allocation probe runs separately.
[`instrument_blocks`](../../study.py) counts actual copies and node visits
in a second temporary probe build. It resets counters after setup, so
splices used to build reshape inputs do not contribute. The runner checks
each allocation row against the uninstrumented probe and rechecks the
native executable hash. All 28 work and allocation records agreed across
platforms and builds. Both Linux builds matched on all four simulated
events in every case. If the implementation changes, adapt the hooks for
both revisions and update the expected counts in [the tests](../../test_compare.py).

Each round runs two independent builds and repeats the base executable
as a control. The ranges below cover all cases and rounds. Median
deviation is the median absolute distance of a ratio from one.

| Run | Build/base | Median deviation | Control/base | Median deviation |
| --- | ---: | ---: | ---: | ---: |
| win | 0.318–2.331 | 9.0% | 0.297–36.232 | 13.6% |
| linux | 0.818–3.001 | 4.4% | 0.900–1.152 | 3.1% |
| confirm | 0.525–35.333 | 3.5% | 0.524–1.489 | 4.1% |

The first Windows run (`win`) overlapped WSL and verification jobs.
In round three the compatible dense full control took 36.2 times
the base estimate. The Windows repeat (`confirm`) used the same two
executables after checking their hashes, with those jobs finished.
The repeat still had a 35.3× candidate/base ratio for the compatible
full case with holes in round four. In both Windows outliers one of
ten samples accounted for about 97% of the process measurement. The
compatible path takes a fraction of a microsecond, so even a single
millisecond-scale delay can dominate. Both outliers remain in the data.
The Linux candidate also reached 3.0 times the base estimate for
many incompatible groups with a dense partial tail. Use these short
runs for scaling and work attribution. Small timing differences need
longer runs on a quiet machine.

## Reproduction

Use a checkout of [7d3d2b2](https://github.com/Librazy/hive/commit/7d3d2b2f5d258a2d0522481f2f33fb533e89f70c)
for the measured harness. The runner takes benchmark sources from that checkout.

Follow the [paired runner protocol](../../README.md) from the repository
root. Use fresh output directories and adjust CPU IDs as needed. Both
runs used an Intel Core i9-12900KF, x86-64 default ISA, default benchmark
features and the system allocator. The guest shares the physical host.
Other CPUs, native hardware counters and 32-bit targets remain untested.

Windows 11 MSVC, logical CPU 8, LLVM 23.1.8, release profile. Run again
with a different output path to repeat with fresh builds.

```powershell
$env:RUSTUP_TOOLCHAIN = "nightly-2026-12-26"
python -B benches/compare.py 482142a 482142a --study blocks --quick --rounds 4 --cpu 8 --inspect --out target/blocks-win
```

Linux GNU under WSL2, guest CPU 16, LLVM 23.1.0, bench profile,
Valgrind 3.24.0 with matching debug symbols.

```sh
export RUSTUP_TOOLCHAIN=nightly-2026-08-27
export RUSTFLAGS=-Clink-arg=-Wl,--no-rosegment
taskset -c 16-23 python3 -B benches/compare.py 482142a 482142a --study blocks \
  --profile bench --callgrind --quick --rounds 2 --cpu 16 --out target/blocks-linux
```

For an optimization comparison, use the immediate base and candidate
commits, omit `--quick` and keep the raw samples, comparison JSON and
Callgrind dumps. To select two cases, pass
`--cases reshape_few_holes_partial,splice_holes_g8192_s1_r0`.

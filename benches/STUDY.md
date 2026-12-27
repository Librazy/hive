# Scanner and erasure baselines

[Issue #69](https://github.com/Librazy/hive/issues/69) starts with the
[#17 scanner](https://github.com/Librazy/hive/pull/17), group lookup
[#39](https://github.com/Librazy/hive/issues/39) and temporary storage
[#46](https://github.com/Librazy/hive/issues/46). See the
[initial measurements](results/69/README.md) and the
[paired runner](README.md) for the timing protocol.

## Reproduce the experiment

Run from the repository root in a full clone with the two pinned commits and
the scanner's parent. Use a fresh output path for each run. On Windows use
`python` instead of `python3` and set the same environment variables in PowerShell.

```sh
git fetch origin refs/pull/17/head
git cat-file -e 02365bad8fd8395c8230096c936b5c484a91c1fc^{commit}
export RUSTUP_TOOLCHAIN=nightly-2026-12-26
ref=482142abde507fe91904c3ee855230f289181ae1
cases=clear_u8_g128_h8_first_t0,each_u8_g128_h8_first_t0,cycle_u8_g128_h8_first_t0
for pair in AB BC AC; do
  python3 -B benches/compare.py "$ref" "$ref" --study "$pair" --rounds 4 \
    --cases "$cases" --inspect --out "target/study-$pair"
done
```

The first letter names the base, the second the candidate. Ratios are
candidate time divided by base time. All modes use the current checkout's
benchmark harness in isolated snapshots. Production sources stay untouched.

| Pair | Question |
| --- | --- |
| AA | How much do two independent builds of the same tree differ? |
| AB | What does extracting the iterator scanner change with the original clear algorithm? |
| BC | What does switching lightly fragmented clear to that scanner change? |
| AC | What is the combined effect? |

A is the post-#54 reference. B applies only the `src/iter.rs` and
`src/skipfield.rs` changes from `02365bad`. C also applies `src/hive.rs`.
The patch uses `git diff -U1` because a block-size constant appeared next to
an import after #17 branched. The reduced context leaves the patch's changed
lines intact. No old benchmark sources or test changes are applied.

For subsequent optimizations, compare the immediate unmodified base and the
candidate as ordinary Git revisions. Use `--study baseline` to keep the study
cases without patching either tree or injecting counters tied to the old code.

```sh
cargo run --quiet --locked -p hive-benches --bin allocations -- --study
python3 -B benches/compare.py origin/main HEAD --study baseline --quick --rounds 2 \
  --cases erase_raw_reverse_g512_k4,filter_retain_dense --out target/local-check
```

The first command prints the available case names and allocation records.
Omit `--cases` to time all 255 cases. The full matrix can take a long time.
Use `--quick` for screening and remove it for confirmation. All cases are
checked by the allocation pass even when timing a subset.

## Measurement boundaries

The Criterion clock starts after construction of the inputs and stops before
checking results or releasing the input vector. Handles remain in a local
scope borrowed from their owning Hive. The timing, perf, Callgrind and
allocation passes use the same Rust workload and a different measurement
callback. No lifetime extension is needed.

* `--vary noinline,align=5 --inspect` changes the call boundary at
  `study::invoke` or the alignment of LLVM basic blocks. Check the saved
  assembly for the actual caller and its callees. Neither setting forces
  an inlining decision inside Hive. The original suite still uses
  `Batch::run` for its noinline experiment.
* `--counters` uses the same perf FIFO protocol as the original suite.
  `--callgrind --profile bench` on Linux requires Valgrind with matching debug
  symbols. With LLD, set `RUSTFLAGS=-Clink-arg=-Wl,--no-rosegment` if needed.
  For study cases the runner directly profiles the **same executable** used
  for timing. Callgrind collects only within `hive_study_region`, including
  a fixed callback dispatch cost. Different callback types can still produce
  different machine code. Check `inspect-*/assembly.txt` and keep simulated
  events separate from native timings. Study profiles honor `--cases`.
* AA, AB, BC and AC also rebuild only the allocation probe and its dependencies
  with counters in the temporary sources. The native executable's digest is
  checked again afterwards. `work` records whole-batch counts. An occupied
  word contains only live slots. A mixed word contains at least one hole.
  Jumps count nonzero skips, including leading holes. A hole consumed inside
  a mixed word need not cause a jump. Tail visits follow the last word,
  scalar visits use the fallback loop, and dense fast paths bypass both.
  Destruction counts exclude setup and teardown. Each scan case checks its
  values, checksum or final state outside the measurement window.

## Workload keys

**Scanner.** In `clear_u8_g128_h8_first_t0`, 16 groups of capacity 128 each
have eight holes. A final group with `t61` adds 61 constructed slots and
`floor(61 × holes / capacity)` holes. Both cutoffs use constructed slots
within each group. `first` spaces holes starting at slot zero, `offset`
shifts by three, `random` uses a seeded shuffle, and `run` removes a centered
contiguous range. Equal counts need not produce equal word scans.

* `u8` and `u32` have cheap destructors and exercise one- and two-byte
  skipfields. `plain8` and `plain32` have no drop glue. `boxed` owns a
  `Box<u64>` with payload accounting around construction and destruction.
  The private field uses `ManuallyDrop` so reads do not unwrap an option.
* `clear` and `each` report time per live value. `each` uses
  `Hive::iter().for_each`. Dense `skip` skips three quarters plus 17
  values and reports time per summed value, including the cost of skipping.
* `cycle` times one complete fill, retain, traverse, clear and refill after
  reservation. Traversal **and** clear encounter holes before refill. The
  original particle workload instead updates survivors through handles and
  uses Hive iteration only after refill. Only compare isolated and whole
  cases with matching type, capacity, hole count, layout and tail.

**Erasure.** `erase_pinned_reverse_g512_k4` erases 512 groups of four slots.
For each of 64, 128, 256 and 512 groups, one sweep keeps four slots per group
and the other holds 4,096 total slots. Group metadata still grows at fixed
total capacity. Use `setup_live`, address checks and simulated instructions
together when interpreting cache effects. Each of `raw`, `handle` and
`pinned` uses the same permutation. The handle APIs check success with
`unwrap()`. Forward and reverse consume all slots. Firstforward and
firstreverse remove just the first slot of each group. Alternate empties
odd groups in increasing order. Random permutes all slots. Divide checks by
the number erased, and multiply ns/erase by that count to recover batch time.

**Filtering.** `filter_retain_sparse`, `filter_mutate_sparse` and
`filter_unique_sparse` use `retain`, `retain_mut` and `unique_by` on 8,192
values. Sparse removes the last of each 16, cluster removes the last 16
of each 256, and dense removes 15 of every 16. Duplicate runs encode the same
victims for `unique_by`. The mutable predicate increments every visited value.
Normalize by input length, including the first value in the unique run.
`scratch_bytes` includes each growth request in full. `scratch_peak` measures
maximum live scratch. The report also gives Hive storage and capacity.

# Phase 2 benchmark baselines and evidence review

This directory stores the pre-optimization baseline measurements and final
evidence review for [#66](https://github.com/Librazy/hive/issues/66) and
[#69](https://github.com/Librazy/hive/issues/69), tracking Phase 2 of
[#52](https://github.com/Librazy/hive/issues/52) and the evaluation of
[#17](https://github.com/Librazy/hive/pull/17).

All five baseline studies compare two independent builds of the common
post-#54 reference [`482142a`](https://github.com/Librazy/hive/commit/482142abde507fe91904c3ee855230f289181ae1)
with deterministic seed `0x520067` (`5374055`), the system allocator and
repeated-base (`A/A`) controls. See [`benches/README.md`](../README.md) for
the paired runner protocol and [`benches/STUDY.md`](../STUDY.md) for workload
keys and counter definitions.

## Baseline catalog and pinned harnesses

Because subsequent benchmark PRs extended files under `benches/`, each
published report pins the commit whose checkout reproduces its exact
`harness_sha256` digest. The current combined harness on `main`
(`8d7d13bf7dc1b601293f96958de1ca916df5e188fce32675ef9072ed8c92ad03`, from
[`eab0d61`](https://github.com/Librazy/hive/commit/eab0d6116f0c9d34f0fa3bb384ef7c0b7a4b5d1f))
remains backward-compatible with `482142a` and matches every deterministic
allocation and work record in the published `counts.csv` tables below.

| Issue / study | Report & CSVs | Runner flag | Cases | Pinned harness checkout | Recorded `harness_sha256` |
| --- | --- | --- | ---: | --- | --- |
| [#17](https://github.com/Librazy/hive/pull/17) scanner + initial #39/#46 | [`69/README.md`](69/README.md) · [`counts.csv`](69/counts.csv) · [`rounds.csv`](69/rounds.csv) | `--study AA\|AB\|BC\|AC` | 255 | [`f0335e4`](https://github.com/Librazy/hive/commit/f0335e4730be71ac10dda104a2e54f400a56432b) + [`69/measured-harness.patch`](69/measured-harness.patch) | `2d55fb495a66241629c10f9951742e6778edbf6b8c7c624006c72ab76ed82167` |
| [#39](https://github.com/Librazy/hive/issues/39) lookup & [#46](https://github.com/Librazy/hive/issues/46) filtering | [`39-46/README.md`](39-46/README.md) · [`counts.csv`](39-46/counts.csv) · [`rounds.csv`](39-46/rounds.csv) | `--study baseline --work` | 427 (112 timed/profiled) | [`3191d84`](https://github.com/Librazy/hive/commit/3191d8422f5e5a369168e78462c92578c8dd3934) | `de65ae5b4f87d89dd4451222cb9394c82af94ff7654d2e9305701832e25b9662` |
| [#45](https://github.com/Librazy/hive/issues/45) pool release & contention | [`45/README.md`](45/README.md) · [`counts.csv`](45/counts.csv) · [`rounds.csv`](45/rounds.csv) | `--study pool` / `--study contention` (plus `--study cycles`) | 198 + 18 (+ 12 cycles) | [`e625425`](https://github.com/Librazy/hive/commit/e6254255f347036c27970cd87a96795e0f031367) | `d20b3095e5e63b8e53452fdf1ced82bb821021c42da86db0965802cace11a54f` |
| [#47](https://github.com/Librazy/hive/issues/47) group storage & layout | [`47/README.md`](47/README.md) · [`counts.csv`](47/counts.csv) · [`rounds.csv`](47/rounds.csv) | `--study layout` | 120 | [`a01c107`](https://github.com/Librazy/hive/commit/a01c107598c2b412ed1da4585608c8eec86a3ac9) | `4957a450f4d3df900603cb2268a28fca9ba43d570a35ce00f8a3a2974090c8a4` |
| [#48](https://github.com/Librazy/hive/issues/48) reshape & splice | [`48/README.md`](48/README.md) · [`counts.csv`](48/counts.csv) · [`rounds.csv`](48/rounds.csv) | `--study blocks` | 28 (30 with `splice_reshape_*`) | [`7d3d2b2`](https://github.com/Librazy/hive/commit/7d3d2b2f5d258a2d0522481f2f33fb533e89f70c) (`eab0d61` for 30-case setup) | `822fd2cd9049fa1bc6e06995267af8b263adce3785f15ec865ab6ea5401d90c8` |

Summary of baseline verdicts:

- **#17 — Defer.** Cheap byte `clear` at 1/16 holes took ~0.51× of base,
  but full fill/retain/traverse/clear/refill cycles saved only 6–9% and
  extracting the shared scanner slowed dense `u32` `for_each` by 1.68× in the
  default build versus 0.64× with a non-inlined caller on identical inner
  vector loops ([`69/README.md`](69/README.md)). Keep #17 deferred pending
  independent CPU and caller confirmation.
- **Phase 2 (#39, #45, #46, #47, #48) — Confirmed and exercised.** Every
  target pathology (`O(G^2)` sequential/alternating erasures, `O(N * G)`
  random lookups and pool drops, `O(N)` global scratch allocations in
  `retain`/`unique_by`, 2 allocations per group, full-container `reshape`
  relocation and `O(G^2)` fragmented `splice`) was isolated in deterministic
  work/storage counters before landing production changes.

## Cross-revision verification across merged Phase 2 PRs

[`study.py`](../study.py) instruments a disposable second build of the
`allocations` probe, asserts exact CSV row parity against the uninstrumented
probe (`instrumented storage changed`), and re-verifies the native timing
executable's SHA-256 before any Criterion or Callgrind pass runs. Hooks match
both pre- and post-optimization AST sites explicitly and fail if neither is
recognized.

Comparing `482142a` against post-#90 `main` (`9a1a550`) under the combined
harness (`8d7d13bf7dc1b`) confirms the deterministic work and storage shifts
delivered so far and isolates what remains open:

| Area & PR | Representative workload | `482142a` baseline | Post-#90 `main` | Remaining follow-up |
| --- | --- | --- | --- | --- |
| #39 part 1 ([#78](https://github.com/Librazy/hive/pull/78)) | `erase_raw_firstreverse_u32_g8192_k4`<br>`erase_raw_alternate_u32_g8192_k4`<br>`erase_raw_firstforward_u32_g8192_k4` | 33,566,719 checks<br>8,407,040 checks<br>16,383 checks | 32,764 checks<br>20,480 checks<br>16,383 checks | Random erasure (`erase_raw_random_u16_natural_n200000`: 78.20M → 78.33M checks) stays `O(N * G)` pending the #39 active-group directory evaluation. |
| #45 ([#80](https://github.com/Librazy/hive/pull/80)) | `pool_plain_random_g512_k4`<br>`pool_plain_random_g100_k1000` | 203.43 checks/drop (16 B guard)<br>50.52 checks/drop (16 B guard) | 0 checks/drop (24 B guard)<br>0 checks/drop (24 B guard) | [#81](https://github.com/Librazy/hive/issues/81) tracks `Pool::insert` fast-path inlining and direct `Vec` slot placement measured with `--study cycles`. |
| #46 ([#85](https://github.com/Librazy/hive/pull/85)) | `filter_retain_all_u32_n1000000`<br>`filter_retain_fragmented_u32_n8192` | 19 scratch allocs, 8 MiB peak, 3,907 lookups<br>32 KiB scratch peak, 32 lookups | 0 scratch allocs, 0 B peak, 0 lookups<br>0 B scratch peak, 0 lookups | Completed (1,024 singles and 1,024 ranges preserved in place). |
| #47 ([#86](https://github.com/Librazy/hive/pull/86)) | `layout_grow_u32_k128` (33 groups) | 66 allocs (2.0/group), 26,994 B (48 B header) | 33 allocs (1.0/group), 26,796 B (40 B header, 66 B padding) | Completed across all 120 `layout_*` cases (`2.0 → 1.0` allocs/group). |
| #48 ([#90](https://github.com/Librazy/hive/pull/90)) | `reshape_few_dense_full`<br>`reshape_few_holes_full`<br>`splice_holes_g8192_s1_r2`<br>`splice_reshape_holes` | 8,192 moved, 104 allocs, 128 frees<br>7,168 moved, 90 allocs, 128 frees<br>33,550,336 dest erasure visits<br>2,016 dest erasure visits | 256 moved, 2 allocs, 2 frees<br>224 moved, 0 allocs, 2 frees<br>0 dest erasure visits<br>0 dest erasure visits | Completed (`source_capacity_visits` and `source_reserved_visits` also dropped to 0). |

When adapting hooks for future optimizations (such as a sorted active-group
directory in #39), add an explicit branch in [`study.py`](../study.py) so
both the immediate base and candidate compile and count equivalent probes
(counting directory probes separately if `Group::contains_address` is
bypassed), keep workload input assertions distinct from optimization-dependent
outputs such as `capacity_after`, and add unit coverage in
[`test_compare.py`](../test_compare.py).

## Measurement lessons for reviewers

1. **Separate algorithmic work from code-layout sensitivity.** Identical inner
   loops can shift by 20–70% across builds due to caller inlining or basic-block
   alignment (`#54`, `#17`, `#86`). Always inspect paired ratios alongside
   same-binary `A/A` controls, deterministic work/allocation counts, and
   `--vary noinline,align=5 --inspect` when timings reverse across callers or
   hosts.
2. **Match the measurement window to the full tradeoff.** Isolated release
   benchmarks in `--study pool` exclude insertion and `Vec<Guard>` growth;
   `--study cycles` (`#80`) revealed the 24-byte `sret` + `Vec::push` stack-copy
   cost on forward fill despite faster random release.
3. **Avoid untimed setup warming.** Using pre-#48 fragmented `splice` to build
   `reshape` fixtures walked the destination erasure list 2,016 times right
   before the timer started, warming group headers only on the base side
   (`#90`). `blocks.rs` now fragments after dense assembly, `study.py` asserts
   `dest_erasure_visits == 0` during setup, and `splice_reshape_{dense,holes}`
   times the combined sequence explicitly.
4. **Pair header-only filter sweeps with payload-touching and direct-closure
   cases.** Constant-false `retain` on plain `u32` compiles to a header walk,
   whereas `retain_mut` and `unique_by` touch payloads and fragmented whole-group
   removals exercise group retirement (`#85`, `#86`).

## Reproducibility and disposable raw outputs

No single platform is a canonical "gold" timing reference. Published summaries
must be directly comparable without uploading historical raw archives, while
deeper attribution remains reproducible by anyone from a clean checkout:

- **Self-contained in-repo record:** Each family's `README.md`, `counts.csv`
  (deterministic allocation records, structural work counters and per-unit
  simulated Callgrind totals) and `rounds.csv` (every per-round `base`,
  `candidate` and `control` process estimate and run order) are checked into
  Git and verified by [`test_compare.py`](../test_compare.py).
- **On-demand raw artifacts for attribution:** Raw outputs (`comparison.json`,
  Criterion `operations/<case>/new/sample.json`, `callgrind/<side>/*.out` and
  `inspect-<side>/assembly.txt`) exist for deeper attribution—such as
  single-sample OS scheduling outliers, simulated line-by-line event walks or
  disassembly diffs—and can be regenerated on any host using the documented
  commands and pinned revisions.
- **Disposable `target/` run directories:** Keep `target/<run>` locally while
  an active PR investigation is open, then discard it after the paired summary
  is recorded. Because wall time varies with microarchitecture, OS scheduling
  and code placement, each optimization PR pairs its candidate against its
  immediate base in the same session rather than comparing against archived raw
  samples from another machine.

## Environment coverage and untested configurations

- **Published `#69` baseline tables:** Recorded on an Intel Core i9-12900KF in
  two environments sharing one physical host—Windows 11 x86-64 MSVC
  (`nightly-2026-12-26`, LLVM 23.1.8, `release` profile) for 4-round native
  timings and WSL2 Linux x86-64 GNU (`nightly-2026-08-27`, LLVM 23.1.0,
  `bench` profile, Valgrind 3.24.0) for simulated Callgrind `Ir`, `Dr`, `Dw`
  and `Bc + Bi` profiles plus 2-round timings. Background host/guest activity
  overlapped some `--quick` screening runs; confirmed cases used full 20-sample
  rounds as tagged in `rounds.csv`.
- **Supplementary cross-host PR confirmations:** Subsequent Phase 2 reviews
  additionally exercised the runner on Linux x86-64 (`i9-9900K` KVM guest),
  Windows x86-64 (`AMD Ryzen 7 5700G`), and macOS ARM64 (`Apple M1 Pro`) in
  [#78](https://github.com/Librazy/hive/pull/78),
  [#80](https://github.com/Librazy/hive/pull/80),
  [#86](https://github.com/Librazy/hive/pull/86) and
  [#90](https://github.com/Librazy/hive/pull/90).
- **Untested or optional in the baseline CSVs:** Native Linux `perf` hardware
  counters (`--counters`) were not available in the WSL2 baseline environment;
  when requested on hosts without PMU access or `perf`, the runner records
  explicit statuses (`<not supported>`, `<not counted>`,
  `unavailable (requires Linux perf)`, or `unavailable (multiple PMU counts)`)
  rather than zeros. 32-bit and big-endian targets are covered functionally by
  CI Miri (`i686`, `armv7`, `s390x`) and bare-metal `no_std` checks
  (`thumbv7em-none-eabi`), not timed in the baseline CSVs. CI executes all
  benchmark workloads and accounting tests deterministically without wall-clock
  gates.

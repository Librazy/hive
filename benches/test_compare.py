"""Run with python3 -B benches/test_compare.py."""

from functools import partial
import csv
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import study
from compare import (Compiler, build_environment, build_outputs, cargo_messages, common_build,
                     common_compiler, extract_sources, harness, main, pin,
                     measure_cycles, output, parse_allocations, per_operation, read_profiles, report,
                     round_schedule, snapshot, snapshot_parent, summarize)
from diagnostics import parse_stat, profiles, sha256
from sensitivity import digest, overrides, warnings


class ComparisonTests(unittest.TestCase):
    def test_empty_selectors_fail_before_building(self):
        for option in ("--cases", "--vary"):
            for value in ("", "read,", " "):
                with (
                    self.subTest(option=option, value=value),
                    tempfile.TemporaryDirectory() as tmp,
                    patch("sys.argv", ["compare", "a", "b", "--out", tmp + "/run", option, value]),
                    patch("sys.stderr", new_callable=io.StringIO) as err,
                    patch("compare.harness") as files,
                    patch("compare.matrix") as matrix,
                ):
                    with self.assertRaises(SystemExit) as failure:
                        main()
                    self.assertEqual(failure.exception.code, 2)
                    self.assertIn(option, err.getvalue())
                    files.assert_not_called()
                    matrix.assert_not_called()
                    self.assertFalse((Path(tmp) / "run").exists())

    def test_unknown_case_stops_after_first_snapshot_without_creating_output(self):
        with (
            tempfile.TemporaryDirectory() as tmp,
            patch("sys.argv", ["compare", "a", "b", "--out", tmp + "/run", "--inspect",
                               "--cases", "read,clear_ownd"]),
            patch("sys.stderr", new_callable=io.StringIO) as err,
            patch("compare.output", return_value="sha"),
            patch("compare.snapshot", return_value=("binary", {"read": {}}, None, {})) as build,
            patch("compare.inspect_binary") as inspect,
        ):
            with self.assertRaises(SystemExit) as failure:
                main()
            self.assertEqual(failure.exception.code, 2)
            self.assertIn("clear_ownd", err.getvalue())
            build.assert_called_once()
            inspect.assert_not_called()
            self.assertFalse((Path(tmp) / "run").exists())

    def test_matrix_propagates_invalid_selection_without_creating_output(self):
        with (
            tempfile.TemporaryDirectory() as tmp,
            patch("sys.argv", ["compare", "a", "b", "--out", tmp + "/run", "--vary", "noinline",
                               "--cases", "clear_ownd"]),
            patch("sensitivity.subprocess.run", side_effect=subprocess.CalledProcessError(2, [])) as run,
            patch("sys.stdout"),
        ):
            with self.assertRaises(SystemExit) as failure:
                main()
            self.assertEqual(failure.exception.code, 2)
            run.assert_called_once()
            self.assertIn("clear_ownd", run.call_args.args[0])
            self.assertFalse((Path(tmp) / "run").exists())

    def test_native_case_accepts_perf_acknowledgements_with_and_without_nul(self):
        messages = output("cargo", "build", "--locked", "-p", "hive-benches",
                          "--bench", "operations", "--bench", "study", "--bench", "pools",
                          "--bench", "layout", "--bench", "blocks", "--message-format=json")
        binaries, _ = build_outputs(messages)
        with tempfile.TemporaryDirectory() as tmp:
            control, ack = (Path(tmp) / name for name in ("control", "ack"))
            for bench, case in [("operations", "read"), ("study", "erase_pinned_reverse_g64_k4"),
                                ("pools", "pool_plain_forward_g64_k4"), ("layout", "layout_trim_u8_natural"),
                                ("blocks", "reshape_few_holes_partial")]:
                for reply in (b"ack\n", b"ack\n\0"):
                    control.write_bytes(b"")
                    ack.write_bytes(reply * 32)
                    runs = output(binaries[bench], "--native-case", case, control, ack)
                    self.assertEqual(runs, "16")
                    self.assertEqual(control.read_bytes(), b"enable\ndisable\n" * 16)

    def test_block_moves_and_splice_list_visits(self):
        with tempfile.TemporaryDirectory(dir=snapshot_parent()) as tmp:
            root = Path(tmp)
            binary, rows, _, metadata = snapshot(root, "HEAD", harness(), "dev", "blocks")
            work = study.count_work(root, "blocks", "dev", rows)
            self.assertEqual(sha256(Path(binary)), metadata["executables"]["blocks"]["sha256"])
        self.assertEqual(len(rows), 30)
        for name, row in rows.items():
            self.assertEqual(row["items"], row["live_after"], name)
            self.assertEqual(row["scratch_bytes"], 0, name)
            if name.startswith("reshape_"):
                _, mix, pattern, tail = name.split("_")
                bad = {"all": 0, "few": 2, "many": 48}[mix]
                per_group = 112 if pattern == "holes" else 128
                missing = (15 if pattern == "holes" else 17) if tail == "partial" else 0
                live = 64 * per_group - missing
                self.assertEqual((row["groups"], row["incompatible"], row["operations"]), (64, bad, 1), name)
                self.assertEqual(row["items"], live, name)
                self.assertEqual(row["live_incompatible"], bad * per_group - missing if bad else 0, name)
                self.assertEqual(row["capacity_before"], 8192, name)
                retained = (64 - bad) * 128
                missing_slots = max(0, live - retained)
                allocations = (missing_slots + 159) // 160
                self.assertEqual(row["capacity_after"], retained + max(missing_slots, allocations * 96), name)
                self.assertEqual((row["hive_allocs"], row["hive_frees"]), (allocations, bad), name)
                moved = row["live_incompatible"]
                expected = [moved, 8 * moved, 128 if bad else 64, 0, 0, 0, 0]
            elif name.startswith("splice_reshape_"):
                isolated = rows["reshape_all_" + name.removeprefix("splice_reshape_") + "_full"]
                for key in ("groups", "items", "operations", "capacity_before", "capacity_after",
                            "incompatible", "live_incompatible", "source_retained", "hive_allocs", "hive_frees"):
                    self.assertEqual(row[key], isolated[key], (name, key))
                self.assertEqual(row["slots_per_group"], 128, name)
                expected = [0, 0, 64, 64, 0, 0, 0]
            else:
                _, pattern, g, s, r = name.split("_")
                groups, per_source, spare = (int(v[1:]) for v in (g, s, r))
                calls = groups // per_source
                self.assertEqual((row["groups"], row["operations"]), (groups, calls), name)
                self.assertEqual(row["items"], groups * (7 if pattern == "holes" else 8), name)
                self.assertEqual(row["source_retained"], 8 * spare * calls, name)
                self.assertEqual(row["capacity_after"], 8 * groups, name)
                self.assertEqual(row["hive_allocs"] + row["hive_frees"], 0, name)
                expected = [0, 0, 0, groups, 0, 0, 0]
            self.assertEqual(list(work[name].values()), expected, name)
        lines = study.tables(dict(study="blocks", allocations=dict(base=rows, candidate=rows),
                                  work=dict(base=work, candidate=work), summary={"splice_holes_g8192_s1_r2": {}}))
        self.assertIn("Destination erasure visits", "\n".join(lines))
        self.assertTrue(lines[-1].endswith("8192 → 8192 | 0 → 0 | 0 → 0 | 0 → 0 |"))

    def test_block_work_rejects_changed_allocation_rows(self):
        result = subprocess.CompletedProcess([], 0, "case,hive_allocs\nexample,2\n", "hive-work [0,0,0,0,0,0,0]\n")
        with patch("study.instrument"), patch("study.subprocess.run", return_value=result):
            with self.assertRaisesRegex(ValueError, "instrumented storage changed"):
                study.count_work(Path("."), "blocks", "dev", {"example": {"hive_allocs": 1}})

    def test_group_layout_lifecycle_and_storage(self):
        # Exercise the real hook sites in an isolated checkout, including in
        # shallow CI clones. Use the same harness for both accounting passes.
        with tempfile.TemporaryDirectory(dir=snapshot_parent()) as tmp:
            root = Path(tmp)
            _, rows, _, _ = snapshot(root, "HEAD", harness(), "dev", "layout")
            # HEAD may still contain the split layout before committing.
            source = (root / "src/group.rs").read_text(encoding="utf-8")
            calls = 2 if "allocation: NonNull<u8>" in source else 1
            work = study.count_work(root, "layout", "dev", rows)
        self.assertEqual(len(rows), 120)
        for name, row in rows.items():
            _, phase, kind, policy = name.split("_")
            info = work[name]
            n = row["items"]
            self.assertEqual(info["allocs_per_group"], calls, name)
            self.assertEqual(calls * info["groups_freed"], row["hive_frees"], name)
            self.assertEqual(info["index_width"], 1 if kind in ("zst", "u8", "u16") else 2, name)
            if policy == "k128":
                self.assertEqual(info["capacity"], info["groups"] * 128, name)
            if kind == "aligned":
                self.assertEqual(row["alignment"], 64)
            if kind == "odd":
                self.assertEqual(info["slot_padding"], info["capacity"])
            if kind == "u8":
                self.assertEqual(info["link_overhead"], info["capacity"])
            self.assertEqual(row["scratch_allocs"], row["scratch_frees"], name)
            self.assertEqual(row["live_after"], 0 if phase in ("reserve", "drop") else
                             n - (n + 15) // 16 if phase.endswith("holes") else n, name)
            if phase in ("grow", "reserve"):
                self.assertEqual(row["setup_allocs"], 0, name)
                self.assertGreater(row["hive_allocs"], 0, name)
            else:
                self.assertGreater(row["setup_allocs"], 0, name)
                self.assertEqual(row["hive_allocs"], 0, name)
            if phase == "trim":
                self.assertGreater(info["groups_freed"], 0, name)
                self.assertLess(row["capacity_after"], row["capacity_before"], name)
            elif phase == "drop":
                self.assertEqual(info["groups_freed"], info["groups"], name)
                self.assertEqual(row["hive_frees"], row["setup_allocs"], name)
                self.assertEqual(row["hive_live"], 0, name)
            else:
                self.assertEqual(row["hive_frees"], 0, name)
            self.assertEqual(info["bytes_per_live"] is None, phase == "reserve", name)
        lines = study.tables(dict(study="layout", allocations=dict(base=rows, candidate=rows),
                                  work=dict(base=work, candidate=work), summary={"layout_reserve_u8_k128": {}}))
        self.assertIn("Setup allocs", "\n".join(lines))
        self.assertIn("Allocs/group", "\n".join(lines))
        self.assertIn("— → —", lines[-1])

    def test_layout_counts_groups_independently_of_allocator_requests(self):
        # Same two groups of four u32 slots, with two separate allocations
        # per group or a single padded allocation per group.
        row = dict(capacity_before=8, capacity_after=8, live_before=6, live_after=6,
                   setup_frees=0, hive_bytes=0, hive_allocs=0, element_bytes=4)
        for calls, headers, padding in [(4, 96, 0), (2, 80, 12)]:
            requested = headers + 32 + 20 + padding
            row.update(setup_live=requested, hive_live=requested, setup_allocs=calls)
            counts = [2, 8, headers, 32, 20, 0, 0]
            work = study.layout_work("example", row, counts)
            self.assertEqual(work["allocs_per_group"], calls / 2)
            self.assertEqual(work["layout_padding"], padding)
            self.assertEqual(work["bytes_per_live"], requested / 6)
            with self.assertRaisesRegex(ValueError, "layout bytes"):
                study.layout_work("example", row, [2, 8, headers + 20, 32, 20, 0, 0])
            with self.assertRaisesRegex(ValueError, "group capacity"):
                study.layout_work("example", row, [2, 8, headers, 32, 20, 1, 4])

    def test_pool_cycle_matrix_and_phase_accounting(self):
        messages = output("cargo", "build", "--locked", "-p", "hive-benches",
                          "--bench", "cycles", "--message-format=json")
        binaries, _ = build_outputs(messages)
        binary = binaries["cycles"]
        cases = parse_allocations(output(binary, "--list"))
        self.assertEqual(set(cases), {
            f"{pool}_{work}_{order}" for pool in ("pool", "sync")
            for work in ("push", "read", "update") for order in ("forward", "random")
        })
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp) / "round"
            result = measure_cycles(binary, folder, ["--quick"], cases)
            raw = parse_allocations((folder / "cycles.csv").read_text(encoding="utf-8"))
            for name, case in cases.items():
                self.assertEqual((case["operations"], case["slots_per_group"]), (100000, 1000))
                phases = [result[f"{name}.{p}"] for p in ("fill", "shuffle", "clear")]
                self.assertEqual(phases[1] > 0, name.endswith("_random"))
                self.assertAlmostEqual(result[name], sum(phases))
                self.assertEqual(phases[0], raw[name]["fill_ns"] / (100000 * raw[name]["passes"]))
            one = "sync_update_random"
            subset = measure_cycles(binary, Path(tmp) / "subset", ["--quick"], {one: cases[one]})
            self.assertEqual(set(subset), {one, one + ".fill", one + ".shuffle", one + ".clear"})

    def test_pool_release_accounting_and_worker_inventory(self):
        command = ("cargo", "run", "--quiet", "--locked", "-p", "hive-benches", "--bin", "allocations", "--")
        single = parse_allocations(output(*command, "--pool"))
        self.assertEqual(len(single), 198)
        for name, row in single.items():
            groups, slots = (int(part[1:]) for part in name.split("_")[-2:])
            n = groups * slots
            self.assertGreater(row["guard_bytes"], 0, name)
            self.assertEqual((row["items"], row["operations"], row["live_after"], row["capacity_after"]),
                             (n, n, 0, n), name)
            self.assertGreater(row["setup_live"], 0, name)
            self.assertEqual(row["scratch_allocs"], row["scratch_frees"], name)
            frees = n if "_owned_" in name else 0
            self.assertEqual((row["payload_setup"], row["payload_frees"], row["payload_live"]),
                             (8 * frees, frees, 0), name)
        workers = parse_allocations(output(*command, "--contention"))
        self.assertEqual(len(workers), 18)
        for name, row in workers.items():
            self.assertTrue(name.startswith("sync_"))
            self.assertEqual(row["workers"], int(name.split("_w")[-1]))
            self.assertIn(row["workers"], (1, 2, 4))
            self.assertEqual(row["operations"], 100000)
            self.assertNotIn("scratch_allocs", row)
            self.assertEqual(row["guard_bytes"], single["sync_plain_random_g100_k1000"]["guard_bytes"])

    def test_pool_work_reads_case_by_name_and_checks_destructors(self):
        name = "sync_owned_random_g100_k1000"
        rows = {name: {"operations": 100000}}
        for drops in (100000, 0):
            result = subprocess.CompletedProcess([], 0, f"guard_bytes,case\n16,{name}\n",
                                                 f"hive-work [0, 0, 0, 0, 0, 123456, {drops}]\n")
            with patch("study.instrument"), patch("study.subprocess.run", return_value=result):
                if drops:
                    work = study.count_work(Path("."), "pool", "release", rows)
                    self.assertEqual(work[name]["group_checks"], 123456)
                else:
                    with self.assertRaisesRegex(ValueError, "destructors"):
                        study.count_work(Path("."), "pool", "release", rows)

    def test_contention_affinity_keeps_the_cpu_set(self):
        with (
            patch.object(os, "sched_getaffinity", create=True, side_effect=[{2, 4, 8}, {2, 4, 8}, {2, 8}]),
            patch.object(os, "sched_setaffinity", create=True) as set_mask,
        ):
            self.assertEqual(pin(None, contention=True, check_only=True), [2, 4, 8])
            set_mask.assert_not_called()
            self.assertEqual(pin(None, contention=True, cpus=[2, 8]), [2, 8])
            set_mask.assert_called_once_with(0, [2, 8])

    def test_contention_rejects_misleading_measurements_before_writing(self):
        for flags in (["--cpu", "2"], ["--counters"], ["--callgrind"], ["--vary", "noinline"],
                      ["--cpus", "2,2"], ["--cpus", "2,9"], ["--cpus", "2,4"]):
            with (
                self.subTest(flags=flags), tempfile.TemporaryDirectory() as tmp,
                patch("sys.argv", ["compare", "a", "b", "--out", tmp + "/run", "--study", "contention", *flags]),
                patch("sys.stderr", new_callable=io.StringIO) as err,
                patch.object(os, "sched_getaffinity", create=True, return_value={2, 4, 6, 8}),
                patch("compare.output", return_value="sha"),
                patch("compare.snapshot", return_value=("binary", {"case": {"workers": 4}}, None, {})) as build,
            ):
                with self.assertRaises(SystemExit) as failure:
                    main()
                self.assertEqual(failure.exception.code, 2)
                if flags == ["--cpus", "2,4"]:
                    build.assert_called_once()
                    self.assertIn("as many logical CPUs as workers", err.getvalue())
                else:
                    build.assert_not_called()
                self.assertFalse((Path(tmp) / "run").exists())

    def test_baseline_work_and_allocations(self):
        # Exercise the real hooks on a shallow checkout. Timing binaries
        # must survive rebuilding the instrumented allocation probe.
        with tempfile.TemporaryDirectory(dir=snapshot_parent()) as tmp:
            root = Path(tmp)
            binary, rows, _, metadata = snapshot(root, "HEAD", harness(), "dev", "baseline")
            # HEAD can still be the pre-#39 base when testing an uncommitted harness.
            source = (root / "src/hive.rs").read_text(encoding="utf-8")
            legacy = "enum EraseOrder {" in source
            buffered = "unsafe fn erase_selected(" in source
            work = study.count_work(root, "baseline", "dev", rows)
            self.assertEqual(sha256(Path(binary)), metadata["executables"]["study"]["sha256"])
        self.assertEqual(len(rows), 427)
        # Setup holes leave at least one live value per group. Clear
        # retires the partial tail too, even if a cycle reuses it later.
        for name, row in rows.items():
            if name.startswith(("clear_", "cycle_")):
                slots = row["slots_per_group"]
                self.assertEqual(work[name]["groups_retired"], (row["items"] + slots - 1) // slots, name)
            elif name.startswith(("each_", "skip_")):
                self.assertEqual(work[name]["groups_retired"], 0, name)
        # Keep exact implementation checks here, outside the comparison runner.
        for groups in (64, 128, 256, 512, 1024, 2048, 4096, 8192):
            half = groups // 2
            for order, old_checks, checks, retired, removed in [
                ("firstforward", 2 * groups - 1, 2 * groups - 1, 0, groups),
                # Cold walk to the tail, then two checks at the tail and three per predecessor.
                ("firstreverse", groups * (groups + 1) // 2 + groups - 1, 4 * groups - 4, 0, groups),
                # Each odd group is one hop from the previous successor hint.
                ("alternate", 2 * groups + half * (half + 1) // 2, 5 * half, half, 2 * groups),
                # One extra check to reach the second group in each reversed pair.
                ("batches", 4 * groups + half, 4 * groups + half, groups, 4 * groups),
            ]:
                name = f"erase_raw_{order}_u32_g{groups}_k4"
                self.assertEqual(work[name]["group_checks"], old_checks if legacy else checks, name)
                self.assertEqual(work[name]["groups_retired"], retired, name)
                self.assertEqual(work[name]["lookups"], removed, name)
                self.assertEqual(rows[name]["operations"], removed, name)
                self.assertEqual(rows[name]["live_after"], 4 * groups - removed, name)
            if groups <= 512:
                for slots in (4, 4096 // groups):
                    n = groups * slots
                    suffix = f"g{groups}_k{slots}"
                    # Full reverse erasure pays for one cold walk, then each
                    # retired tail leaves the previous group as the next hint.
                    extra = groups * (groups - 1) // 2 if legacy else groups - 1
                    for api in ("raw", "handle", "pinned"):
                        for order, expected in (("forward", n), ("reverse", n + extra)):
                            name = f"erase_{api}_{order}_{suffix}"
                            self.assertEqual(work[name]["group_checks"], expected, name)
                for order in ("forward", "firstforward", "firstreverse", "alternate", "batches", "random"):
                    suffix = f"g{groups}_k4"
                    ref = work[f"erase_raw_{order}_u32_{suffix}"]
                    for api, width in (("raw", "u8"), ("raw", "u16"), ("handle", "u16"), ("pinned", "u16")):
                        name = f"erase_{api}_{order}_{width}_{suffix}"
                        self.assertEqual(work[name], ref, name)
                        self.assertEqual(rows[name]["scratch_bytes"], 0, name)
        for width in ("u8", "u16", "u32"):
            name = f"erase_raw_random_{width}_k255_n200000"
            self.assertEqual(work[name], work["erase_raw_random_u32_k255_n200000"])
            self.assertEqual(work[name]["groups_retired"], 785)
            natural = f"erase_raw_random_{width}_natural_n200000"
            self.assertEqual(rows[natural]["slots_per_group"], 0)
            self.assertEqual(work[natural]["single_erases"], 200000)
            if width != "u32":
                self.assertGreaterEqual(work[natural]["groups_retired"], 785)

        for name, row in rows.items():
            if name.startswith("filter_"):
                self.assertEqual((row["hive_allocs"], row["hive_frees"]), (0, 0), name)
                if not buffered:
                    self.assertEqual((row["scratch_allocs"], row["scratch_frees"],
                                      row["scratch_bytes"], row["scratch_peak"]), (0, 0, 0, 0), name)
                    self.assertEqual((work[name]["lookups"], work[name]["group_checks"]), (0, 0), name)
        for op in ("retain", "mutate", "unique"):
            for n in (1024, 8192, 65536, 1000000):
                name = f"filter_{op}_all_u32_n{n}"
                row = rows[name]
                self.assertEqual(row["live_after"], int(op == "unique"))
                self.assertEqual(row["operations"], n)
                self.assertEqual(row["scratch_allocs"], row["scratch_frees"])
                if buffered:
                    # The Rust target can have a different pointer width from Python.
                    self.assertGreaterEqual(row["scratch_peak"], n - row["live_after"])
                self.assertGreaterEqual(row["scratch_bytes"], row["scratch_peak"])
                self.assertEqual(work[name]["whole_groups"], (n + 255) // 256 - row["live_after"])
            for pattern, live, erased, singles, ranges, whole in [
                ("keep", 8192, 0, 0, 0, 0),
                ("whole", 8192, 4096, 0, 0, 16),
                ("fragmented", 6144, 3072, 1024, 1024, 0),
                ("sparse", 8192, 512, 512, 0, 0),
                ("cluster", 8192, 512, 0, 32, 0),
                ("dense", 8192, 7680, 0, 512, 0),
            ]:
                name = f"filter_{op}_{pattern}_u32_n8192"
                row, w = rows[name], work[name]
                self.assertEqual((row["operations"], row["live_after"]), (live, live - erased), name)
                self.assertEqual((w["single_erases"], w["range_erases"], w["whole_groups"]),
                                 (singles, ranges, whole), name)
                self.assertEqual(row["scratch_allocs"] > 0, buffered and bool(erased), name)
        lines = study.tables(dict(study="baseline", allocations=dict(base=rows, candidate=rows),
                                  work=dict(base=work, candidate=work), summary={"filter_retain_keep_u32_n8192": {}}))
        self.assertIn("Checks/unit", "\n".join(lines))
        self.assertIn("0.000 → 0.000", lines[-1])

    def test_erase_hooks_match_both_revisions_and_reject_unknown_signatures(self):
        current = ("unsafe fn finish_erase(&mut self, group: NonNull<Group<T, A>>, index: u16) {",
                   "unsafe fn move_to_reserved_list(&mut self, group: NonNull<Group<T, A>>, prefer_prev: bool) {")
        old = (current[0].replace(") {", ", order: EraseOrder) {"),
               current[1].replace("prefer_prev: bool", "order: EraseOrder"))
        for pair in (current, old):
            self.assertEqual(study.erase_hooks("\n".join(pair)), pair)
        for invalid in (current[:1], (current[0], old[1]), current + old, current + current):
            with self.assertRaisesRegex(ValueError, "erasure hooks"):
                study.erase_hooks("\n".join(invalid))

    def test_work_requires_cross_revision_baseline(self):
        for flags in ([], ["--study", "AA"], ["--study", "pool"], ["--study", "blocks"]):
            with (
                self.subTest(flags=flags),
                patch("sys.argv", ["compare", "a", "b", "--out", "unused", "--work", *flags]),
                patch("sys.stderr", new_callable=io.StringIO) as err,
                patch("compare.snapshot") as build,
            ):
                with self.assertRaises(SystemExit):
                    main()
                self.assertIn("--work requires --study baseline", err.getvalue())
                build.assert_not_called()

    def test_baseline_allows_lookup_improvements_and_checks_storage(self):
        name = "erase_raw_reverse_g64_k4"
        rows = {name: {"operations": 256}}
        for units in (256, 257):
            result = subprocess.CompletedProcess([], 0, f"case,operations\n{name},{units}\n",
                                                 "hive-work [256,256,0,0,64,256,0]\n")
            with patch("study.instrument"), patch("study.subprocess.run", return_value=result):
                if units == 256:
                    work = study.count_work(Path("."), "baseline", "release", rows)
                    self.assertEqual(work[name]["group_checks"], 256)
                else:
                    with self.assertRaisesRegex(ValueError, "instrumented storage changed"):
                        study.count_work(Path("."), "baseline", "release", rows)

    def test_study_layouts_erase_sweeps_and_scratch(self):
        cases = parse_allocations(output("cargo", "run", "--quiet", "--locked", "-p", "hive-benches",
                                         "--bin", "allocations", "--", "--study"))
        self.assertEqual(len(cases), 255)
        for name, row in cases.items():
            self.assertGreater(row["operations"], 0, name)
            self.assertEqual(row["scratch_allocs"], row["scratch_frees"], name)
            self.assertGreaterEqual(row["peak_live"], row["setup_live"] + row["payload_setup"], name)
        for kind in ("u8", "u32"):
            for shape in ("first", "offset", "random", "run"):
                for holes in (8, 16):
                    tag = f"{kind}_g128_h{holes}_{shape}_t0"
                    live = 16 * (128 - holes)
                    self.assertEqual(cases["clear_" + tag]["operations"], live)
                    self.assertEqual(cases["each_" + tag]["live_after"], live)
                    self.assertEqual(cases["clear_" + tag]["live_after"], 0)
            tail = cases[f"each_{kind}_g240_h15_first_t61"]
            self.assertEqual(tail["live_after"], 16 * 225 + 61 - 3)
            self.assertEqual(tail["capacity_after"], 17 * 240)
        boxed = cases["clear_boxed_g128_h8_first_t0"]
        self.assertEqual(boxed["payload_frees"], 1920)
        self.assertEqual(boxed["peak_live"], boxed["setup_live"] + 1920 * 8)
        for groups in (64, 128, 256, 512):
            for slots in (4, 4096 // groups):
                n = groups * slots
                for order, removed in [("forward", n), ("reverse", n), ("alternate", n // 2),
                                       ("random", n), ("firstforward", groups), ("firstreverse", groups)]:
                    samples = [cases[f"erase_{api}_{order}_g{groups}_k{slots}"]
                               for api in ("raw", "handle", "pinned")]
                    for row in samples:
                        self.assertEqual((row["items"], row["operations"], row["live_after"]),
                                         (n, removed, n - removed))
                        self.assertEqual(row["setup_live"], samples[0]["setup_live"])
                        self.assertEqual(row["scratch_bytes"], 0)
        for removal, kept in [("sparse", 7680), ("dense", 512), ("cluster", 7680)]:
            for op in ("retain", "mutate", "unique"):
                row = cases[f"filter_{op}_{removal}"]
                self.assertEqual((row["operations"], row["live_after"]), (8192, kept))
                self.assertEqual((row["hive_allocs"], row["scratch_allocs"]), (0, 0))
        lines = study.tables(dict(allocations=dict(base=cases, candidate=cases),
                                  summary={"filter_retain_dense": {}}))
        storage = cases["filter_retain_dense"]["setup_live"]
        self.assertIn(f"{storage} → {storage}", lines[-1])

    def test_missing_scanner_history_fails_before_build_or_matrix(self):
        for pair, missing, extra in (("AB", 0, []), ("AC", 1, []), ("BC", 1, ["--vary", "noinline"])):
            with (
                self.subTest(pair=pair), tempfile.TemporaryDirectory() as tmp,
                patch("sys.argv", ["compare", "a", "b", "--out", tmp + "/run", "--study", pair, *extra]),
                patch("sys.stderr", new_callable=io.StringIO) as err,
                patch("compare.output", side_effect=[study.SCANNER] * missing +
                      [subprocess.CalledProcessError(1, "git")]) as git,
                patch("compare.snapshot") as build, patch("compare.matrix") as matrix,
            ):
                with self.assertRaises(SystemExit) as failure:
                    main()
                self.assertEqual(failure.exception.code, 2)
                self.assertEqual(git.call_args.args[-1], study.SCANNER + "^" * missing + "^{commit}")
                self.assertIn("git fetch origin refs/pull/17/head", err.getvalue())
                build.assert_not_called()
                matrix.assert_not_called()
                self.assertFalse((Path(tmp) / "run").exists())

    def test_archive_keeps_committed_line_endings_with_autocrlf(self):
        # Restoring os.environ via putenv can delete empty Git config values
        # on Windows. Limit the override to these subprocesses.
        env = os.environ.copy()
        i = int(env.get("GIT_CONFIG_COUNT", "0"))
        env.update({"GIT_CONFIG_COUNT": str(i + 1), f"GIT_CONFIG_KEY_{i}": "core.autocrlf",
                    f"GIT_CONFIG_VALUE_{i}": "true"})
        with tempfile.TemporaryDirectory() as tmp, patch(
                "compare.subprocess.check_output", partial(subprocess.check_output, env=env)):
            root = Path(tmp)
            extract_sources(root, "HEAD")
            for name in ("src/iter.rs", "src/skipfield.rs", "src/hive.rs"):
                committed = subprocess.check_output(["git", "show", "HEAD:" + name], cwd=study.ROOT)
                self.assertEqual((root / name).read_bytes(), committed)

    def test_scanner_patches_only_the_selected_files_on_the_pinned_tree(self):
        with tempfile.TemporaryDirectory() as tmp, patch("study.subprocess.run") as apply, \
                patch("study.subprocess.check_output", return_value=b"patch") as diff:
            root = Path(tmp)
            with self.assertRaises(ValueError):
                study.apply_variant(root, "other", "C")
            study.apply_variant(root, study.REFERENCE, "A")
            apply.assert_not_called()
            for variant in ("B", "C"):
                study.apply_variant(root, study.REFERENCE, variant)
                args = diff.call_args.args[0]
                self.assertEqual("src/hive.rs" in args, variant == "C")
                self.assertIn("src/iter.rs", args)
                self.assertIn("src/skipfield.rs", args)
                self.assertEqual(apply.call_args.kwargs["cwd"], root)

    def test_instrumented_pass_checks_drops_and_group_visits(self):
        rows = {"clear_u8_g128_h8_first_t0": {"operations": 1920},
                "erase_raw_reverse_g64_k4": {"operations": 256}}
        for drops, checks, error in [(1920, 2272, None), (1919, 2272, "destructors"),
                                     (1920, 256, "address check")]:
            result = subprocess.CompletedProcess(
                [], 0, "case\n" + "\n".join(rows),
                f"hive-work [128, 112, 128, 112, 0, 0, {drops}]\n"
                f"[unrelated cargo output]\nhive-work [0, 0, 0, 0, 0, {checks}, 0]\n")
            with (self.subTest(drops=drops, checks=checks), patch("study.instrument"),
                  patch("study.subprocess.run", return_value=result)):
                if error:
                    with self.assertRaisesRegex(ValueError, error):
                        study.count_work(Path("."), "C", "release", rows)
                else:
                    work = study.count_work(Path("."), "C", "release", rows)
                    self.assertEqual(work["clear_u8_g128_h8_first_t0"]["mixed_words"], 112)
                    self.assertEqual(work["erase_raw_reverse_g64_k4"]["group_checks"], 2272)

    def test_failed_snapshot_excludes_verbose_cargo_commands(self):
        stderr = ("Running PATH=private-path rustc ...\n"
                  "Caused by:\n  process didn't exit successfully: PATH=private-path rustc ...\n")
        diagnostic = json.dumps({"reason": "compiler-message", "message": {
            "level": "error", "message": "type mismatch", "rendered": "error: type mismatch\n --> src/lib.rs:2:1",
        }})
        for stdout, expected in [(diagnostic, "src/lib.rs:2:1"), ("", "without -vv")]:
            build = subprocess.CompletedProcess(["cargo"], 101, "[build] private-path\n" + stdout, stderr)
            with (
                self.subTest(expected=expected),
                tempfile.TemporaryDirectory() as tmp,
                patch("compare.subprocess.check_output", return_value=b""),
                patch("compare.zipfile.ZipFile"),
                patch("compare.subprocess.run", return_value=build) as run,
            ):
                with self.assertRaises(RuntimeError) as caught:
                    snapshot(Path(tmp), "abc123", {}, "release")
                self.assertIn("--message-format=json", run.call_args.args[0])
                self.assertIn(expected, str(caught.exception))
                self.assertNotIn("private-path", str(caught.exception))

    def test_lockfile_and_per_target_codegen_parity(self):
        targets = ("hive", "hive_benches", "operations", "allocations")
        messages = cargo_messages("\n".join(["[hive 0.1.0] cargo:rustc-cfg=example"] + [
            json.dumps({"reason": "compiler-artifact", "target": {"name": target},
                        "profile": {"opt_level": "3"}}) for target in targets]))
        commands = "\n".join(f"  Running rustc --crate-name {target} -C opt-level=3"
                             " -C lto=thin -C codegen-units=1 -C metadata=abcd" for target in targets)
        base = dict(cargo="cargo", lock_sha256="same", profiles=profiles(messages, commands))
        self.assertEqual(base["profiles"]["hive"]["codegen"],
                         ["opt-level=3", "lto=thin", "codegen-units=1"])
        common_build(dict(base=base, candidate=base))
        for key in ("cargo", "lock_sha256"):
            with self.assertRaisesRegex(ValueError, key):
                common_build(dict(base=base, candidate={**base, key: "other"}))
        for change in ["lto=fat", "codegen-units=2"]:
            altered = commands.replace("lto=thin", change, 1)
            with self.assertRaisesRegex(ValueError, "profiles"):
                common_build(dict(base=base, candidate=dict(base, profiles=profiles(messages, altered))))
        self.assertFalse(base["profiles"]["hive"]["incremental"])
        for switch in ['-C "incremental=C:/base dir/cache"', "-C 'incremental=/other dir/cache'",
                       "-C incremental=/tmp/cache", "-Cincremental=/tmp/cache"]:
            with self.subTest(switch=switch):
                altered = commands.replace(" -C metadata", f" {switch} -C metadata", 1)
                actual = profiles(messages, altered)
                expected = {**base["profiles"], "hive": dict(base["profiles"]["hive"], incremental=True)}
                self.assertEqual(actual, expected)
                with self.assertRaisesRegex(ValueError, "profiles"):
                    common_build(dict(base=base, candidate=dict(base, profiles=actual)))
        with self.assertRaisesRegex(ValueError, "incomplete Cargo profile"):
            profiles(messages, "")

    def test_variants_change_one_factor(self):
        flags = ["-C", "link-args=-L/a b"]
        self.assertEqual(overrides("native", "release", flags),
                         {"CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags + ["-Ctarget-cpu=native"])})
        self.assertEqual(overrides("opt=s", "release", flags), {"CARGO_PROFILE_RELEASE_OPT_LEVEL": "s"})
        self.assertEqual(overrides("lto=fat", "bench", flags), {"CARGO_PROFILE_BENCH_LTO": "fat"})
        for variant in ["toolchain=1.100.1", "toolchain=nightly-2026-08-27", "align=5", "noinline"]:
            self.assertEqual(len(overrides(variant, "release", flags)), 1)
        for invalid in ["toolchain=nightly", "../align", "opt=1"]:
            with self.assertRaises(ValueError):
                overrides(invalid, "release", flags)

    def test_interpret_pair_with_absolute_costs(self):
        def sample(a, b):
            return dict(ratio=b/a, base_ns=a, candidate_ns=b, paired_ratios=[b/a], aa_ratios=[1])
        self.assertIn("direction reversed", warnings(sample(10, 12), sample(11, 10)))
        self.assertIn("slower baseline", warnings(sample(10, 12), sample(11, 12))[0])
        self.assertEqual(warnings(sample(10, 12), sample(10, 11)), [])
        run = dict(cpu="CPU", os="OS", target="target",
                   summary={"clear_owned": sample(10, 8), "cycle_owned": sample(100, 110)})
        _, flags = digest({"default": run})
        self.assertIn("opposite to whole cycle", flags["clear_owned"]["default"])
        run["summary"] = {"each_u8_g128_h8_first_t0": sample(10, 8),
                          "cycle_u8_g128_h8_first_t0": sample(100, 110),
                          "clear_u8_g128_h8_run_t0": sample(10, 8)}
        _, flags = digest({"default": run})
        self.assertIn("opposite to whole cycle", flags["each_u8_g128_h8_first_t0"]["default"])
        self.assertFalse(flags["clear_u8_g128_h8_run_t0"]["default"])

    def test_native_events_distinguish_zero_from_unavailable(self):
        events = parse_stat("400;;cycles:u;10;100\n0;;branch-misses:u\n"
                            "<not supported>;;instructions:u\n", 10)
        self.assertEqual(events, {"cycles": 40, "instructions": "<not supported>",
                                  "branch-misses": 0, "cache-misses": "unavailable"})

    def test_hybrid_perf_keeps_counted_pmu_in_either_order(self):
        rows = ["400;;cpu_core/cycles/u;10;100", "<not counted>;;cpu_atom/cycles/u;0;0",
                "<not supported>;;cpu_core/branch-misses/u", "0;;cpu_atom/branch-misses/u",
                "900;;cpu_atom/instructions/", "<not counted>;;cpu_core/cache-misses/u"]
        for order in (rows, reversed(rows)):
            self.assertEqual(parse_stat("\n".join(order), 10), {
                "cycles": 40, "instructions": 90, "branch-misses": 0, "cache-misses": "<not counted>",
            })

    def test_hybrid_perf_does_not_combine_scaled_counts(self):
        rows = "400;;cpu_core/cycles/u;5;50\n200;;cpu_atom/cycles/u;5;50"
        self.assertEqual(parse_stat(rows, 10)["cycles"], "unavailable (multiple PMU counts)")

    def test_arm_perf_preserves_distinct_statuses_in_either_order(self):
        rows = ["400;;armv8_pmuv3_0/cycles/u", "120;;armv8_cortex_a78/instructions/u",
                "0;;apple_firestorm_pmu/branch-misses/u", "900;;armv8_pmuv3_0/other/u",
                "<not counted>;;cpu_core/cache-misses/u", "<not supported>;;cpu_atom/cache-misses/u"]
        for order in (rows, reversed(rows)):
            self.assertEqual(parse_stat("\n".join(order), 10), {
                "cycles": 40, "instructions": 12, "branch-misses": 0,
                "cache-misses": "<not counted> / <not supported>",
            })

    def test_report_preserves_perf_statuses_as_visible_text(self):
        events = parse_stat("<not supported>;;cycles:u\n<not counted>;;instructions:u\n"
                            "0;;branch-misses:u\n120;;cache-misses:u", 10)
        events["branch-misses"] = 0
        events = json.loads(json.dumps(events, sort_keys=True))
        rounds = [{side: {"read": 1.0} for side in ("base", "candidate", "control")}]
        allocations = {"read": dict(scratch_peak=0, peak_live=1, payload_peak=0)}
        markdown = report(dict(
            revisions={"base": "a", "candidate": "b"}, cpu="cpu", os="os", rounds=rounds,
            rustc="rustc", target="target", harness_sha256="hash", rustflags={"base": []},
            allocations={"base": allocations, "candidate": allocations},
            summary={"read": summarize(rounds, "read")}, simulated_callgrind_per_op={},
            native_per_op={"base": {"read": events}},
        ))
        self.assertIn("| read | base | &lt;not supported&gt; | &lt;not counted&gt; | 0.00 | 12.00 |", markdown)
        self.assertEqual(events["cycles"], "<not supported>")
        self.assertEqual(events["instructions"], "<not counted>")

    def test_allocation_executable_to_markdown(self):
        raw = output("cargo", "run", "--quiet", "--locked", "-p", "hive-benches",
                     "--bin", "allocations")
        cases = parse_allocations(raw)
        self.assertEqual(set(cases), {
            "reverse_64", "reverse_128", "reverse_256", "reverse_512", "forward_512",
            "retain_half", "read", "erase_insert", "mixed",
            "particles_periodic", "particles_random", "particles_clustered",
            "clear_plain", "clear_cheap", "clear_owned",
            "traverse_plain", "traverse_cheap", "traverse_owned",
            "cycle_plain", "cycle_cheap", "cycle_owned",
        })
        columns = {
            "seed", "slots_per_group", "items", "operations", "live_after", "capacity_after",
            "setup_allocs", "setup_frees", "setup_bytes", "setup_live", "hive_allocs",
            "hive_frees", "hive_bytes", "hive_live", "scratch_allocs", "scratch_frees",
            "scratch_bytes", "scratch_peak", "peak_live",
            "payload_setup", "payload_allocs", "payload_frees", "payload_bytes",
            "payload_live", "payload_peak",
        }
        for name, row in cases.items():
            self.assertEqual(set(row), columns, name)
            self.assertGreater(row["operations"], 0, name)
        # Use synthetic timings so this checks the report without timing gates.
        rounds = [{side: dict.fromkeys(cases, 1.0) for side in ("base", "candidate", "control")}]
        markdown = report(dict(
            revisions={"base": "a", "candidate": "b"}, cpu="cpu", os="os", rounds=rounds,
            rustc="rustc", target="target", harness_sha256="hash", rustflags={"base": []},
            allocations={"base": cases, "candidate": cases}, simulated_callgrind_per_op={},
            summary={name: summarize(rounds, name) for name in cases},
        ))
        for name, row in cases.items():
            line = next(s for s in markdown.splitlines() if s.startswith(f"| {name} |"))
            peak = row["scratch_peak"]
            self.assertTrue(line.endswith(f"| {peak} → {peak} |"), line)

    def test_snapshot_parent_excludes_checkout_config(self):
        with tempfile.TemporaryDirectory() as tmp:
            parent = Path(tmp).resolve()
            checkout = parent / "checkout"
            (checkout / ".cargo").mkdir(parents=True)
            (checkout / ".cargo/config.toml").write_text(
                '[build]\nrustflags = ["-Ctarget-cpu=native"]\n', encoding="utf-8")
            with patch("compare.ROOT", checkout):
                with patch("tempfile.gettempdir", return_value=tmp):
                    self.assertEqual(snapshot_parent(), parent)
                for path in (checkout, checkout / "target"):
                    with patch("tempfile.gettempdir", return_value=str(path)):
                        with self.assertRaisesRegex(ValueError, "outside the checkout"):
                            snapshot_parent()

    def test_record_build_overrides_only(self):
        overrides = dict.fromkeys([
            "HIVE_DISABLE_OPTIMIZED_TRAVERSAL", "HIVE_DISABLE_ALLOCATOR_EXT",
            "HIVE_DISABLE_BENCH_ALLOCATOR_GATE", "RUSTC_BOOTSTRAP", "RUSTC_WRAPPER",
            "RUSTC_WORKSPACE_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER",
            "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER", "CARGO_BUILD_TARGET",
            "CARGO_PROFILE_BENCH_LTO", "CARGO_ENCODED_RUSTFLAGS",
        ], "1")
        with patch.object(os, "environ", dict(overrides, HIVE_TOKEN="private")):
            self.assertEqual(build_environment(), overrides)

    def test_harness_normalizes_checkout_line_endings(self):
        with patch.object(Path, "read_bytes", return_value=b"abc\n"):
            lf = harness()
        with patch.object(Path, "read_bytes", return_value=b"abc\r\n"):
            self.assertEqual(harness(), lf)
        self.assertEqual(lf["benches/build_probe.rs"], b"abc\n")

    def test_read_cargo_selected_compiler_target_and_flags(self):
        with tempfile.TemporaryDirectory() as tmp:
            messages = "\n".join(map(json.dumps, [
                {"reason": "build-script-executed", "out_dir": str(Path(tmp) / "other")},
                {"reason": "build-script-executed", "out_dir": tmp},
                {"reason": "compiler-artifact", "target": {"name": "operations"},
                 "executable": "operations.exe"},
            ]))
            with self.assertRaisesRegex(ValueError, "expected one benchmark compiler"):
                build_outputs(messages)
            rustc = "rustc 1.100.1\nhost: host-triple\nLLVM version: 23.1.5"
            (Path(tmp) / "hive-bench-compiler.txt").write_text(
                f"target-triple\n{rustc}\n", encoding="utf-8")
            # Missing metadata must not be interpreted as an empty flag list.
            with self.assertRaises(FileNotFoundError):
                build_outputs(messages)
            record = Path(tmp) / "hive-bench-rustflags.txt"
            record.write_bytes(b"")
            (Path(tmp) / "hive-bench-features.txt").write_text("sse,sse2", encoding="utf-8")
            binaries, compiler = build_outputs(messages)
            self.assertEqual(binaries["operations"], "operations.exe")
            self.assertEqual(compiler, Compiler("target-triple", rustc, (), ("sse", "sse2")))
            with self.assertRaisesRegex(ValueError, "target feature mismatch"):
                common_compiler(compiler, compiler._replace(target_features=("sse",)))
            flags = ("-C", "target-cpu=native", "--remap-path-prefix=/with space=/src")
            record.write_bytes("\x1f".join(flags).encode("utf-8"))
            self.assertEqual(build_outputs(messages)[1].rustflags, flags)

    def test_reject_different_compilers_or_targets(self):
        base = Compiler("target", "rustc 1.100.1\ncommit-hash: aaa", ())
        self.assertEqual(common_compiler(base, base), base)
        for candidate in [base._replace(rustc="rustc 1.100.1\ncommit-hash: bbb"),
                          base._replace(target="other")]:
            with self.assertRaisesRegex(ValueError, "compiler or target mismatch"):
                common_compiler(base, candidate)

    def test_compare_effective_flags_in_order(self):
        base = Compiler("target", "rustc", ("-Copt-level=2", "-Copt-level=3"))
        self.assertEqual(common_compiler(base, base), base)
        for flags in [(), ("-Ctarget-cpu=native",), base.rustflags[::-1]]:
            with self.assertRaisesRegex(ValueError, "rustflags mismatch"):
                common_compiler(base, base._replace(rustflags=flags))

    def test_utf8_executable_path_with_cp936_default(self):
        path = r"C:\测试\allocations.exe"
        message = json.dumps({"executable": path}, ensure_ascii=False).encode("utf-8")
        emit = f"import sys; sys.stdout.buffer.write({message!r})"
        # Simulate a Windows default code page even on UTF-8 CI hosts.
        cp936 = partial(subprocess.check_output, encoding="cp936")
        with patch("compare.subprocess.check_output", cp936):
            self.assertEqual(json.loads(output(sys.executable, "-c", emit))["executable"], path)

    def test_balance_measured_pair_and_control_positions(self):
        binaries = {"base": "A", "candidate": "B"}
        schedules = [round_schedule(i, binaries) for i in range(1, 9)]
        self.assertEqual([list(s).index("control") for s in schedules], [2, 2, 0, 0] * 2)
        for i, schedule in enumerate(schedules):
            self.assertEqual(schedule["control"], "A")
            pair = [exe for side, exe in schedule.items() if side != "control"]
            self.assertEqual(pair, ["B", "A"] if i % 2 else ["A", "B"])
        # A fixed cost in any process slot should cancel from the paired ratio.
        rounds = [{side: {"read": cost} for side, cost in zip(s, [13, 12, 10])}
                  for s in schedules]
        result = summarize(rounds, "read")
        self.assertAlmostEqual(result["ratio"], 1.0)
        self.assertLess(min(result["aa_ratios"]), 1.0)
        self.assertGreater(max(result["aa_ratios"]), 1.0)

    def test_pair_by_round_and_preserve_control(self):
        results = summarize([
            {"base": {"read": 10}, "candidate": {"read": 15}, "control": {"read": 9}},
            {"candidate": {"read": 20}, "base": {"read": 20}, "control": {"read": 22}},
        ], "read")
        self.assertEqual(results["paired_ratios"], [1.5, 1.0])
        self.assertEqual(results["aa_ratios"], [0.9, 1.1])
        self.assertAlmostEqual(results["ratio"], 1.5 ** 0.5)
        self.assertAlmostEqual(results["base_ops_s"], 1e9 / results["base_ns"])

    def test_callgrind_columns_are_named_and_normalized(self):
        raw = "events: Ir Dr Dw I1mr Bc Bcm Bi Bim\ntotals: 100 40 20 1 12 2 3 0\n"
        self.assertEqual(per_operation(raw, 10), {
            "instructions": 10, "reads": 4, "writes": 2, "branches": 1.5,
        })

    def test_missing_branch_counts_are_not_zero(self):
        with self.assertRaises(KeyError):
            per_operation("events: Ir Dr Dw\ntotals: 100 40 20\n", 10)

    def test_study_callgrind_reports_unentered_region(self):
        cases = {"scan": {"operations": 8}}
        for totals in ("", "totals:", "totals: 0", "totals: 0 0 0 0 0", "totals: 64 32 16 8 0"):
            with self.subTest(totals=totals), tempfile.TemporaryDirectory() as tmp:
                folder = Path(tmp) / "profiles"

                def dump(*args, **kwargs):
                    (folder / "scan.out").write_text("events: Ir Dr Dw Bc Bi\n" + totals, encoding="utf-8")

                with patch("study.subprocess.run", side_effect=dump):
                    if totals.startswith("totals: 64"):
                        result = study.profile_cases("study", folder, cases, per_operation)
                        self.assertEqual(result["scan"]["instructions"], 8)
                    else:
                        with self.assertRaisesRegex(ValueError, "scan: missing Callgrind region"):
                            study.profile_cases("study", folder, cases, per_operation)

    def test_profiles_must_cover_every_case_after_staging(self):
        cases = {"read": {"operations": 8}}
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            with self.assertRaises(ValueError):
                read_profiles(folder, cases)
            summary = {"id": "read", "profiles": [{"out_paths": ["/staging/read.out"]}]}
            (folder / "summary.json").write_text(json.dumps(summary), encoding="utf-8")
            (folder / "read.out").write_text(
                "events: Ir Dr Dw Bc Bi\ntotals: 64 32 16 8 0\n", encoding="utf-8")
            self.assertEqual(read_profiles(folder, cases)["read"]["instructions"], 8)

    def test_published_baseline_artifacts_and_invariants(self):
        results = study.ROOT / "benches/results"
        index = (results / "README.md").read_text(encoding="utf-8")
        expected = {
            "69": (255, "2d55fb495a66241629c10f9951742e6778edbf6b8c7c624006c72ab76ed82167"),
            "39-46": (427, "de65ae5b4f87d89dd4451222cb9394c82af94ff7654d2e9305701832e25b9662"),
            "45": (198, "d20b3095e5e63b8e53452fdf1ced82bb821021c42da86db0965802cace11a54f"),
            "47": (120, "4957a450f4d3df900603cb2268a28fca9ba43d570a35ce00f8a3a2974090c8a4"),
            "48": (28, "822fd2cd9049fa1bc6e06995267af8b263adce3785f15ec865ab6ea5401d90c8"),
        }
        tables = {}
        for folder, (count, digest_hex) in expected.items():
            readme = (results / folder / "README.md").read_text(encoding="utf-8")
            self.assertIn(digest_hex, readme, folder)
            self.assertIn(digest_hex, index, folder)
            with (results / folder / "counts.csv").open(encoding="utf-8") as handle:
                rows = {row["case"]: row for row in csv.DictReader(handle)}
            self.assertEqual(len(rows), count, folder)
            tables[folder] = rows
            with (results / folder / "rounds.csv").open(encoding="utf-8") as handle:
                rounds = list(csv.DictReader(handle))
            self.assertGreater(len(rounds), 0, folder)
            for row in rounds:
                self.assertIn(row["case"], rows if folder != "45" or not row["case"].endswith(("_w1", "_w2", "_w4"))
                              else {row["case"]}, folder)
                for column in ("base_ns", "candidate_ns") + (() if folder == "69" else ("control_ns",)):
                    self.assertGreater(float(row[column]), 0.0, (folder, row["case"], column))

        # Shared scanner/initial cases in 69 must agree identically with 39-46.
        shared_cols = ("items", "operations", "setup_live", "hive_allocs", "hive_frees", "hive_bytes",
                       "scratch_allocs", "scratch_bytes", "scratch_peak", "payload_peak", "peak_live",
                       "capacity_after", "live_after")
        for name, row69 in tables["69"].items():
            row39 = tables["39-46"][name]
            for col in shared_cols:
                self.assertEqual(int(row69[col]), int(row39[col]), (name, col))
            self.assertEqual(int(row69["A_group_checks"]), int(row39["group_checks"]), name)
            self.assertEqual(int(row69["A_drops"]), int(row39["drops"]), name)

        # Spot-check pre-optimization scaling laws recorded in the baseline CSVs.
        self.assertEqual(int(tables["39-46"]["erase_raw_firstreverse_u32_g8192_k4"]["group_checks"]),
                         8192 * 8193 // 2 + 8191)
        self.assertEqual(int(tables["39-46"]["filter_retain_all_u32_n1000000"]["scratch_peak"]), 8388608)
        self.assertEqual(int(tables["45"]["pool_plain_reverse_g512_k4"]["group_checks"]),
                         2048 + 512 * 511 // 2)
        for name, row in tables["47"].items():
            self.assertEqual(float(row["allocs_per_group"]), 2.0, name)
            self.assertEqual(int(row["seed"]), 5374055, name)
        self.assertEqual(int(tables["48"]["splice_holes_g8192_s1_r2"]["dest_erasure_visits"]),
                         8192 * 8191 // 2)

    def test_pinned_harness_digests_reproduce_when_history_present(self):
        pinned = [
            ("f0335e4730be71ac10dda104a2e54f400a56432b", "benches/results/69/measured-harness.patch",
             "2d55fb495a66241629c10f9951742e6778edbf6b8c7c624006c72ab76ed82167"),
            ("e6254255f347036c27970cd87a96795e0f031367", None,
             "d20b3095e5e63b8e53452fdf1ced82bb821021c42da86db0965802cace11a54f"),
            ("a01c107598c2b412ed1da4585608c8eec86a3ac9", None,
             "4957a450f4d3df900603cb2268a28fca9ba43d570a35ce00f8a3a2974090c8a4"),
            ("7d3d2b2f5d258a2d0522481f2f33fb533e89f70c", None,
             "822fd2cd9049fa1bc6e06995267af8b263adce3785f15ec865ab6ea5401d90c8"),
            ("3191d8422f5e5a369168e78462c92578c8dd3934", None,
             "de65ae5b4f87d89dd4451222cb9394c82af94ff7654d2e9305701832e25b9662"),
        ]
        for rev, _, _ in pinned:
            check = subprocess.run(["git", "cat-file", "-e", rev + "^{commit}"],
                                   cwd=study.ROOT, capture_output=True)
            if check.returncode != 0:
                self.skipTest(f"shallow clone missing baseline commit {rev[:7]}")
        script = (
            "import hashlib, sys; sys.path.insert(0, 'benches'); import compare; "
            "files = compare.harness(); h = hashlib.sha256(); "
            "[h.update(n.encode() + b'\\0' + hashlib.sha256(c).digest()) for n, c in files.items()]; "
            "print(h.hexdigest())"
        )
        for rev, patch_path, expected in pinned:
            with self.subTest(rev=rev[:7]), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                archive = subprocess.check_output(
                    ["git", "-c", "core.autocrlf=false", "archive", "--format=zip", rev], cwd=study.ROOT)
                with zipfile.ZipFile(io.BytesIO(archive)) as tree:
                    tree.extractall(root)
                if patch_path:
                    subprocess.run(["git", "-c", "core.autocrlf=false", "apply", "--no-index", "-"],
                                   input=(root / patch_path).read_bytes(), cwd=root, check=True)
                actual = output(sys.executable, "-B", "-c", script, cwd=root)
                self.assertEqual(actual, expected)

    def test_dual_revision_work_hooks_cover_baseline_and_current_sources(self):
        files = harness()
        revs = ["HEAD"]
        if subprocess.run(["git", "cat-file", "-e", study.REFERENCE + "^{commit}"],
                          cwd=study.ROOT, capture_output=True).returncode == 0:
            revs.append(study.REFERENCE)
        has_scanner = all(
            subprocess.run(["git", "cat-file", "-e", r + "^{commit}"],
                           cwd=study.ROOT, capture_output=True).returncode == 0
            for r in (study.SCANNER, study.SCANNER + "^")
        )
        for rev in revs:
            variants = ["baseline", "pool", "layout", "blocks"]
            if rev == study.REFERENCE:
                variants.append("A")
                if has_scanner:
                    variants.extend(["B", "C"])
            for variant in variants:
                with self.subTest(rev=rev[:7], variant=variant), tempfile.TemporaryDirectory() as tmp:
                    root = Path(tmp)
                    extract_sources(root, rev)
                    for name, data in files.items():
                        dest = root / name
                        dest.parent.mkdir(parents=True, exist_ok=True)
                        dest.write_bytes(data)
                    if variant in ("A", "B", "C"):
                        study.apply_variant(root, study.REFERENCE, variant)
                    study.instrument(root, variant)
                    self.assertIn("pub mod study_work", (root / "src/lib.rs").read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()

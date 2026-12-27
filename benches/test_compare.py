"""Run with python3 -B benches/test_compare.py."""

from functools import partial
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from compare import (Compiler, build_environment, build_outputs, common_compiler, harness,
                     output, parse_allocations, per_operation, read_profiles, report,
                     round_schedule, snapshot_parent, summarize)


class ComparisonTests(unittest.TestCase):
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
        with patch.dict(os.environ, dict(overrides, HIVE_TOKEN="private"), clear=True):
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
            binaries, compiler = build_outputs(messages)
            self.assertEqual(binaries["operations"], "operations.exe")
            self.assertEqual(compiler, Compiler("target-triple", rustc, ()))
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


if __name__ == "__main__":
    unittest.main()

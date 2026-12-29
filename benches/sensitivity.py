"""Run one-factor variants in fresh processes so CPU pinning stays local."""

import json
import os
from pathlib import Path
import re
import subprocess
import sys


def overrides(variant, profile, flags):
    prefix = f"CARGO_PROFILE_{profile.upper()}_"
    if variant == "noinline":
        return {"HIVE_BENCH_NOINLINE": "1"}
    if variant == "native" or re.fullmatch("align=[3456]", variant):
        flag = ("-Ctarget-cpu=native" if variant == "native"
                else f"-Cllvm-args=-align-all-blocks={variant[-1]}")
        return {"CARGO_ENCODED_RUSTFLAGS": "\x1f".join([*flags, flag])}
    if re.fullmatch("opt=[23sz]", variant):
        return {prefix + "OPT_LEVEL": variant[-1]}
    if variant in ("lto=thin", "lto=fat"):
        return {prefix + "LTO": variant.split("=")[1]}
    if re.fullmatch(r"toolchain=(?:nightly-\d{4}-\d{2}-\d{2}|\d+\.\d+\.\d+)", variant):
        return {"RUSTUP_TOOLCHAIN": variant.split("=")[1]}
    raise ValueError(f"unknown variant {variant!r}")


def warnings(primary, current):
    notes = []
    if (primary["ratio"] - 1) * (current["ratio"] - 1) < 0:
        notes.append("direction reversed")
    if (primary["ratio"] > current["ratio"] >= 1 and
            current["base_ns"] > primary["base_ns"]):
        notes.append("smaller relative slowdown with slower baseline")
    return notes


def digest(runs):
    first = runs["default"]
    lines = ["# Sensitivity by workload", "", f"{first['cpu']} · {first['os']} · {first['target']}",
             "", "Ranges span process pairs. Flags describe observations, including noise.", "",
             "| Case | Build | Base ns | Candidate ns | Ratio [range] | A/A range | Flags |",
             "|---|---|---:|---:|---:|---:|---|"]
    flags = {}
    for case, primary in first["summary"].items():
        flags[case] = {}
        for variant, run in runs.items():
            s = run["summary"][case]
            notes = warnings(primary, s)
            if case.startswith(("clear_", "traverse_", "each_")):
                whole = run["summary"].get("cycle_" + case.partition("_")[2])
                if whole and (s["ratio"] - 1) * (whole["ratio"] - 1) < 0:
                    notes.append("opposite to whole cycle")
            flags[case][variant] = notes
            r, aa = s["paired_ratios"], s["aa_ratios"]
            lines.append(f"| {case} | {variant} | {s['base_ns']:.3f} | {s['candidate_ns']:.3f} | "
                         f"{s['ratio']:.3f} [{min(r):.3f}, {max(r):.3f}] | "
                         f"{min(aa):.3f}–{max(aa):.3f} | {', '.join(notes)} |")
    return "\n".join(lines) + "\n", flags


def matrix(args, out):
    variants = args.vary.split(",")
    if len(set(variants)) != len(variants):
        raise ValueError("duplicate variants")
    for variant in variants:
        overrides(variant, args.profile, [])
    # The default comparison creates the parent after it validates case names.
    runs = {}
    for variant in ["default", *variants]:
        folder = out / variant
        refs = ([args.base, args.candidate] if not runs else list(runs["default"]["revisions"].values()))
        command = [sys.executable, "-B", str(Path(__file__).with_name("compare.py")),
                   *refs, "--out", str(folder), "--profile", args.profile, "--rounds", str(args.rounds)]
        for key in ("quick", "counters", "callgrind", "inspect", "work"):
            if getattr(args, key):
                command.append("--" + key)
        for key in ("cases", "cpu", "study"):
            if getattr(args, key) is not None:
                command.extend(["--" + key, str(getattr(args, key))])
        if args.cpus is not None:
            command.extend(["--cpus", ",".join(map(str, args.cpus))])
        env = os.environ.copy()
        if runs:
            env.update(overrides(variant, args.profile, runs["default"]["rustflags"]["base"]))
        print(f"Build {variant}", flush=True)
        try:
            subprocess.run(command, env=env, check=True)
        except subprocess.CalledProcessError as error:
            raise SystemExit(error.returncode) from None
        run = json.loads((folder / "comparison.json").read_text(encoding="utf-8"))
        if runs:
            first = runs["default"]
            for key in ("revisions", "harness_sha256", "target", "affinity", "cpu", "os"):
                if run[key] != first[key]:
                    raise ValueError(f"{key} changed during sensitivity run")
        runs[variant] = run
    markdown, flags = digest(runs)
    results = {"flags": flags, "builds": {v: s["summary"] for v, s in runs.items()}}
    (out / "sensitivity.json").write_text(json.dumps(results, indent=2) + "\n", encoding="utf-8")
    (out / "report.md").write_text(markdown, encoding="utf-8")
    print(markdown)

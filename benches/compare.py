"""Compare two committed Hive revisions using this checkout's benchmark sources."""

import argparse
import csv
import hashlib
from html import escape
import io
import json
import os
import re
from pathlib import Path
import platform
from statistics import geometric_mean
import subprocess
import sys
import tempfile
from typing import NamedTuple
import zipfile

from diagnostics import EVENTS, counters, inspect_binary, profiles, sha256
from sensitivity import matrix
import study

ROOT = Path(__file__).resolve().parents[1]


def output(*cmd, cwd=ROOT, **kwargs):
    # Cargo emits UTF-8 JSON even when Windows uses a different code page.
    return subprocess.check_output(cmd, cwd=cwd, encoding="utf-8", **kwargs).strip()


def harness():
    paths = ["benches/diagnostics.py", "benches/sensitivity.py", "benches/Cargo.toml",
             "benches/build.rs", "benches/operations.rs", "benches/common.rs", "benches/study.rs",
             "benches/study.py", "benches/pools.rs", "benches/measure.rs", "benches/layout.rs", "benches/blocks.rs",
             "benches/cycles.rs", "benches/comparison.rs", "benches/gungraun_comparison.rs", "benches/compare.py"]
    paths.extend(p.relative_to(ROOT).as_posix() for p in (ROOT / "benches/src").rglob("*.rs"))
    files = {p: (ROOT / p).read_bytes() for p in sorted(paths)}
    # Keep the harness self-contained even on revisions predating the shared probe.
    files["benches/build_probe.rs"] = (ROOT / "build_probe.rs").read_bytes()
    # Hash and compile identical text regardless of Git's checkout line endings.
    return {name: source.replace(b"\r\n", b"\n") for name, source in files.items()}


def build_environment():
    keys = {
        "HIVE_DISABLE_OPTIMIZED_TRAVERSAL", "HIVE_DISABLE_ALLOCATOR_EXT",
        "HIVE_BENCH_NOINLINE", "HIVE_DISABLE_BENCH_ALLOCATOR_GATE", "RUSTFLAGS", "RUSTUP_TOOLCHAIN",
        "RUSTC", "RUSTC_BOOTSTRAP", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER",
        "CARGO_BUILD_RUSTC", "CARGO_BUILD_RUSTC_WRAPPER",
        "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER", "CARGO_BUILD_TARGET",
    }
    return {k: v for k, v in os.environ.items() if k in keys
            or k.startswith("CARGO_PROFILE_") or k.endswith("_RUSTFLAGS")}


def snapshot_parent():
    # Cargo and rustup walk up from each snapshot looking for configuration.
    parent = Path(tempfile.gettempdir()).resolve()
    if parent.is_relative_to(ROOT):
        raise ValueError("set TMPDIR to a temporary directory outside the checkout")
    return parent


class Compiler(NamedTuple):
    target: str
    rustc: str
    rustflags: tuple[str, ...]
    target_features: tuple[str, ...] = ()


def build_outputs(messages):
    binaries = {}
    compilers = []
    for line in messages.splitlines():
        obj = json.loads(line)
        if obj.get("executable"):
            binaries[obj["target"]["name"]] = obj["executable"]
        if obj["reason"] == "build-script-executed":
            record = Path(obj["out_dir"]) / "hive-bench-compiler.txt"
            if record.is_file():
                target, _, rustc = record.read_text(encoding="utf-8").partition("\n")
                if not target or not rustc.strip():
                    raise ValueError(f"incomplete compiler record in {record}")
                encoded = record.with_name("hive-bench-rustflags.txt").read_bytes().decode("utf-8")
                flags = tuple(encoded.split("\x1f")) if encoded else ()
                features = record.with_name("hive-bench-features.txt").read_text(encoding="utf-8")
                compilers.append(Compiler(target, rustc.strip(), flags, tuple(filter(None, features.split(",")))))
    if len(compilers) != 1:
        raise ValueError(f"expected one benchmark compiler record, found {len(compilers)}")
    return binaries, compilers[0]


def common_compiler(base, candidate):
    if base.target != candidate.target or base.rustc != candidate.rustc:
        raise ValueError(f"compiler or target mismatch between snapshots:\n"
                         f"base ({base.target}):\n{base.rustc}\n"
                         f"candidate ({candidate.target}):\n{candidate.rustc}")
    if base.rustflags != candidate.rustflags:
        raise ValueError(f"rustflags mismatch between snapshots:\n"
                         f"base: {json.dumps(base.rustflags)}\n"
                         f"candidate: {json.dumps(candidate.rustflags)}")
    if base.target_features != candidate.target_features:
        raise ValueError("target feature mismatch between snapshots")
    return base


def extract_sources(directory, sha):
    # The scanner diff uses committed line endings. The temporary directory
    # used by git apply does not inherit this checkout's core.autocrlf.
    archive = subprocess.check_output(
        ["git", "-c", "core.autocrlf=false", "archive", "--format=zip", sha], cwd=ROOT)
    with zipfile.ZipFile(io.BytesIO(archive)) as tree:
        for name in tree.namelist():
            if not name.startswith("benches/"):
                tree.extract(name, directory)


def benchmark(suite):
    if suite in ("pool", "contention"):
        return "pools"
    if suite in ("layout", "blocks", "cycles"):
        return suite
    return "study" if suite else "operations"


def snapshot(directory, sha, files, profile, suite=None, variant=None):
    extract_sources(directory, sha)
    for name, data in files.items():
        path = directory / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    study.apply_variant(directory, sha, variant)
    bench = benchmark(suite)
    env = dict(os.environ, CARGO_TARGET_DIR=str(directory / "target"))
    build = subprocess.run(
        ["cargo", "build", "--locked", "--profile", profile, "-p", "hive-benches", "-vv",
         "--bench", bench, "--bin", "allocations", "--message-format=json"],
        cwd=directory, env=dict(env, CARGO_TERM_COLOR="never"), capture_output=True, encoding="utf-8")
    messages = cargo_messages(build.stdout)
    if build.returncode:
        detail = compiler_errors(messages) or "No compiler error reported. Retry locally without -vv."
        raise RuntimeError(f"Cargo snapshot build failed for {sha} (exit {build.returncode}):\n{detail}")
    binaries, compiler = build_outputs(messages)
    metadata = dict(lock_sha256=sha256(directory / "Cargo.lock"),
                    profiles=profiles(messages, build.stderr, bench),
                    cargo=output("cargo", "-V", cwd=directory),
                    executables={name: dict(sha256=sha256(Path(path)), bytes=Path(path).stat().st_size)
                                 for name, path in binaries.items()})
    if suite == "cycles":
        raw = output(binaries[bench], "--list", cwd=directory, env=env)
    else:
        probe = ["--" + suite] if suite == "baseline" or bench in ("pools", "layout", "blocks") else ["--study"] if suite else []
        raw = output(binaries["allocations"], *probe, cwd=directory, env=env)
    return binaries[bench], parse_allocations(raw), compiler, metadata


def cargo_messages(stdout):
    # With -vv, Cargo interleaves prefixed build script output with JSON.
    return "\n".join(line for line in stdout.splitlines() if line.startswith("{"))


def compiler_errors(messages):
    # Both "Running" and failure diagnostics in -vv stderr can include the
    # full environment. Only surface structured rustc errors from stdout.
    errors = []
    for line in messages.splitlines():
        record = json.loads(line)
        if record["reason"] == "compiler-message":
            message = record["message"]
            if message["level"] == "error":
                errors.append((message.get("rendered") or message["message"]).rstrip())
    return "\n".join(errors[-10:])


def common_build(builds):
    for key in ("lock_sha256", "cargo", "profiles"):
        if builds["base"][key] != builds["candidate"][key]:
            raise ValueError(f"{key} mismatch between snapshots (see build-mismatch.json)")


def parse_allocations(raw):
    measurements = {}
    for row in csv.DictReader(raw.splitlines()):
        name = row.pop("case")
        if name in measurements:
            raise ValueError(f"duplicate allocation case: {name}")
        measurements[name] = {key: int(value) for key, value in row.items()}
    if not measurements:
        raise ValueError("empty allocation report")
    return measurements


def cpu_list(value):
    try:
        cpus = [int(part) for part in value.split(",")]
    except ValueError:
        raise argparse.ArgumentTypeError("expected comma-separated logical CPU numbers") from None
    if min(cpus) < 0 or len(set(cpus)) != len(cpus):
        raise argparse.ArgumentTypeError("CPU numbers must be distinct and nonnegative")
    return sorted(cpus)


def pin(cpu, *, contention=False, cpus=None, check_only=False):
    # Only change affinity after building. Child processes inherit the mask.
    linux = hasattr(os, "sched_getaffinity")
    if linux:
        allowed = os.sched_getaffinity(0)
    elif os.name == "nt":
        import ctypes as ct
        kernel = ct.WinDLL("kernel32", use_last_error=True)
        process = ct.c_void_p(-1)
        mask, system = ct.c_size_t(), ct.c_size_t()
        if not kernel.GetProcessAffinityMask(process, ct.byref(mask), ct.byref(system)):
            raise ct.WinError(ct.get_last_error())
        allowed = {i for i in range(mask.value.bit_length()) if mask.value >> i & 1}
    else:
        if cpu is not None or cpus is not None:
            raise ValueError("CPU pinning unavailable on this OS")
        return None
    selected = (cpus or sorted(allowed)) if contention else [min(allowed) if cpu is None else cpu]
    if not allowed.issuperset(selected):
        raise ValueError("requested CPU outside process affinity")
    if check_only:
        return selected
    if linux:
        os.sched_setaffinity(0, selected)
        if os.sched_getaffinity(0) != set(selected):
            raise ValueError("could not set requested CPU affinity")
    else:
        if not kernel.SetProcessAffinityMask(process, ct.c_size_t(sum(1 << i for i in selected))):
            raise ct.WinError(ct.get_last_error())
    return selected if contention else selected[0]


def cpu_name():
    if sys.platform == "linux":
        for line in Path("/proc/cpuinfo").read_text(encoding="utf-8").splitlines():
            if line.startswith("model name"):
                return line.split(":", 1)[1].strip()
    if sys.platform == "darwin":
        return output("sysctl", "-n", "machdep.cpu.brand_string")
    if os.name == "nt":
        import winreg
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE,
                            r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") as key:
            return winreg.QueryValueEx(key, "ProcessorNameString")[0].strip()
    return platform.processor() or platform.machine()


def round_schedule(number, binaries):
    # Move the control after each AB/BA pair so neither binary owns the middle slot.
    pair = ("base", "candidate") if number % 2 else ("candidate", "base")
    order = (*pair, "control") if (number - 1) % 4 < 2 else ("control", *pair)
    return {side: binaries["base" if side == "control" else side] for side in order}


def measure(binary, folder, flags, cases):
    folder.mkdir()
    env = dict(os.environ, CRITERION_HOME=str(folder))
    with (folder / "log.txt").open("wb") as log:
        subprocess.run([binary, "--bench", "--noplot", *flags], check=True, env=env,
                       cwd=ROOT, stdout=log, stderr=subprocess.STDOUT)
    result = {}
    for name, case in cases.items():
        path = folder / "operations" / name / "new/sample.json"
        sample = json.loads(path.read_text(encoding="utf-8"))
        result[name] = sum(sample["times"]) / sum(sample["iters"]) / case["operations"]
    return result


def measure_cycles(binary, folder, flags, cases):
    # All three phases must come from the same passes through the pool.
    folder.mkdir()
    raw = output(binary, "--bench", *flags, *cases)
    (folder / "cycles.csv").write_text(raw + "\n", encoding="utf-8")
    rows = parse_allocations(raw)
    if rows.keys() != cases.keys():
        raise ValueError("cycle measurements differ from selected cases")
    result = {}
    for name, row in rows.items():
        operations = row["passes"] * cases[name]["operations"]
        fill, shuffle, clear = row["fill_ns"], row["shuffle_ns"], row["clear_ns"]
        valid_order = shuffle > 0 if name.endswith("_random") else shuffle == 0
        if min(operations, fill, clear) <= 0 or not valid_order:
            raise ValueError(f"invalid cycle measurements for {name}")
        result[name] = (fill + shuffle + clear) / operations
        result[f"{name}.fill"] = fill / operations
        result[f"{name}.shuffle"] = shuffle / operations
        result[f"{name}.clear"] = clear / operations
    return result


def cycle_table(data):
    lines = ["", "Pool cycles in ns/guard, base → candidate. Total includes shuffling for random order.",
             "", "| Case | Guard B | Fill | Shuffle | Clear | Total | Total ratio [range] | A/A range |",
             "|---|---:|---:|---:|---:|---:|---:|---:|"]
    for name, total in data["summary"].items():
        phases = []
        for phase in ("fill", "shuffle", "clear"):
            if phase == "shuffle" and name.endswith("_forward"):
                phases.append("—")
                continue
            s = summarize(data["rounds"], f"{name}.{phase}")
            phases.append(f"{s['base_ns']:.3f} → {s['candidate_ns']:.3f}")
        a, b = (side[name]["guard_bytes"] for side in data["workloads"].values())
        r, aa = total["paired_ratios"], total["aa_ratios"]
        lines.append(f"| {name} | {a} → {b} | " + " | ".join(phases) +
                     f" | {total['base_ns']:.3f} → {total['candidate_ns']:.3f} | "
                     f"{total['ratio']:.3f} [{min(r):.3f}, {max(r):.3f}] | "
                     f"{min(aa):.3f}–{max(aa):.3f} |")
    return lines


def callgrind(directory, folder, cases, profile):
    env = dict(os.environ, CARGO_TARGET_DIR=str(directory / "target"), GUNGRAUN_HOME=str(folder))
    subprocess.run(["cargo", "bench", "--profile", profile, "--locked", "-p", "hive-benches", "--bench",
                    "gungraun_comparison", "--", "*::operations::*", "--save-summary=json"],
                   cwd=directory, env=env, check=True)
    return read_profiles(folder, cases)


def read_profiles(folder, cases):
    result = {}
    for path in folder.rglob("summary.json"):
        summary = json.loads(path.read_text(encoding="utf-8"))
        name = summary["id"]
        profile, = summary["profiles"]
        raw, = profile["out_paths"]
        # Gungraun stages output in a temporary path, then moves it next to
        # summary.json. The embedded absolute path can already be stale.
        contents = path.with_name(Path(raw).name).read_text(encoding="utf-8", errors="replace")
        result[name] = per_operation(contents, cases[name]["operations"])
    if result.keys() != cases.keys():
        raise ValueError(f"missing or unexpected Callgrind profiles: {result.keys() ^ cases.keys()}")
    return result


def per_operation(raw, count, *, region=None):
    fields = {line.split(":")[0]: line.split()[1:] for line in raw.splitlines()
              if line.startswith(("events:", "totals:"))}
    counters = dict(zip(fields.get("events", ()), map(int, fields.get("totals", ()))))
    if region is not None and counters.get("Ir", 0) <= 0:
        raise ValueError(f"{region}: missing Callgrind region, use --profile bench and retain symbols")
    return {"instructions": counters["Ir"] / count, "reads": counters["Dr"] / count,
            "writes": counters["Dw"] / count, "branches": (counters["Bc"] + counters["Bi"]) / count}


def summarize(rounds, name):
    a, b, control = ([r[side][name] for r in rounds] for side in ("base", "candidate", "control"))
    ratios = [y / x for x, y in zip(a, b)]
    noise = [z / x for x, z in zip(a, control)]
    return {"base_ns": geometric_mean(a), "candidate_ns": geometric_mean(b),
            "base_ops_s": 1e9 / geometric_mean(a), "candidate_ops_s": 1e9 / geometric_mean(b),
            "ratio": geometric_mean(ratios), "paired_ratios": ratios, "aa_ratios": noise}


def report(data):
    a, b = (v[:10] for v in data["revisions"].values())
    if "scanner" in data:
        left, right = data["scanner"]["pair"]
        a, b = f"{left} ({a})", f"{right} ({b})"
    lines = [f"## Hive benchmarks — {a} → {b}", "",
             f"{data['cpu']} · {data['os']} · {len(data['rounds'])} paired rounds",
             f"{data['rustc'].splitlines()[0]} · {data['target']} · harness {data['harness_sha256'][:12]}",
             "", "Cargo rustflags for both builds", "", "    " + json.dumps(data["rustflags"]["base"]),
             "", "Geometric means per operation. Brackets show observed ranges across processes."]
    if data.get("study") == "cycles":
        return "\n".join(lines + cycle_table(data)) + "\n"
    if data.get("study") == "contention":
        return "\n".join(lines + study.contention_table(data)) + "\n"
    lines += ["", "| Case | Base ns | Candidate ns | Candidate/base [range] | A/A range | Scratch peak B |",
             "|---|---:|---:|---:|---:|---:|"]
    for name, s in data["summary"].items():
        r, noise = s["paired_ratios"], s["aa_ratios"]
        x, y = (side[name]["scratch_peak"] for side in data["allocations"].values())
        lines.append(f"| {name} | {s['base_ns']:.2f} | {s['candidate_ns']:.2f} | "
                     f"{s['ratio']:.3f} [{min(r):.3f}, {max(r):.3f}] | "
                     f"{min(noise):.3f}–{max(noise):.3f} | {x} → {y} |")
    lines += ["", "Throughput and requested bytes, base → candidate", "",
              "| Case | Units/s | Peak live B | Peak payload B |", "|---|---:|---:|---:|"]
    for name, s in data["summary"].items():
        a, b = (side[name] for side in data["allocations"].values())
        lines.append(f"| {name} | {s['base_ops_s']:.1f} → {s['candidate_ops_s']:.1f} | "
                     f"{a['peak_live']} → {b['peak_live']} | {a['payload_peak']} → {b['payload_peak']} |")
    if "study" in data:
        lines += study.tables(data)
    if "native_per_op" in data:
        lines += ["", "Native user-space events per operation (separate perf run)", "",
                  "| Case | Build | Cycles | Instructions | Branch misses | Cache misses |",
                  "|---|---|---:|---:|---:|---:|"]
        for name in data["summary"]:
            for side, entries in data["native_per_op"].items():
                # Markdown treats perf statuses like <not counted> as HTML tags.
                values = (entries[name][event] for event in EVENTS)
                cells = [f"{v:.2f}" if isinstance(v, (int, float)) else escape(v) for v in values]
                lines.append(f"| {name} | {side} | " + " | ".join(cells) + " |")
    profiles = data["simulated_callgrind_per_op"]
    if profiles:
        lines += ["", "Simulated Callgrind events per operation, base → candidate", "",
                  "| Case | Instructions | Branches | Reads | Writes |", "|---|---:|---:|---:|---:|"]
        for name in data["summary"]:
            before, after = (side[name] for side in profiles.values())
            cells = [f"{before[k]:.2f} → {after[k]:.2f}" for k in
                     ("instructions", "branches", "reads", "writes")]
            lines.append(f"| {name} | " + " | ".join(cells) + " |")
    return "\n".join(lines) + "\n"


def main():
    sys.stdout.reconfigure(errors="replace")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base")
    parser.add_argument("candidate")
    parser.add_argument("--out", type=Path, required=True, help="new output directory")
    parser.add_argument("--cpu", type=int)
    parser.add_argument("--cpus", type=cpu_list, help="logical CPU set for contention, e.g. 0,2,4,6")
    parser.add_argument("--rounds", type=int, default=4)
    parser.add_argument("--quick", action="store_true", help="short smoke measurements")
    parser.add_argument("--profile", choices=["release", "bench"], default="release")
    parser.add_argument("--vary", help="compare default with comma-separated one-factor variants")
    parser.add_argument("--cases", help="comma-separated exact case names for native timings")
    parser.add_argument("--study", choices=["baseline", "AA", "AB", "BC", "AC", "pool", "cycles", "contention", "layout", "blocks"],
                        help="Phase 2 workloads, pool release, cycles, contention, group layout, reshape/splice or pinned #17 variants")
    parser.add_argument("--work", action="store_true",
                        help="collect lookup, filtering and drop counters with --study baseline")
    parser.add_argument("--inspect", action="store_true", help="keep binaries and objdump output")
    parser.add_argument("--counters", action="store_true", help="request optional Linux perf events")
    parser.add_argument("--callgrind", action="store_true", help="also profile under Linux")
    args = parser.parse_args()
    if args.work and args.study != "baseline":
        parser.error("--work requires --study baseline")
    cycles = args.study == "cycles"
    if cycles and (args.counters or args.callgrind):
        parser.error("cycles measures elapsed time only")
    contention = args.study == "contention"
    if contention and (args.cpu is not None or args.counters or args.callgrind):
        parser.error("contention uses wall time only and accepts --cpus instead of --cpu")
    if args.cpus is not None and not contention:
        parser.error("--cpus requires --study contention")
    if contention:
        try:
            available = pin(None, contention=True, cpus=args.cpus, check_only=True)
        except ValueError as error:
            parser.error(str(error))
    if (contention or cycles) and args.vary and "noinline" in args.vary.split(","):
        parser.error("noinline only applies to the single-thread measurement callback")
    if args.rounds < 2 or args.rounds % 2:
        parser.error("use an even number of rounds >= 2 for balanced order")
    if args.callgrind and sys.platform != "linux":
        parser.error("--callgrind requires Linux")
    for option in ("cases", "vary"):
        value = getattr(args, option)
        if value is not None and any(not item.strip() for item in value.split(",")):
            parser.error(f"--{option} requires non-empty comma-separated names")
    parent = snapshot_parent()
    out = args.out.resolve()
    if out.exists():
        parser.error(f"--out already exists: {out}")
    pair = args.study if args.study in ("AA", "AB", "BC", "AC") else None
    if pair and pair != "AA":
        for ref in (study.SCANNER, study.SCANNER + "^"):
            try:
                output("git", "rev-parse", "--verify", "--quiet", ref + "^{commit}")
            except subprocess.CalledProcessError:
                parser.error(f"missing scanner revision {ref}. Fetch #17 and its parent with "
                             "git fetch origin refs/pull/17/head (include history in shallow clones)")
    if args.vary is not None:
        matrix(args, out)
        return
    selected = args.cases.split(",") if args.cases is not None else None
    files = harness()
    digest = hashlib.sha256()
    for name, content in files.items():
        digest.update(name.encode() + b"\0" + hashlib.sha256(content).digest())
    revisions = {side: output("git", "rev-parse", "--verify", "--end-of-options", ref + "^{commit}")
                 for side, ref in [("base", args.base), ("candidate", args.candidate)]}
    if pair and set(revisions.values()) != {study.REFERENCE}:
        parser.error(f"both scanner inputs must be {study.REFERENCE}")
    data = dict(revisions=revisions, harness_sha256=digest.hexdigest(),
                builds={}, cpu=cpu_name(), os=platform.platform(),
                profile=args.profile, features=["std"], allocator="System (global + forwarding probe)",
                build_env=build_environment(),
                rounds=[], simulated_callgrind_per_op={})
    if args.study:
        data["study"] = args.study
    if pair:
        data["scanner"] = dict(pair=pair, patch=study.SCANNER)
    if pair or args.work or args.study in ("pool", "layout", "blocks"):
        data["work"] = {}
    if cycles:
        flags = ["--quick"] if args.quick else []
        data["cycle_args"] = flags
        data["allocator"] = "System (global)"
    else:
        flags = ["--warm-up-time", "0.05" if args.quick else "0.5",
                 "--measurement-time", "0.1" if args.quick else "1",
                 "--sample-size", "10" if args.quick else "20"]
        if args.quick:
            flags += ["--nresamples", "1000"]
        data["criterion_args"] = flags
    rows_key = "workloads" if contention or cycles else "allocations"
    data[rows_key] = {}
    with tempfile.TemporaryDirectory(dir=parent) as tmp:
        binaries = {}
        compilers = {}
        for index, (side, sha) in enumerate(revisions.items()):
            directory = Path(tmp) / side
            variant = pair[index] if pair else None
            binary, rows, compilers[side], data["builds"][side] = snapshot(
                directory, sha, files, args.profile, args.study, variant)
            if side == "base":
                if selected is not None and (unknown := set(selected) - rows.keys()):
                    parser.error(f"unknown cases: {', '.join(sorted(unknown))}")
                if contention and available and len(available) < max(rows[n]["workers"] for n in selected or rows):
                    parser.error("select at least as many logical CPUs as workers or restrict --cases")
                out.mkdir(parents=True)
            binaries[side] = binary
            data[rows_key][side] = rows
            if "work" in data:
                data["work"][side] = study.count_work(directory, variant or args.study, args.profile, rows)
                target = benchmark(args.study)
                if sha256(Path(binary)) != data["builds"][side]["executables"][target]["sha256"]:
                    raise ValueError("instrumentation replaced the native executable")
        try:
            compiler = common_compiler(compilers["base"], compilers["candidate"])
            common_build(data["builds"])
        except ValueError:
            mismatch = {side: {"revision": revisions[side], **info._asdict(), **data["builds"][side]}
                        for side, info in compilers.items()}
            (out / "build-mismatch.json").write_text(json.dumps(mismatch, indent=2) + "\n", encoding="utf-8")
            raise
        data["target_features"] = compiler.target_features
        data["cargo"] = {side: build["cargo"] for side, build in data["builds"].items()}
        data["target"], data["rustc"] = compiler.target, compiler.rustc
        data["rustflags"] = {side: info.rustflags for side, info in compilers.items()}
        base, candidate = data[rows_key].values()
        keys = ("seed", "items", "slots_per_group", "operations", "workers" if contention else "live_after")
        if args.study == "layout":
            keys += ("element_bytes", "alignment", "live_before")
        if args.study == "blocks":
            keys += ("groups", "incompatible", "live_incompatible", "capacity_before", "source_retained")
        if base.keys() != candidate.keys() or any(base[n][k] != candidate[n][k] for n in base for k in keys):
            raise ValueError("workloads differ between revisions")
        if args.inspect:
            data["inspection"] = {side: inspect_binary(path, out / f"inspect-{side}")
                                  for side, path in binaries.items()}
        if args.callgrind and not args.study:
            for side in revisions:
                data["simulated_callgrind_per_op"][side] = callgrind(
                    Path(tmp) / side, out / "callgrind" / side, base, args.profile)
        if selected is not None:
            base = {name: base[name] for name in selected}
        if not cycles and (selected is not None or args.study in ("pool", "contention")):
            flags.append("^operations/(" + "|".join(map(re.escape, base)) + ")$")
        if args.callgrind and args.study:
            for side, binary in binaries.items():
                data["simulated_callgrind_per_op"][side] = study.profile_cases(
                    binary, out / "callgrind" / side, base, per_operation)
        data["affinity"] = pin(args.cpu, contention=contention, cpus=args.cpus)
        if contention and data["affinity"] != available:
            raise ValueError("available CPU set changed during the build")
        if args.counters:
            data["native_per_op"] = {side: counters(path, out / f"perf-{side}", base)
                                     for side, path in binaries.items()}
        measure_round = measure_cycles if cycles else measure
        for number in range(1, args.rounds + 1):
            schedule = round_schedule(number, binaries)
            print(f"Round {number}: {' → '.join(schedule)}", flush=True)
            data["rounds"].append({side: measure_round(binary, out / f"{number}-{side}", flags, base)
                                   for side, binary in schedule.items()})
    data["summary"] = {name: summarize(data["rounds"], name) for name in base}
    (out / "comparison.json").write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    markdown = report(data)
    (out / "report.md").write_text(markdown, encoding="utf-8")
    print(markdown)


if __name__ == "__main__":
    main()

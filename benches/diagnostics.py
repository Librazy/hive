"""Build metadata and optional diagnostics for the paired benchmark runner."""

import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def profiles(messages, verbose, bench="operations"):
    # Cargo's artifact JSON omits LTO, codegen units and incremental mode. Read the actual
    # rustc switches on these clean builds. Never persist -vv environment data.
    targets = {bench, "allocations", "hive", "hive_benches"}
    result = {}
    for line in messages.splitlines():
        artifact = json.loads(line)
        if artifact["reason"] == "compiler-artifact":
            name = artifact["target"]["name"]
            if name in targets:
                result[name] = dict(artifact["profile"])
    for line in verbose.splitlines():
        match = re.search(r"\bRunning .*?--crate-name (\w+) ", line)
        if match and match[1] in result:
            command = line[match.end():]
            flags = re.findall(r"(?:^|\s)-C\s*((?:lto|codegen-units|embed-bitcode|strip|panic|"
                               r"opt-level|debuginfo|debug-assertions|overflow-checks)"
                               r"(?:=[\w-]+)?)(?![\w=-])", command)
            profile = result[match[1]]
            profile["codegen"] = flags
            # Cargo can quote the argument when the cache path contains spaces.
            # Only the mode is comparable across temporary snapshot directories.
            profile["incremental"] = bool(re.search(r"""(?:^|\s)['"]?-C\s*['"]?incremental=""", command))
    if result.keys() != targets or any("codegen" not in profile for profile in result.values()):
        raise ValueError("incomplete Cargo profile records, check verbose rustc command format")
    return result


def inspect_binary(binary, folder):
    folder.mkdir()
    copy = Path(shutil.copy2(binary, folder))
    tool = shutil.which("llvm-objdump") or shutil.which("objdump")
    if not tool:
        return "binary saved, no objdump available"
    with (folder / "assembly.txt").open("wb") as assembly:
        proc = subprocess.run([tool, "-h", "-t", "-d", "-C", str(copy)],
                              stdout=assembly, stderr=subprocess.STDOUT)
    return "assembly.txt" if proc.returncode == 0 else "objdump failed, binary saved"


EVENTS = ("cycles", "instructions", "branch-misses", "cache-misses")


def parse_stat(text, operations):
    counts = {}
    statuses = {event: set() for event in EVENTS}
    for line in text.splitlines():
        fields = line.split(";")
        if len(fields) < 3:
            continue
        name = fields[2].strip().removesuffix(":u")
        pmu = re.fullmatch(r"[A-Za-z0-9_]+/([^/]+)/u?", name)
        if pmu:
            name = pmu[1]
        if name not in EVENTS:
            continue
        try:
            value = float(fields[0]) / operations
        except ValueError:
            if status := fields[0].strip():
                statuses[name].add(status)
            continue
        # A pinned process should have one active PMU. Multiple scaled
        # readings cannot be added or selected by output order.
        counts[name] = value if name not in counts else "unavailable (multiple PMU counts)"
    return {event: counts.get(event, " / ".join(sorted(statuses[event])) or "unavailable")
            for event in EVENTS}


def counters(binary, folder, cases):
    # Run separately from timings. One perf process per case. The benchmark
    # opens both FIFOs and gates counting around the prepared batches.
    if sys.platform != "linux" or not shutil.which("perf"):
        return {name: dict.fromkeys(EVENTS, "unavailable (requires Linux perf)") for name in cases}
    folder.mkdir()
    results = {}
    for name, case in cases.items():
        with tempfile.TemporaryDirectory() as tmp:
            control, ack = (Path(tmp) / f for f in ("control", "ack"))
            os.mkfifo(control)
            os.mkfifo(ack)
            command = ["perf", "stat", "-x", ";", "-D", "-1", "--no-big-num",
                       "--control", f"fifo:{control},{ack}", "-e", ",".join(e + ":u" for e in EVENTS),
                       "--", binary, "--native-case", name, str(control), str(ack)]
            try:
                proc = subprocess.run(command, capture_output=True, env=dict(os.environ, LC_ALL="C"),
                                      encoding="utf-8", errors="replace", timeout=30)
            except subprocess.TimeoutExpired:
                results[name] = dict.fromkeys(EVENTS, "unavailable (perf timeout)")
                continue
            (folder / f"{name}.log").write_text(proc.stderr, encoding="utf-8")
            if proc.returncode != 0:
                results[name] = dict.fromkeys(EVENTS, "unavailable (see perf log)")
            else:
                runs = int(proc.stdout.strip())
                results[name] = parse_stat(proc.stderr, runs * case["operations"])
    return results

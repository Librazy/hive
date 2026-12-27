"""Build metadata and optional diagnostics for the paired benchmark runner."""

import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def profiles(messages, verbose):
    # Cargo's artifact JSON omits LTO, codegen units and incremental mode. Read the actual
    # rustc switches on these clean builds. Never persist -vv environment data.
    targets = {"operations", "allocations", "hive", "hive_benches"}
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

"""Reproduce #17 on the post-#54 tree. Only temporary snapshots are patched."""

import csv
import json
import os
import subprocess
from pathlib import Path

REFERENCE = "482142abde507fe91904c3ee855230f289181ae1"
SCANNER = "02365bad8fd8395c8230096c936b5c484a91c1fc"
ROOT = Path(__file__).resolve().parents[1]


def apply_variant(directory, sha, variant):
    if variant is None:
        return
    if sha != REFERENCE:
        raise ValueError(f"scanner variants require {REFERENCE}")
    if variant == "A":
        return
    paths = ["src/iter.rs", "src/skipfield.rs"]
    if variant == "C":
        paths.append("src/hive.rs")
    # The new DEFAULT_BLOCK_BYTES constant invalidates a context line in hive.rs.
    # One context line preserves all changed lines from the original PR.
    patch = subprocess.check_output(
        ["git", "diff", "--no-ext-diff", "--no-color", "--no-renames", "-U1",
         "--src-prefix=a/", "--dst-prefix=b/", SCANNER + "^", SCANNER, "--", *paths], cwd=ROOT)
    subprocess.run(["git", "-c", "core.autocrlf=false", "apply", "--no-index", "-"],
                   input=patch, cwd=directory, check=True)


COUNTERS = ("occupied_words", "mixed_words", "jumps", "tail_visits", "scalar_visits",
            "group_checks", "drops")


def instrument(root, variant):
    # These hooks are tied to the pinned tree. Never apply by line number or
    # silently return zero when the implementation has changed.
    def edit(name, before, after, occurrences=1, *, limit=-1):
        path = root / name
        src = path.read_text(encoding="utf-8")
        if src.count(before) != occurrences:
            raise ValueError(f"unexpected instrumentation site in {name}: {before}")
        path.write_text(src.replace(before, after, limit), encoding="utf-8", newline="\n")

    with (root / "src/lib.rs").open("a", encoding="utf-8", newline="\n") as lib:
        lib.write("""
#[doc(hidden)]
pub mod study_work {
    use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    static COUNTS: [AtomicUsize; 7] = [const {AtomicUsize::new(0)}; 7];
    pub fn count(i: usize) { COUNTS[i].fetch_add(1, Relaxed); }
    pub fn take() -> [usize; 7] { core::array::from_fn(|i| COUNTS[i].swap(0, Relaxed)) }
}
""")
    if variant != "pool":
        instrument_scanner(edit, variant)
    site = "pub(crate) unsafe fn contains_address(&self, element: *const u8) -> bool {"
    edit("src/group.rs", site, site + " crate::study_work::count(5);")
    for path, site in [("benches/src/study.rs", "impl<T: Copy> Drop for Cheap<T> {"),
                       ("benches/src/application.rs", "impl Drop for Dropped {"),
                       ("benches/src/application.rs", "impl<A: Storage> Drop for Owned<A> {")]:
        site += "\n    fn drop(&mut self) {"
        edit(path, site, site + " hive::study_work::count(6);")
    site = "start_measurement(self.initial);\n        f();"
    edit("benches/src/bin/allocations.rs", site,
         "hive::study_work::take();\n" + site + """
        let work = hive::study_work::take();""")
    site = "assert!(!self.measured.unmatched_free);"
    edit("benches/src/bin/allocations.rs", site, site + ' eprintln!("hive-work {work:?}");')


def instrument_scanner(edit, variant):
    scanner = "src/iter.rs" if variant == "A" else "src/skipfield.rs"
    edit(scanner, "if word == 0 {", "crate::study_work::count(usize::from(word != 0)); if word == 0 {")
    # The scalar loop also serves groups above the cutoff.
    enabled = "group.constructed - group.active_count <= group.constructed / 8" if variant == "A" else "scan_words"
    site = "while index < end {\n" + (" " * (16 if variant == "A" else 8)) + "acc = visit_slot(acc, index)?;"
    edit(scanner, site, site + f"\ncrate::study_work::count(if {enabled} {{3}} else {{4}});")
    # Count nonzero advances, including a leading erased run. Holes consumed
    # directly by a mixed word do not cause an additional jump. In A the third
    # match belongs to DropGuard, outside the two scanner sites shared with B/C.
    site = "index += group.skipfield_at(index) as usize;"
    edit(scanner, site, "if group.skipfield_at(index) != 0 { crate::study_work::count(2); } " + site,
         3 if variant == "A" else 2, limit=2)
    site = "let start = front.index;"
    edit("src/iter.rs", site, site +
         " if start > 0 && start == group.skipfield_at(0) as usize { crate::study_work::count(2); }")
    if variant == "C":
        site = "let first = g.skipfield_at(0) as usize;"
        edit("src/hive.rs", site, site + " if first > 0 { crate::study_work::count(2); }")
    site = "index += g.skipfield_at(index) as usize;\n                    guard.dropped += 1;"
    edit("src/hive.rs", site, "crate::study_work::count(4); if g.skipfield_at(index) != 0 { crate::study_work::count(2); } " + site)


def count_work(directory, variant, profile, rows):
    instrument(directory, variant)
    suite = "--pool" if variant == "pool" else "--study"
    env = dict(os.environ, CARGO_TARGET_DIR=str(directory / "target"))
    result = subprocess.run(["cargo", "run", "--quiet", "--locked", "--profile", profile,
                             "-p", "hive-benches", "--bin", "allocations", "--", suite],
                            cwd=directory, env=env, capture_output=True, encoding="utf-8")
    if result.returncode:
        raise RuntimeError(f"instrumented probe failed for {variant}: {result.stderr[-2000:]}")
    records = [json.loads(line.removeprefix("hive-work ")) for line in result.stderr.splitlines()
               if line.startswith("hive-work ")]
    names = [row["case"] for row in csv.DictReader(result.stdout.splitlines())]
    if names != list(rows):
        raise ValueError("instrumented workloads changed")
    work = {}
    for name, counts in zip(names, records, strict=True):
        work[name] = dict(zip(COUNTERS, counts, strict=True))
        expected = 0
        if variant == "pool":
            expected = 0 if "_plain_" in name else rows[name]["operations"]
        elif name.startswith("cycle_"):
            expected = rows[name]["items"]
        elif name.startswith("clear_") and not name.startswith("clear_plain"):
            expected = rows[name]["operations"]
        if work[name]["drops"] != expected:
            raise ValueError(f"{name}: expected {expected} destructors, got {counts[-1]}")
        if name.startswith("erase_"):
            access, order, groups, slots = name.split("_")[1:]
            groups = int(groups[1:])
            n = rows[name]["operations"]
            checks = work[name]["group_checks"]
            if order == "forward" and checks != n:
                raise ValueError(f"{name}: expected one address check per erase")
            if order == "reverse" and checks != n + groups * (groups - 1) // 2:
                raise ValueError(f"{name}: unexpected reverse address check count")
    return work


def profile_cases(binary, folder, cases, per_operation):
    folder.mkdir(parents=True)
    result = {}
    for name, row in cases.items():
        dest = folder / (name + ".out")
        subprocess.run(["valgrind", "--tool=callgrind", "--collect-atstart=no",
                        "--toggle-collect=hive_study_region", "--branch-sim=yes", "--cache-sim=yes",
                        f"--callgrind-out-file={dest}", f"--log-file={folder / (name + '.log')}",
                        binary, "--profile-case", name], check=True)
        raw = dest.read_text(encoding="utf-8", errors="replace")
        result[name] = per_operation(raw, row["operations"], region=name)
    return result


def contention_table(data):
    cpus = data["affinity"]
    lines = ["", f"SyncPool release on logical CPUs {cpus if cpus else 'unavailable (OS scheduled)'}.",
             "Wall time spans all workers. Allocation and work counters are disabled.", "",
             "| Case | Workers | Guard B | ns/release | Releases/s | Ratio [range] | A/A range |",
             "|---|---:|---:|---:|---:|---:|---:|"]
    for name, s in data["summary"].items():
        a, b = (rows[name] for rows in data["workloads"].values())
        r, aa = s["paired_ratios"], s["aa_ratios"]
        lines.append(f"| {name} | {a['workers']} | {a['guard_bytes']} → {b['guard_bytes']} | "
                     f"{s['base_ns']:.2f} → {s['candidate_ns']:.2f} | "
                     f"{s['base_ops_s']:.1f} → {s['candidate_ops_s']:.1f} | "
                     f"{s['ratio']:.3f} [{min(r):.3f}, {max(r):.3f}] | {min(aa):.3f}–{max(aa):.3f} |")
    return lines


def tables(data):
    lines = []
    if "scanner" in data:
        lines += ["", "Scanner reference `" + REFERENCE + "`, patch `" + SCANNER + "`.",
                  "A is unchanged, B extracts the iterator scanner, C also changes clear."]
    lines += ["", "Requested storage per batch (base → candidate)", "",
             "| Case | Units | Setup live B | Hive allocs | Hive B | Hive live B | Scratch cumulative B | Capacity |",
             "|---|---:|---:|---:|---:|---:|---:|---:|"]
    for name in data["summary"]:
        a, b = (side[name] for side in data["allocations"].values())
        cells = [f"{a[k]} → {b[k]}" for k in ("setup_live", "hive_allocs", "hive_bytes",
                                             "hive_live", "scratch_bytes", "capacity_after")]
        lines.append(f"| {name} | {a['operations']} | " + " | ".join(cells) + " |")
    if data.get("study") == "pool":
        lines += ["", "Isolated release, base → candidate", "",
                  "| Case | Guard B | Address checks/release | Destructors | Payload frees |", "|---|---:|---:|---:|---:|"]
        for name in data["summary"]:
            a, b = (rows[name] for rows in data["allocations"].values())
            x, y = (rows[name] for rows in data["work"].values())
            n = a["operations"]
            lines.append(f"| {name} | {a['guard_bytes']} → {b['guard_bytes']} | "
                         f"{x['group_checks']/n:.3f} → {y['group_checks']/n:.3f} | "
                         f"{x['drops']} → {y['drops']} | {a['payload_frees']} → {b['payload_frees']} |")
    elif "work" in data:
        lines += ["", "Instrumented work per batch (base → candidate)", "",
                  "| Case | Occupied words | Mixed words | Jumps | Tail visits | Scalar visits | Address checks | Drops |",
                  "|---|---:|---:|---:|---:|---:|---:|---:|"]
        for name in data["summary"]:
            a, b = (side[name] for side in data["work"].values())
            cells = [f"{a[k]} → {b[k]}" for k in COUNTERS]
            lines.append(f"| {name} | " + " | ".join(cells) + " |")
    return lines

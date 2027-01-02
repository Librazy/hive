"""Measure Phase 2 workloads and reproduce #17. Only temporary snapshots are patched."""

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
    # These hooks depend on specific definitions. Never apply by line number or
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
    pub fn add(i: usize, n: usize) { COUNTS[i].fetch_add(n, Relaxed); }
    pub fn count(i: usize) { add(i, 1); }
    pub fn take() -> [usize; 7] { core::array::from_fn(|i| COUNTS[i].swap(0, Relaxed)) }
}
""")
    if variant == "layout":
        instrument_layout(edit)
        return
    if variant == "blocks":
        instrument_blocks(edit, (root / "src/hive.rs").read_text(encoding="utf-8"))
    else:
        if variant == "baseline":
            instrument_baseline(edit, (root / "src/hive.rs").read_text(encoding="utf-8"))
        elif variant != "pool":
            instrument_scanner(edit, variant)
        instrument_lookup_and_drops(edit, (root / "src/group.rs").read_text(encoding="utf-8"))
    site = "start_measurement(self.initial);\n        f();"
    reset = "hive::study_work::take();"
    if variant == "blocks":
        # A pre-#48 splice walk during setup warms the next timed header scan.
        visits = BLOCK_COUNTERS.index("dest_erasure_visits")
        reset = f'assert_eq!(hive::study_work::take()[{visits}], 0, "erasure-list scan during setup");'
    edit("benches/src/bin/allocations.rs", site,
         reset + "\n" + site + """
        let work = hive::study_work::take();""")
    site = "assert!(!self.measured.unmatched_free);"
    edit("benches/src/bin/allocations.rs", site, site + ' eprintln!("hive-work {work:?}");')


def instrument_lookup_and_drops(edit, source):
    # Fused groups access the payload through the original allocation pointer.
    receiver = "this: NonNull<Self>" if "fn contains_address(this:" in source else "&self"
    site = f"pub(crate) unsafe fn contains_address({receiver}, element: *const u8) -> bool {{"
    edit("src/group.rs", site, site + " crate::study_work::count(5);")
    for path, site in [("benches/src/study.rs", "impl<T: Copy> Drop for Cheap<T> {"),
                       ("benches/src/application.rs", "impl Drop for Dropped {"),
                       ("benches/src/application.rs", "impl<A: Storage> Drop for Owned<A> {")]:
        site += "\n    fn drop(&mut self) {"
        edit(path, site, site + " hive::study_work::count(6);")


BLOCK_COUNTERS = ("values_moved", "bytes_moved", "reshape_checks", "source_checks",
                  "source_capacity_visits", "source_reserved_visits", "dest_erasure_visits")


def instrument_blocks(edit, source):
    path = "src/hive.rs"
    selective = "unsafe fn evacuate_groups(" in source
    if selective == ("fn groups_fit_limits(" in source):
        raise ValueError("unknown reshape implementation")
    site = "core::ptr::copy_nonoverlapping(cur.element, slot.as_mut_ptr(), 1);"
    edit(path, site, site + """
                    crate::study_work::count(0);
                    crate::study_work::add(1, core::mem::size_of::<T>());""", 2 if selective else 1)
    check = "if (*gp).capacity < limits.min || (*gp).capacity > limits.max {"
    if selective:
        # Count both classification and unlink checks. Capacity is summed
        # during validation, so only a separate walk costs extra visits.
        for counter, suffix in [(2, "\n                        self.reshape_from(group, limits);"),
                                (2, "\n                excluded +="),
                                (2, "\n                self.unlink_group(group, true);"),
                                (3, "\n                    return Err(IncompatibleSplice);")]:
            site = check + suffix
            edit(path, site, f"crate::study_work::count({counter}); " + site)
        for site in ("source_active_capacity += (*gp).capacity as usize;",
                     "source.capacity -= source_active_capacity;",
                     "self.erasure_groups_tail = source.erasure_groups_tail.take();"):
            edit(path, site, site)
        return
    check += "\n                    "
    # Count the first destination node too, even for a one-node list.
    for counter, site in [(2, check + "return false;"),
                          (3, check + "return Err(IncompatibleSplice);"),
                          (4, "                capacity += (*gp).capacity as usize;"),
                          (5, "source.capacity += (*gp).capacity as usize;"),
                          (6, "let mut tail = dest_head;"),
                          (6, "tail = next;")]:
        edit(path, site, f"crate::study_work::count({counter}); " + site)


def block_work(name, row, counts):
    work = dict(zip(BLOCK_COUNTERS, counts, strict=True))
    if work["bytes_moved"] != 8 * work["values_moved"] or work["values_moved"] < row["live_incompatible"]:
        raise ValueError(f"{name}: inconsistent u64 moves")
    if name.startswith("splice_") and row["capacity_after"] + row["source_retained"] != row["capacity_before"]:
        raise ValueError(f"{name}: inconsistent splice capacity")
    return work


BASELINE_COUNTERS = ("lookups", "single_erases", "range_erases", "whole_groups",
                     "groups_retired", "group_checks", "drops")


def erase_hooks(source):
    # The candidate harness instruments both sides of #39. Require one
    # consistent pair of signatures, including on shallow checkouts.
    finish = "unsafe fn finish_erase(&mut self, group: NonNull<Group<T, A>>, index: u16"
    retire = "unsafe fn move_to_reserved_list(&mut self, group: NonNull<Group<T, A>>"
    pairs = [(finish + ", order: EraseOrder) {", retire + ", order: EraseOrder) {"),
             (finish + ") {", retire + ", prefer_prev: bool) {")]
    matches = [pair for pair in pairs if all(site in source for site in pair)]
    if len(matches) != 1 or source.count(finish) != 1 or source.count(retire) != 1:
        raise ValueError("unexpected erasure hooks in src/hive.rs")
    return matches[0]


def instrument_baseline(edit, source):
    # Count partial and whole-group erase paths separately. The last
    # single-slot erase in a group also retires that group.
    finish, retire = erase_hooks(source)
    sites = [
        "let group = self.find_group_for(byte_ptr)?;",
        finish,
        "unsafe fn finish_range_erase(&mut self, group: NonNull<Group<T, A>>, index: u16, len: u16) {",
        # The buffered filter predates both the lookup and filtering changes.
        "self.drop_selected(group, &selected[..count]);" if "unsafe fn erase_selected(" in source
        else "self.hive.finish_group_erase(group, false);",
        retire,
    ]
    for counter, site in enumerate(sites):
        edit("src/hive.rs", site, site + f" crate::study_work::count({counter});")

    # Clear retires the active chain in one splice. Walk it only in the
    # work probe, before the tail links to any previously reserved groups.
    site = "unsafe { (*tail.as_ptr()).next = self.reserved_groups };"
    edit("src/hive.rs", site, """let mut active = self.head;
        while let Some(group) = active {
            crate::study_work::count(4);
            // SAFETY: The active chain is intact until the splice below.
            active = unsafe { (*group.as_ptr()).next };
        }
        """ + site)


def instrument_layout(edit):
    # Count logical groups independently of how many allocations each uses.
    # Include setup and the timed window. Ignore teardown between batches.
    site = "pub(crate) fn allocate(\n        capacity: u16,\n        prev: Option<NonNull<Group<T, A>>>,\n" \
           "        allocator: A,\n    ) -> NonNull<Group<T, A>>\n    where\n        A: Clone,\n    {"
    edit("src/group.rs", site, site + """
        crate::study_work::count(0);
        crate::study_work::add(1, capacity as usize);
        crate::study_work::add(2, size_of::<Self>());
        crate::study_work::add(3, Self::SLOT_SIZE * capacity as usize);
        crate::study_work::add(4, Self::index_size() * (capacity as usize + 1));""")
    site = "pub(crate) unsafe fn deallocate_group(this: NonNull<Group<T, A>>) {\n        let g = this.as_ref();"
    edit("src/group.rs", site, site + """
        crate::study_work::count(5);
        crate::study_work::add(6, g.capacity as usize);""")
    site = "let s = c.run_in(Forward, &mut probe);"
    edit("benches/src/bin/allocations.rs", site, "hive::study_work::take();\n            " + site)
    site = "assert!(!self.measured.unmatched_free);"
    edit("benches/src/bin/allocations.rs", site, site + ' eprintln!("hive-work {:?}", hive::study_work::take());')


def layout_work(name, row, counts):
    groups, capacity, headers, slots, indices, freed, released = counts
    # No group is released before the high-water mark in these workloads.
    if (not groups or freed > groups or capacity != max(row["capacity_before"], row["capacity_after"])
            or capacity - released != row["capacity_after"] or row["setup_frees"]):
        raise ValueError(f"{name}: inconsistent group capacity")
    requested = row["setup_live"] + row["hive_bytes"]
    padding = requested - headers - slots - indices
    index_width, remainder = divmod(indices, capacity + groups)
    # Vacant slots must fit two free-list links before rounding the stride.
    links = capacity * max(0, 2 * index_width - row["element_bytes"])
    slot_padding = slots - capacity * row["element_bytes"] - links
    if (remainder or index_width not in (1, 2) or min(padding, slot_padding) < 0
            or requested != max(row["setup_live"], row["hive_live"])):
        raise ValueError(f"{name}: inconsistent layout bytes")
    live = max(row["live_before"], row["live_after"])
    return dict(groups=groups, groups_freed=freed, capacity=capacity, header_bytes=headers,
                slot_bytes=slots, skipfield_bytes=indices, index_width=index_width,
                link_overhead=links, slot_padding=slot_padding,
                layout_padding=padding, bytes_per_live=requested / live if live else None,
                allocs_per_group=(row["setup_allocs"] + row["hive_allocs"]) / groups)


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
    suite = "--" + variant if variant in ("pool", "layout", "blocks", "baseline") else "--study"
    env = dict(os.environ, CARGO_TARGET_DIR=str(directory / "target"))
    result = subprocess.run(["cargo", "run", "--quiet", "--locked", "--profile", profile,
                             "-p", "hive-benches", "--bin", "allocations", "--", suite],
                            cwd=directory, env=env, capture_output=True, encoding="utf-8")
    if result.returncode:
        raise RuntimeError(f"instrumented probe failed for {variant}: {result.stderr[-2000:]}")
    records = [json.loads(line.removeprefix("hive-work ")) for line in result.stderr.splitlines()
               if line.startswith("hive-work ")]
    measured = list(csv.DictReader(result.stdout.splitlines()))
    names = [row["case"] for row in measured]
    if names != list(rows):
        raise ValueError("instrumented workloads changed")
    if variant in ("layout", "blocks", "baseline"):
        for row in measured:
            name = row.pop("case")
            if {k: int(v) for k, v in row.items()} != rows[name]:
                raise ValueError(f"{name}: instrumented storage changed")
    if variant in ("layout", "blocks"):
        validate = layout_work if variant == "layout" else block_work
        return {name: validate(name, rows[name], counts)
                for name, counts in zip(names, records, strict=True)}
    counters = BASELINE_COUNTERS if variant == "baseline" else COUNTERS
    work = {}
    for name, counts in zip(names, records, strict=True):
        work[name] = dict(zip(counters, counts, strict=True))
        expected = 0
        if variant == "pool":
            expected = 0 if "_plain_" in name else rows[name]["operations"]
        elif name.startswith("cycle_"):
            expected = rows[name]["items"]
        elif name.startswith("clear_") and not name.startswith("clear_plain"):
            expected = rows[name]["operations"]
        if work[name]["drops"] != expected:
            raise ValueError(f"{name}: expected {expected} destructors, got {counts[-1]}")
        # The exact number of checks is specific to the scanner reference.
        # Cross-revision comparisons must allow the lookup cost to change.
        if variant != "baseline" and name.startswith("erase_"):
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


def format_metric(value):
    if value is None:
        return "—"
    return f"{value:.3f}" if isinstance(value, float) else str(value)


def tables(data):
    lines = []
    if "scanner" in data:
        lines += ["", "Scanner reference `" + REFERENCE + "`, patch `" + SCANNER + "`.",
                  "A is unchanged, B extracts the iterator scanner, C also changes clear."]
    lines += ["", "Requested storage per batch (base → candidate)", "",
             "| Case | Units | Setup allocs | Setup live B | Hive allocs | Hive frees | Hive B | Hive live B | Scratch cumulative B | Capacity |",
             "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|"]
    for name in data["summary"]:
        a, b = (side[name] for side in data["allocations"].values())
        cells = [f"{a[k]} → {b[k]}" for k in ("setup_allocs", "setup_live", "hive_allocs", "hive_frees", "hive_bytes",
                                             "hive_live", "scratch_bytes", "capacity_after")]
        lines.append(f"| {name} | {a['operations']} | " + " | ".join(cells) + " |")
    if data.get("study") == "layout":
        lines += ["", "Group storage at maximum capacity, base → candidate. Link overhead is extra space for free-list links.",
                  "Bytes/live uses the largest live count in the batch. Reserve has no live elements.", "",
                  "| Case | Groups | Freed | Allocs/group | B/live | Headers B | Skipfields B | Link overhead B | Slot padding B | Layout padding B |",
                  "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|"]
        for name in data["summary"]:
            a, b = (side[name] for side in data["work"].values())
            keys = ("groups", "groups_freed", "allocs_per_group", "bytes_per_live", "header_bytes",
                    "skipfield_bytes", "link_overhead", "slot_padding", "layout_padding")
            cells = [f"{format_metric(a[k])} → {format_metric(b[k])}" for k in keys]
            lines.append(f"| {name} | " + " | ".join(cells) + " |")
    elif data.get("study") == "blocks":
        lines += ["", "Group management per batch (base → candidate). Retained slots sum all emptied sources.", "",
                  "| Case | Groups | Incompatible groups | Live there | Retained slots | Values moved | Bytes moved | Reshape checks | Source checks | Source capacity visits | Source reserved visits | Destination erasure visits |",
                  "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"]
        for name in data["summary"]:
            row = data["allocations"]["base"][name]
            a, b = (side[name] for side in data["work"].values())
            cells = [str(row[k]) for k in ("groups", "incompatible", "live_incompatible", "source_retained")]
            cells.extend(f"{a[k]} → {b[k]}" for k in BLOCK_COUNTERS)
            lines.append(f"| {name} | " + " | ".join(cells) + " |")
    elif data.get("study") == "pool":
        lines += ["", "Isolated release, base → candidate", "",
                  "| Case | Guard B | Address checks/release | Destructors | Payload frees |", "|---|---:|---:|---:|---:|"]
        for name in data["summary"]:
            a, b = (rows[name] for rows in data["allocations"].values())
            x, y = (rows[name] for rows in data["work"].values())
            n = a["operations"]
            lines.append(f"| {name} | {a['guard_bytes']} → {b['guard_bytes']} | "
                         f"{x['group_checks']/n:.3f} → {y['group_checks']/n:.3f} | "
                         f"{x['drops']} → {y['drops']} | {a['payload_frees']} → {b['payload_frees']} |")
    elif data.get("study") == "baseline" and "work" in data:
        lines += ["", "Lookup and erasure work per batch (base → candidate). Checks/unit divides address checks by units.", "",
                  "| Case | Scratch allocs | Lookups | Singles | Ranges | Whole groups | Retired groups | Address checks | Drops | Checks/unit |",
                  "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|"]
        for name in data["summary"]:
            x, y = (side[name] for side in data["allocations"].values())
            a, b = (side[name] for side in data["work"].values())
            cells = [f"{a[k]} → {b[k]}" for k in BASELINE_COUNTERS]
            n = x["operations"]
            lines.append(f"| {name} | {x['scratch_allocs']} → {y['scratch_allocs']} | " + " | ".join(cells) +
                         f" | {a['group_checks']/n:.3f} → {b['group_checks']/n:.3f} |")
    elif "work" in data:
        lines += ["", "Instrumented work per batch (base → candidate)", "",
                  "| Case | Occupied words | Mixed words | Jumps | Tail visits | Scalar visits | Address checks | Drops |",
                  "|---|---:|---:|---:|---:|---:|---:|---:|"]
        for name in data["summary"]:
            a, b = (side[name] for side in data["work"].values())
            cells = [f"{a[k]} → {b[k]}" for k in COUNTERS]
            lines.append(f"| {name} | " + " | ".join(cells) + " |")
    return lines

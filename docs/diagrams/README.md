# A visual guide to Hive

## What is Hive?

![Three linked groups hold A through J with a hole where B was. X reuses that hole. A separate growth example shows groups with 4, 4, 8 and 16 slots.](what-is-hive.svg)

Each [group](../../src/group.rs) has a header and a contiguous array of slots.
The header's `next` and `prev` links connect it to its neighbors. Hive tracks
the first and last active groups with `head` and `tail`.

A group's capacity stays fixed for its lifetime. When a single insertion
needs a fresh group, [Hive](../../src/hive.rs) takes the current live count
and clamps it to the configured minimum and maximum. Starting empty with
limits of 4 and 16, successive insertions allocate groups of 4, 4, 8, 16,
16, … slots. The default maximum depends on the slot layout and is at most
8,192. Reusing a reserved group needs no new allocation.

## When is Hive a good fit?

![B expires in G0, leaving a hole between A and C. C stays in its original slot. D, E and F also expire, so Hive unlinks the empty G1, puts it in reserve and links G0 directly to G2.](what-is-hive-for.svg)

The [particle simulation](../../examples/object_pool.rs) uses `retain_mut`
to update every live particle and remove expired ones in a single call.
The next frame visits `A, C, G, H, I`. All five survivors keep their
addresses. The next insertion reuses B’s slot in G0. Hive can reuse G1
when the pool needs another group.

This pattern also suits game entities with independent lifetimes.
If you need direct indexing or one contiguous slice, consider `Vec<T>`.

## How Hive works

Diagrams 1–4 follow a `Hive<char>`. Insert `A` through `K`, then erase
`E`, `B`, and `C` in that order. The numbers above the slots are local to
each group. The [example](#reproduce-the-example) uses
`BlockCapacityLimits::new(8, 8)` to pin every group's capacity to eight
slots so the pictures stay small. Diagram 5 uses a separate five-group
example. Diagrams 6 and 7 return to the state after erasing D in diagram 2.

Diagrams 2–5 loop through the operations. Each mark on the progress bar
starts a new step. Use **Open animation** below an image to pause or resume
it with a click. **Static overview** shows the reference tables and notes.
The embedded diagrams also select that view when you prefer reduced motion.
In a local checkout, open the SVG directly or append `#still` to its URL.

<!-- GitHub previews relative SVG links as files. Keep the standalone raw
     links pinned to the commit containing the corresponding SVG revision. -->

## 1. Storage

![Two active groups hold eight live characters and one reserved group brings capacity to 24. The data allocation contains slots followed by skip counts.](01-storage.svg)

The [group header](../../src/group.rs) points to a separate allocation.
Each slot has a fixed stride large enough for either a `T` or two free-list
indices, rounded up for alignment. The indices and skipfield entries are
`u8` when both the size and alignment of `T` are at most two bytes, and
`u16` otherwise. The extra skipfield entry lets a cursor read one position
past the last slot.

## 2. Erasure

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="02-erasure.svg#still">
  <img src="02-erasure.svg" alt="Erasing D joins runs of lengths two and one. The new four-slot run has one free-list node at index 1.">
</picture>

[Open animation](https://raw.githubusercontent.com/Librazy/hive/ffcf531fe5a4cdbfa5e13be45a6edd7d46b08ecf/docs/diagrams/02-erasure.svg) · [Static overview](https://raw.githubusercontent.com/Librazy/hive/ffcf531fe5a4cdbfa5e13be45a6edd7d46b08ecf/docs/diagrams/02-erasure.svg#still)

Each group with holes belongs to a second doubly linked list. Within a
group, the first slot of each erased run stores its [free-list links](../../src/free_list.rs)
in the bytes formerly occupied by a value. In G0, slots 1 and 4 store
`(prev, next)` pairs `(–, 4)` and `(1, –)`.

Once Hive has located a slot, it checks the two neighboring skip counts
and updates the free list in constant time.

| Erased neighbors | Update |
| --- | --- |
| Neither | Create a one-slot run and push its head onto the list. |
| Left only | Extend the left run and keep its head. |
| Right only | Move the right run's head into the newly erased slot. |
| Both | Join the runs, keep the left head and unlink the right one. |

Erasing the last live value in a group sends the group to the reserve list.

## 3. Iteration

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="03-iteration.svg#still">
  <img src="03-iteration.svg" alt="The cursor jumps from A to F, crosses from H to I in the next group, and stops at K. A reverse step from F jumps back to A.">
</picture>

[Open animation](https://raw.githubusercontent.com/Librazy/hive/ffcf531fe5a4cdbfa5e13be45a6edd7d46b08ecf/docs/diagrams/03-iteration.svg) · [Static overview](https://raw.githubusercontent.com/Librazy/hive/ffcf531fe5a4cdbfa5e13be45a6edd7d46b08ecf/docs/diagrams/03-iteration.svg#still)

Hive caches a [cursor](../../src/skipfield.rs) named `begin`, so `iter()`
starts in O(1). For example, if we also erased A, `begin` would jump over
the four holes to F. Reusing slot 0 would move `begin` back to that slot.

With A still present, a forward pass yields `AFGHIJK`. After H, the cursor
reads the zero sentinel at `G0.skip[8]` and follows `next`. After K,
`remaining` reaches zero, so it never reads G1's unused fourth slot as a
value. A fresh `iter().nth(5)` skips G0's four live values as a group,
then skips I to reach J.

The [iterator's fold](../../src/iter.rs) chooses a path per group.

| Holes among constructed slots | Traversal |
| --- | --- |
| None | Walk the slots at a fixed stride. |
| Up to ⅛ | Scan 64-bit words of four `u16` or eight `u8` skip counts. A zero word means all those slots are live. |
| More than ⅛ | Jump over erased runs by their lengths. |

## 4. Insertion

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="04-insertion.svg#still">
  <img src="04-insertion.svg" alt="X takes slot 1. Y, Z and W fill the rest of the run, then L extends the tail.">
</picture>

[Open animation](https://raw.githubusercontent.com/Librazy/hive/ffcf531fe5a4cdbfa5e13be45a6edd7d46b08ecf/docs/diagrams/04-insertion.svg) · [Static overview](https://raw.githubusercontent.com/Librazy/hive/ffcf531fe5a4cdbfa5e13be45a6edd7d46b08ecf/docs/diagrams/04-insertion.svg#still)

[Insertion](../../src/hive.rs) takes amortized constant time per value.
The bulk path saves the next free-list link before writing over it. If the
input iterator panics, a guard records exactly the prefix already initialized.
When the tail fills and no holes remain, Hive reuses a reserved group or
allocates a new one.

## 5. Address lookup

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="05-lookup.svg#still">
  <img src="05-lookup.svg" alt="Address lookup probes groups around a cached hint, then checks slot boundaries and occupancy. B and X occupy the same address at different times.">
</picture>

[Open animation](https://raw.githubusercontent.com/Librazy/hive/ffcf531fe5a4cdbfa5e13be45a6edd7d46b08ecf/docs/diagrams/05-lookup.svg) · [Static overview](https://raw.githubusercontent.com/Librazy/hive/ffcf531fe5a4cdbfa5e13be45a6edd7d46b08ecf/docs/diagrams/05-lookup.svg#still)

This **separate example** starts with five full groups. Their allocations
can occur in any address order, so comparing `p` with G2's base cannot tell
Hive which link to follow. From a cached hint at G2, [lookup](../../src/hive.rs)
probes G2, G3, G1, G4 and finally G0. A miss checks each active group at
most once. Targeted erasure also pays this lookup cost.

`get_raw` returns the current occupant. An address saved for B can later
find X. To distinguish successive occupants, store a separate ID or generation.

## 6. Keeping live values in place

![Trimming frees the reserved G2. Splicing links the source group after G1, turning G1's unused suffix into holes. All live values retain their addresses.](06-capacity.svg)

Return to the seven survivors **before inserting X**. `trim_capacity()`
frees G2, taking capacity from 24 to 16. `trim_capacity_to(n)` frees whole
empty groups until capacity reaches or falls below the target, or no empty
groups remain. `clear()` drops all values in place and keeps the storage.

[Splicing](../../src/hive.rs) checks that each active source group fits
the destination's limits. On success, Hive links those groups after the old
tail and leaves the source's reserve behind. G1's unused suffix becomes a
run of holes because every non-tail group must have `constructed == capacity`.
The link change takes constant time. Validation and capacity accounting
can require walking multiple groups.

To reclaim holes inside active groups or change iteration order, see
[diagram 7](#7-when-do-live-values-move).

## 7. When do live values move?

![Compaction packs A F G H I J K into fresh storage. Alternatively, sorting in descending order leaves every hole intact and puts K into the same slot that held A.](07-movement.svg)

Both alternatives start after trimming, **before the splice**.

- `shrink_to_fit()` releases empty groups and compacts only if moving
  would save slots. `reshape(limits)` compacts if an active group's capacity
  falls outside the new limits. Compaction moves all live values in iteration
  order into new groups and invalidates all old element pointers.
- `sort()` and `sort_by()` reuse the same occupied slots. The value at a
  saved address can change. A comparator may see values in scratch storage,
  so use the references passed to it.

To free empty groups while keeping live values in place, use
[`trim_capacity()` in diagram 6](#6-keeping-live-values-in-place).

## Choosing a safe Rust API

| What you need | API | What keeps access valid |
| --- | --- | --- |
| Edit a new value | `Hive::insert` → `&mut T` | The reference borrows the collection until its last use. |
| Keep A while erasing B or inserting X | [`StableAccess`](../../src/access.rs) → `Element<'h, T>` | Each handle uniquely borrows one element for the owner's borrow lifetime. The view consumes B's handle to erase B. Dropping a handle leaves the value alive. |
| Keep a value pinned through destruction | [`PinnedHive` and `PinnedAccess`](../../src/pinned.rs) | The owner returns `Pin<&mut T>`. The view returns independent `Pin<Element<'h, T>>` handles. |
| Destroy a value when its guard drops | [`Pool` and `SyncPool`](../../src/pool.rs) | Each guard owns one live slot. `SyncPool` uses a mutex for shared pool metadata and requires `std`. |

While holding A's handle, you can insert X, erase B with B's handle or
trim empty groups through either view. The views omit general iteration because it could revisit
an already borrowed value. Filling a hole can also change traversal order.
Neither view offers compaction or sorting, which could move a value out of
its handle's slot. The pinned owner can clear values in place and trim
empty groups. See the [stability rules](../../README.md#stability-rules).

## Reproduce the example

```rust
use hive::{BlockCapacityLimits, Hive};

fn after_erasure() -> (Hive<char>, *const char) {
    let mut h = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    h.reserve(24);
    let mut view = h.stable_access();
    let [a, b, c, d, e] = ['A', 'B', 'C', 'D', 'E'].map(|ch| view.insert(ch));
    let old_b = b.as_ptr();
    view.insert_many('F'..='K');
    for item in [e, b, c] {
        view.erase(item).unwrap();
    }
    assert_eq!((view.len(), view.capacity()), (8, 24));
    view.erase(d).unwrap();
    assert_eq!(*a, 'A');
    (h, old_b)
}

let (mut h, old_b) = after_erasure();
assert_eq!(h.iter().copied().collect::<String>(), "AFGHIJK");
assert_eq!(h.iter().nth(5), Some(&'J'));
assert_eq!(h.get_raw(old_b), None);

h.insert('X');
h.insert_many(['Y', 'Z', 'W', 'L']);
assert_eq!(h.get_raw(old_b), Some(&'X'));
assert_eq!(h.iter().copied().collect::<String>(), "AXYZWFGHIJKL");

// Diagrams 6 and 7 start again before X.
let (mut h, _) = after_erasure();
let first = h.iter().next().unwrap() as *const char;
h.trim_capacity();
assert_eq!(h.capacity(), 16);
assert_eq!(h.get_raw(first), Some(&'A'));

h.shrink_to_fit();
assert_eq!(h.capacity(), 8);
assert_eq!(h.iter().copied().collect::<String>(), "AFGHIJK");
```

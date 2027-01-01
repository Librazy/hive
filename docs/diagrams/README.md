# A visual guide to Hive

## What is Hive?

![Three groups form a doubly linked list. Iteration follows G0, G1 and G2, skipping the hole in G0. X can fill that hole. Once all slots are full, Hive can link G3 at the tail.](what-is-hive.svg)

Each [group](../../src/group.rs) has a header and a fixed number of
contiguous slots. The header's `next` and `prev` links connect it to its
neighbors. Hive keeps pointers to the first and last active groups,
`head` and `tail`. Growing the list leaves the other groups in place.

In Rust, use [`stable_access()`](../../src/access.rs) to keep a handle to C
while you erase B and insert X. An ordinary `&mut T` from `Hive::insert`
keeps the collection borrowed through the reference's last use.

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

The next six diagrams follow a `Hive<char>` with eight slots per group. Insert
`A` through `K`, then erase `E`, `B`, and `C` in that order. The letters
identify values. The numbers above the slots are local to each group.

Diagrams 2–5 loop through the operations step by step. Open an SVG
directly in a browser and click it to pause or resume. Append `#still`
to its URL for the static overview. The guide selects that view
automatically when you prefer reduced motion.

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

Each group with holes belongs to a second doubly linked list. Within such
a group, the [free list](../../src/free_list.rs) links run heads by index.
Once Hive has located a slot, merging its neighboring holes takes constant
time. Erasing the last live value in a group sends the group to the reserve
list instead.

## 3. Iteration

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="03-iteration.svg#still">
  <img src="03-iteration.svg" alt="The cursor jumps from A to F, crosses from H to I in the next group, and stops at K. A reverse step from F jumps back to A.">
</picture>

The [cursor](../../src/skipfield.rs) tracks the group, slot index and element
pointer. A full forward pass now yields `AFGHIJK`. A fresh `iter().nth(5)`
skips G0's four live values and then I in G1 to reach J.
The [iterator's fold](../../src/iter.rs) processes one group at a time. It
can scan four `u16` or eight `u8` skip counts in a single word. A zero word
means every slot in that chunk is live.

## 4. Insertion

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="04-insertion.svg#still">
  <img src="04-insertion.svg" alt="X takes slot 1. Y, Z and W fill the rest of the run, then L extends the tail.">
</picture>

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

This example uses five groups and illustrative addresses. Starting at G2,
Hive checks G3, G1, G4 and finally G0. A miss checks each active group
at most once. Targeted erasure also pays this lookup cost.
For safe access across insertions, [`stable_access()`](../../src/access.rs)
issues unique handles. Dropping a handle leaves its value in Hive.
Passing it to the view's `erase` destroys the value.

## 6. Capacity

![Starting just after D was erased, trimming frees the reserve and shrinking moves seven live values into one new group.](06-capacity.svg)

This branch starts **before inserting X**. Trimming preserves the addresses
of survivors. Compaction during `shrink_to_fit` or `reshape` invalidates
their old pointers. See the [stability rules](../../README.md#stability-rules)
for sorting, splicing and other operations.

## Reproduce the example

```rust
use hive::{BlockCapacityLimits, Hive};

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
assert_eq!(h.iter().copied().collect::<String>(), "AFGHIJK");
assert_eq!(h.iter().nth(5), Some(&'J'));
assert_eq!(h.get_raw(old_b), None);

h.insert('X');
h.insert_many(['Y', 'Z', 'W', 'L']);
assert_eq!(h.get_raw(old_b), Some(&'X'));
assert_eq!(h.iter().copied().collect::<String>(), "AXYZWFGHIJKL");
```

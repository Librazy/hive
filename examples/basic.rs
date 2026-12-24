//! Demonstrates the key features of the `hive` container.
//!
//! Run with: `cargo run --example basic`

use hive::Hive;

fn main() {
    println!("=== Hive Container Demo ===\n");

    stable_references();
    insert_and_erase();
    bulk_insertion();
    retain_and_sort();
    iteration();
}

/// Borrow several elements while inserting more.
fn stable_references() {
    let mut hive = Hive::new();
    let mut view = hive.stable_access();
    let hello = view.insert("hello").into_ref();
    let world = view.insert("world").into_mut();
    let rust = view.insert("rust");

    view.insert_many(std::iter::repeat_n("filler", 10_000));
    *world = "Hive";
    println!("{hello}, {world} from {}!", *rust);
    assert_eq!(hive.len(), 10_003);
}

/// Erasing consumes the handle. A replacement gets a fresh handle.
fn insert_and_erase() {
    let mut hive = Hive::new();
    let mut view = hive.stable_access();
    let first = view.insert(1);
    let middle = view.insert(2);
    let last = view.insert(3);
    let address = middle.as_ptr();

    view.erase(middle).unwrap();
    assert_eq!(view.len(), 2);
    let replacement = view.insert(99);
    assert_eq!(replacement.as_ptr(), address);
    assert_eq!((*first, *replacement, *last), (1, 99, 3));
    println!("After re-insertion: {hive:?}");
}

/// Bulk insertion and iteration.
fn bulk_insertion() {
    println!("--- Bulk Insertion ---");

    let mut hive = Hive::with_capacity(100_000);
    for i in 0..100_000 {
        hive.insert(i);
    }
    println!(
        "Inserted {} elements, capacity: {}",
        hive.len(),
        hive.capacity()
    );

    let sum: u64 = hive.iter().map(|&x| x as u64).sum();
    println!("Sum of all elements: {sum}");
    println!();
}

/// Retain and sort operations.
fn retain_and_sort() {
    println!("--- Retain and Sort ---");

    let mut hive: Hive<i32> = (0..20).collect();
    println!("Initial: {:?}", hive);

    // Remove odd numbers
    hive.retain(|&x| x % 2 == 0);
    println!("After retain(even): {:?}", hive);

    // Sort descending
    hive.sort_by(|a, b| b.cmp(a));
    println!("Sorted descending: {:?}", hive);
    println!();
}

/// Bidirectional iteration.
fn iteration() {
    println!("--- Bidirectional Iteration ---");

    let mut hive = Hive::new();
    for c in 'a'..='j' {
        hive.insert(c);
    }

    print!("Forward:  ");
    for &c in hive.iter() {
        print!("{c} ");
    }
    println!();

    print!("Backward: ");
    for &c in hive.iter().rev() {
        print!("{c} ");
    }
    println!();

    print!("Mixed:    ");
    let mut it = hive.iter();
    for _ in 0..5 {
        print!("{} ", it.next().unwrap());
        print!("{} ", it.next_back().unwrap());
    }
    println!();
}

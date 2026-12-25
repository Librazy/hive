use hive::{BlockCapacityLimits, Hive};
use std::cell::Cell;
use std::rc::Rc;

fn filled(n: i32) -> Hive<i32> {
    let mut hive = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    hive.extend(0..n);
    hive
}

#[test]
fn traversal_resumes_after_break_and_respects_both_ends() {
    use std::ops::ControlFlow;

    let mut hive = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    hive.extend(0..21u8);
    hive.retain(|&value| !matches!(value, 0 | 6 | 7 | 16 | 17 | 19));

    let mut iter = hive.iter();
    assert_eq!(iter.next(), Some(&1));
    assert_eq!(iter.next_back(), Some(&20));
    let mut visited = Vec::new();
    assert_eq!(
        iter.try_for_each(|&value| {
            visited.push(value);
            if value == 5 {
                ControlFlow::Break(value)
            } else {
                ControlFlow::Continue(())
            }
        }),
        ControlFlow::Break(5)
    );
    assert_eq!(visited, [2, 3, 4, 5]);
    assert_eq!(iter.len(), 9);
    assert_eq!(iter.next_back(), Some(&18));
    visited.clear();
    iter.for_each(|&value| visited.push(value));
    assert_eq!(visited, [8, 9, 10, 11, 12, 13, 14, 15]);

    let mut refs = Vec::new();
    let mut iter = hive.iter_mut();
    assert_eq!(
        iter.try_for_each(|value| {
            let stop = *value == 8;
            refs.push(value);
            if stop {
                Err(8)
            } else {
                Ok(())
            }
        }),
        Err(8)
    );
    iter.for_each(|value| refs.push(value));
    for value in refs {
        *value += 30;
    }
    let mut visited = Vec::new();
    hive.into_iter().for_each(|value| visited.push(value));
    assert_eq!(
        visited,
        [31, 32, 33, 34, 35, 38, 39, 40, 41, 42, 43, 44, 45, 48, 50]
    );
}

#[test]
fn skipfield_words_handle_both_entry_widths_and_partial_ranges() {
    use std::ops::ControlFlow;

    fn check<T: Copy + From<u8> + Into<u32>>() {
        let mut hive = Hive::try_new(BlockCapacityLimits::new(80, 80)).unwrap();
        hive.extend((0..236u8).map(T::from));
        let is_live =
            |value| !matches!(value, 0..=1 | 5..=10 | 78..=79 | 82..=107 | 162 | 221..=224);
        hive.retain(|&value| is_live(value.into()));
        let expected: Vec<_> = (0..236).filter(|&value| is_live(value)).collect();

        let mut iter = hive.iter();
        assert_eq!(iter.next().map(|&value| value.into()), Some(2));
        assert_eq!(iter.next_back().map(|&value| value.into()), Some(235));
        let mut visited = Vec::new();
        assert_eq!(
            iter.try_for_each(|&value| {
                let value = value.into();
                visited.push(value);
                if value == 4 {
                    ControlFlow::Break(value)
                } else {
                    ControlFlow::Continue(())
                }
            }),
            ControlFlow::Break(4)
        );
        assert_eq!(visited, [3, 4]);
        assert_eq!(iter.len(), expected.len() - 4);
        iter.for_each(|&value| visited.push(value.into()));
        assert_eq!(visited, expected[1..expected.len() - 1]);

        let mut refs = Vec::new();
        hive.iter_mut().for_each(|value| refs.push(value));
        assert_eq!(refs.len(), expected.len());
        for (value, &original) in refs.into_iter().zip(&expected) {
            assert_eq!((*value).into(), original);
            *value = T::from(original as u8 + 1);
        }
        let mut moved = Vec::new();
        hive.into_iter().for_each(|value| moved.push(value.into()));
        assert_eq!(
            moved,
            expected.iter().map(|value| value + 1).collect::<Vec<_>>()
        );
    }

    check::<u8>();
    check::<u32>();
}

#[test]
fn folds_after_jumps_observe_both_bounds_and_resume_after_a_break() {
    // Half-full tail, exactly at the word-scan cutoff and one hole beyond.
    for holes in [0, 4, 5] {
        let mut h = Hive::try_new(BlockCapacityLimits::new(64, 64)).unwrap();
        h.extend(0..160u32);
        let live = |&x: &u32| !(136..136 + holes).contains(&x);
        h.retain(live);
        let values: Vec<_> = (0..160).filter(live).collect();
        let end = values.len() - 3;
        let mut iter = h.iter();
        assert_eq!(iter.nth_back(2), Some(&values[end]));
        let result = iter
            .by_ref()
            .skip(131)
            .try_fold(Vec::new(), |mut seen, &x| {
                seen.push(x);
                if x == 144 {
                    Err(seen)
                } else {
                    Ok(seen)
                }
            });
        let next = values.iter().position(|&x| x == 145).unwrap();
        assert_eq!(result.unwrap_err(), values[131..next]);
        assert_eq!(iter.len(), end - next);
        assert_eq!(
            iter.copied().sum::<u32>(),
            values[next..end].iter().sum::<u32>()
        );

        let mut iter = h.iter_mut();
        let first = iter.nth(63).unwrap();
        let last = iter.nth_back(2).unwrap();
        let middle = iter.fold(Vec::new(), |mut refs, value| {
            refs.push(value);
            refs
        });
        *first += 1;
        *last += 1;
        for value in middle {
            *value += 1;
        }
        let expected: Vec<_> = values[63..=end].iter().map(|x| x + 1).collect();
        let mut iter = h.into_iter();
        iter.nth_back(1);
        assert!(iter.skip(63).eq(expected));
    }
}

#[test]
fn fold_skips_padded_and_zero_sized_values_by_live_count() {
    let mut hive = Hive::try_new(BlockCapacityLimits::new(16, 16)).unwrap();
    hive.extend(0..55u8);
    assert_eq!(
        hive.into_iter().skip(19).map(u32::from).sum::<u32>(),
        (19..55).sum::<u32>()
    );
    let mut units = Hive::try_new(BlockCapacityLimits::new(16, 16)).unwrap();
    units.extend([(); 53]);
    assert_eq!(units.into_iter().skip(20).fold(0, |n, ()| n + 1), 33);
}

#[test]
fn skipfield_word_detects_erased_run_with_zero_low_byte() {
    let mut hive = Hive::try_new(BlockCapacityLimits::new(2048, 2048)).unwrap();
    hive.extend(0..2048u32);
    hive.retain(|value| !(258..514).contains(value));

    let mut visited = Vec::new();
    hive.iter().for_each(|&value| visited.push(value));
    assert_eq!(visited, (0..258).chain(514..2048).collect::<Vec<_>>());
}

fn check_iterators(mut hive: Hive<i32>, expected: &[i32]) {
    assert_eq!(hive.len(), expected.len());
    assert_eq!(hive.iter().copied().collect::<Vec<_>>(), expected);
    let mut visited = Vec::new();
    assert_eq!(
        hive.iter().try_for_each(|&value| {
            visited.push(value);
            Some(())
        }),
        Some(())
    );
    assert_eq!(visited, expected);
    assert_eq!(
        hive.iter().rev().copied().collect::<Vec<_>>(),
        expected.iter().rev().copied().collect::<Vec<_>>()
    );
    let mut iter = hive.iter();
    let mut reference = expected.iter();
    let mut back = false;
    while reference.len() > 0 {
        assert_eq!(
            if back { iter.next_back() } else { iter.next() },
            if back {
                reference.next_back()
            } else {
                reference.next()
            }
        );
        back = !back;
    }
    assert_eq!(iter.next(), None);
    assert_eq!(iter.next_back(), None);
    // Hold all mutable references at once, also checking uniqueness under Miri.
    let refs: Vec<_> = hive.iter_mut().rev().collect();
    for (value, expected) in refs.into_iter().zip(expected.iter().rev()) {
        assert_eq!(*value, *expected);
        *value += 100;
    }
    assert_eq!(
        hive.into_iter().rev().collect::<Vec<_>>(),
        expected.iter().rev().map(|v| v + 100).collect::<Vec<_>>()
    );
}

#[test]
fn reverse_crosses_erased_prefix() {
    let mut hive = filled(16);
    hive.retain(|v| *v < 8 || *v >= 10);
    check_iterators(hive, &[0, 1, 2, 3, 4, 5, 6, 7, 10, 11, 12, 13, 14, 15]);
}

#[test]
fn reverse_crosses_erased_suffix() {
    for last in [0, 3, 6] {
        let mut hive = filled(16);
        hive.retain(|v| *v == last || *v == 8);
        check_iterators(hive, &[last, 8]);
    }
}

#[test]
fn removing_head_skips_new_heads_erased_prefix() {
    let mut hive = filled(24);
    hive.retain(|v| *v != 8 && *v != 9);
    hive.retain(|v| *v >= 8);
    check_iterators(hive, &(10..24).collect::<Vec<_>>());
}

#[test]
fn removing_tail_repairs_end_before_iteration_and_splice() {
    for surviving in [1, 4, 8, 9, 16] {
        let mut hive = filled(17);
        hive.retain(|v| *v < surviving);
        assert_eq!(
            hive.iter().rev().copied().collect::<Vec<_>>(),
            (0..surviving).rev().collect::<Vec<_>>()
        );
        hive.trim_capacity(); // Release removed groups before using the cursor.
        let mut source = filled(3);
        source.iter_mut().for_each(|v| *v += 1000);
        hive.splice(&mut source).unwrap();
        assert!(source.is_empty());
        let mut expected: Vec<_> = (0..surviving).collect();
        expected.extend(1000..1003);
        check_iterators(hive, &expected);
    }
}

#[test]
fn removed_tail_and_erased_suffix_can_be_reused() {
    let mut hive = filled(17);
    hive.retain(|v| *v < 3);
    hive.extend(100..125);
    let mut actual = hive.iter().copied().collect::<Vec<_>>();
    actual.sort_unstable();
    let expected: Vec<_> = (0..3).chain(100..125).collect();
    assert_eq!(actual, expected);
    let order = hive.iter().copied().collect::<Vec<_>>();
    check_iterators(hive, &order);
}

#[test]
fn clear_reuses_fragmented_blocks_and_existing_reserves() {
    let mut hive = Hive::try_new(BlockCapacityLimits::new(4, 4)).unwrap();
    hive.reserve(20);
    hive.clear();
    let ptrs: Vec<_> = (0..11u8).map(|i| hive.insert(i)).collect();
    hive.retain(|v| !matches!(*v, 0 | 2 | 4 | 5 | 9));
    // Leave the lookup hint pointing into the middle of the active chain.
    assert_eq!(unsafe { hive.get(ptrs[6]) }, Some(&6));
    hive.clear();
    hive.clear();
    assert_eq!(hive.capacity(), 20);
    assert!(hive.iter().next().is_none());
    for ptr in ptrs {
        assert!(unsafe { hive.get(ptr) }.is_none());
    }

    // Exercise both insertion paths that promote reserved groups.
    for i in 0..20 {
        if i % 8 == 4 {
            hive.insert_with(|v| *v = i);
        } else {
            hive.insert(i);
        }
    }
    assert_eq!(hive.capacity(), 20);
    assert!(hive.iter().copied().eq(0..20));
    assert!(hive.iter().rev().copied().eq((0..20).rev()));
    hive.clear();
    hive.trim_capacity_to(8);
    assert_eq!(hive.capacity(), 8);
    hive.extend(0..8);
    assert!(hive.into_iter().eq(0..8));
}

#[test]
fn unique_removing_tail_preserves_owned_values() {
    let mut hive = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    hive.extend((0..9).map(|_| Box::new(42)));
    assert_eq!(hive.unique(), 8);
    assert_eq!(**hive.iter().next_back().unwrap(), 42);
    assert_eq!(*hive.into_iter().next_back().unwrap(), 42);
}

#[test]
fn head_and_tail_removal_drop_each_value_once() {
    struct Tracked(i32, Rc<Cell<usize>>);
    impl Drop for Tracked {
        fn drop(&mut self) {
            self.1.set(self.1.get() + 1);
        }
    }
    let drops = Rc::new(Cell::new(0));
    let mut hive = Hive::try_new(BlockCapacityLimits::new(8, 8)).unwrap();
    hive.extend((0..25).map(|v| Tracked(v, drops.clone())));
    hive.retain(|v| v.0 != 8 && v.0 != 9);
    hive.retain(|v| v.0 >= 8 && v.0 < 16);
    assert_eq!(
        hive.iter().rev().map(|v| v.0).collect::<Vec<_>>(),
        (10..16).rev().collect::<Vec<_>>()
    );
    hive.clear();
    assert_eq!(drops.get(), 25);
    hive.insert(Tracked(100, drops.clone()));
    drop(hive);
    assert_eq!(drops.get(), 26);
}

#[cfg(target_pointer_width = "32")]
#[test]
fn large_element_allocation_rejects_32_bit_overflow() {
    let limits = BlockCapacityLimits::new(65535, 65535);
    assert!(Hive::<[u8; 65540]>::try_new(limits).is_err());
    assert!(Hive::<[u8; 1 << 30]>::try_new(BlockCapacityLimits::new(3, 3)).is_err());
}

#[test]
fn removing_spliced_tail_preserves_unused_suffix_as_erased() {
    let mut hive = filled(3);
    let mut source = filled(1);
    *source.iter_mut().next().unwrap() = 1000;
    hive.splice(&mut source).unwrap();
    hive.retain(|v| *v < 1000);
    hive.extend(100..110);
    check_iterators(hive, &(0..3).chain(100..110).collect::<Vec<_>>());
}

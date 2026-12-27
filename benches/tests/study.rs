use hive_benches::study::{cases, Window};

#[derive(Default)]
struct Once(bool);

impl Window for Once {
    fn measure(&mut self, f: impl FnOnce()) {
        assert!(
            !self.0,
            "a batch must enter the measurement window only once"
        );
        self.0 = true;
        f();
    }
}

#[test]
fn borrowed_inputs_and_owned_payloads() {
    let cases = cases();
    for (name, live, capacity) in [
        ("erase_raw_alternate_g64_k4", 128, 256),
        ("erase_handle_random_g64_k4", 0, 256),
        ("erase_pinned_reverse_g64_k4", 0, 256),
        ("cycle_boxed_g128_h8_random_t0", 2048, 2048),
    ] {
        let case = cases.iter().find(|case| case.name == name).unwrap();
        let mut window = Once::default();
        assert_eq!(case.run(&mut window), (live, capacity), "{name}");
        assert!(window.0, "{name}");
    }
}

mod measure;

use hive_benches::pools::{cases, Release};
use hive_benches::study::Window;
use std::time::Duration;

impl measure::Case for Release {
    fn name(&self) -> &str {
        &self.name
    }
    fn operations(&self) -> usize {
        self.items
    }
    fn run(&self, window: &mut impl Window) {
        self.run(window);
    }
    fn elapsed(&self) -> Duration {
        if self.workers == 0 {
            measure::timed(self)
        } else {
            self.contention()
        }
    }
}

fn main() {
    // The paired runner filters this target to one suite per process.
    let mut all = cases(false);
    all.extend(cases(true));
    measure::run(all);
}

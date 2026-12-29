mod measure;

use hive_benches::study::{baseline_cases, Study, Window};

impl measure::Case for Study {
    fn name(&self) -> &str {
        &self.name
    }
    fn operations(&self) -> usize {
        self.operations
    }
    fn run(&self, window: &mut impl Window) {
        self.run(window);
    }
}

fn main() {
    measure::run(baseline_cases());
}

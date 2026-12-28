mod measure;

use hive_benches::layout::{cases, Case};
use hive_benches::study::Window;

impl measure::Case for Case {
    fn name(&self) -> &str {
        &self.name
    }

    fn operations(&self) -> usize {
        self.operations()
    }

    fn run(&self, window: &mut impl Window) {
        self.run(window);
    }
}

fn main() {
    measure::run(cases());
}

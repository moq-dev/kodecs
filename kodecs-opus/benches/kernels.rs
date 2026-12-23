//! Each codec kernel alone, on fixed input: `swole sim` counts its instructions.
//!
//! Run with `just bench -- -p kodecs-opus --bench kernels`.

use kodecs_opus::internals::{Kernel, Workload};
use swole::bench;

#[bench(args = Kernel::ALL, setup = Workload::new, items = Kernel::items)]
fn kernel(workload: &mut Workload) -> u64 {
	workload.run()
}

fn main() {
	swole::main();
}

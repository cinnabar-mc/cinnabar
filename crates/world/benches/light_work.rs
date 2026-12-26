//! Synthetic solver measurements; these do not measure scheduler skips or live frame budgets.

#[cfg(not(feature = "runtime-profile"))]
#[path = "light_work/diagnostics.rs"]
mod diagnostics;
#[path = "light_work/fixtures.rs"]
mod fixtures;
#[cfg(feature = "runtime-profile")]
#[path = "light_work/runtime_profile.rs"]
mod runtime_profile;

use std::hint::black_box;

use fixtures::{Fixture, Halo};
use world::{LightChannel, LightSolveOutput, LightSolverScratch, solve_light_full_with_scratch};

#[cfg(not(feature = "runtime-profile"))]
#[global_allocator]
static ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;

#[cfg(feature = "benchmark-mimalloc")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

const DEFAULT_SECTIONS: [usize; 3] = [1, 10, 24];

/// Solves one prepared synthetic scene with reusable scratch.
fn solve(fixture: &Fixture, scratch: &mut LightSolverScratch) -> LightSolveOutput {
    solve_light_full_with_scratch(
        black_box(fixture),
        black_box(&Halo(fixture)),
        fixture.bounds,
        17,
        fixture.profile(),
        fixture.limits(),
        scratch,
    )
    .expect("valid synthetic lighting fixture")
}

/// Checks that a scene without light sources solves to darkness.
fn check_dark(fixture: &Fixture, output: &LightSolveOutput) {
    assert!(fixture.positions().all(|position| {
        output.light_at(position, LightChannel::Block) == 0
            && output.light_at(position, LightChannel::Sky) == 0
    }));
}

/// Selects the allocation-counting diagnostic or the opt-in Criterion measurements.
fn main() {
    #[cfg(not(feature = "runtime-profile"))]
    diagnostics::main();
    #[cfg(feature = "runtime-profile")]
    runtime_profile::main();
}

//! Light worker cost of whole production jobs, from captured inputs to solved sections.

use chunk_pipeline::benchmark_support::{LightJobs, LightSolveFixture};
use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use std::cell::RefCell;

/// Capturing each job's inputs is setup, outside the timed region.
fn light_solve_benches(c: &mut Criterion) {
    let fixture = RefCell::new(LightSolveFixture::new());
    let mut group = c.benchmark_group("pipeline/light_solve");
    for (name, jobs) in [
        (
            "first_load",
            LightSolveFixture::first_load as fn(&LightSolveFixture) -> LightJobs,
        ),
        ("column", LightSolveFixture::column),
        ("section", LightSolveFixture::section),
        ("block_change", LightSolveFixture::block_change),
    ] {
        group.bench_function(name, |b| {
            b.iter_batched(
                || jobs(&fixture.borrow()),
                |jobs| fixture.borrow_mut().solve(jobs),
                BatchSize::SmallInput,
            );
        });
    }
    group.finish();
}

criterion_group!(benches, light_solve_benches);
criterion_main!(benches);

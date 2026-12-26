//! Criterion timings for the same synthetic scenes as the CSV diagnostic.

use std::hint::black_box;

use criterion::{BenchmarkId, Criterion};
use world::LightSolverScratch;

use super::{
    DEFAULT_SECTIONS, check_dark,
    fixtures::{Fixture, Scene},
    solve,
};

/// Measures full solves, including output destruction but excluding setup.
pub(super) fn main() {
    let mut criterion = Criterion::default().configure_from_args();
    let mut group = criterion.benchmark_group("world/light_work_full");
    for sections in DEFAULT_SECTIONS {
        for scene in Scene::ALL {
            let fixture = Fixture::new(scene, sections);
            let mut scratch = LightSolverScratch::default();
            let output = solve(&fixture, &mut scratch);
            if scene == Scene::Solid {
                check_dark(&fixture, &output);
            }
            drop(output);
            let name = format!("synthetic_{}_fresh", scene.name());
            group.bench_function(BenchmarkId::new(name, sections), |b| {
                b.iter(|| drop(black_box(solve(&fixture, &mut scratch))));
            });
        }
    }
    group.finish();
    criterion.final_summary();
}

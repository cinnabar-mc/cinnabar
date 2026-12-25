use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use render::ChunkVisibilityBenchmark;

/// Frames per iteration, so one iteration covers a stretch of play.
const FRAMES: usize = 100;

/// Measures the per-frame chunk visibility of a streamed view in ordinary play.
fn chunk_visibility(c: &mut Criterion) {
    for radius in [16, 32] {
        let mut group = c.benchmark_group(format!("chunk_visibility/radius_{radius}"));
        type Step = fn(&mut ChunkVisibilityBenchmark);
        let scenarios: [(&str, Step); 5] = [
            ("standing", |_| {}),
            ("standing_remeshing", ChunkVisibilityBenchmark::remesh),
            ("walking_and_turning", ChunkVisibilityBenchmark::look_around),
            ("walking_and_streaming", |view| {
                view.look_around();
                view.stream();
            }),
            ("entering_a_section", |view| {
                view.look_around();
                view.cross_section();
            }),
        ];
        for (name, step) in scenarios {
            group.bench_function(name, |b| {
                let mut view = ChunkVisibilityBenchmark::new(radius);
                b.iter(|| {
                    for _ in 0..FRAMES {
                        step(&mut view);
                        black_box(view.cull());
                    }
                });
            });
        }
        group.finish();
    }
}

criterion_group!(benches, chunk_visibility);
criterion_main!(benches);

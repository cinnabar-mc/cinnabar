use super::*;

/// Columns a fast server delivers in one client frame.
const COLUMNS_PER_FRAME: usize = 8;

impl Flight {
    /// One frame of a join: the next columns arrive, then one poll runs without a deadline.
    /// Workers finish between frames, so the work counted does not depend on machine speed.
    fn loading_frame(&mut self) -> Duration {
        while !benchmark_support::workers_are_quiet(&self.stream) {
            std::thread::yield_now();
        }
        for _ in 0..COLUMNS_PER_FRAME.min(self.stream.remaining_admission_capacity()) {
            let Some(ingress) = self.backlog.pop_front() else {
                break;
            };
            self.submit(ingress);
        }
        self.stream.set_view_forward([1.0, 0.0, 0.0]);
        let camera = self.camera();
        let started = Instant::now();
        black_box(self.stream.poll(camera, MESH_JOBS_PER_FRAME));
        let elapsed = started.elapsed();
        while let Some(change) = self.stream.pop_mesh_change() {
            let (WorldMeshChange::Upsert {
                key,
                generation,
                dirty_since,
                ..
            }
            | WorldMeshChange::Remove {
                key,
                generation,
                dirty_since,
                ..
            }) = change;
            self.stream
                .acknowledge_mesh_upload(key, generation, dirty_since, Instant::now());
        }
        elapsed
    }

    /// Streams the whole view around a still player and returns the time spent in polls.
    fn load(&mut self) -> Duration {
        benchmark_support::remove_poll_deadline(&mut self.stream);
        let (mut total, mut frames) = (Duration::ZERO, 0_u32);
        while !(self.backlog.is_empty()
            && self.stream.committed_sequence() == self.sequence
            && benchmark_support::work_is_idle(&self.stream))
        {
            total += self.loading_frame();
            frames += 1;
        }
        eprintln!(
            "LOADING radius={} columns={} frames={frames} poll_us_per_frame={}",
            self.radius,
            self.stream.loaded_column_count(),
            (total / frames).as_micros(),
        );
        total
    }
}

/// Main-thread poll time across a whole join.
pub(super) fn loading_benches(c: &mut Criterion) {
    let assets = Arc::new(terrain_assets());
    let mut group = c.benchmark_group("pipeline/loading_poll_per_join");
    group.sampling_mode(SamplingMode::Flat);
    group.sample_size(10);
    for radius in [16, 32] {
        group.bench_function(BenchmarkId::new("radius", radius), |b| {
            b.iter_custom(|joins| {
                (0..joins)
                    .map(|_| Flight::joining(&assets, radius, None).load())
                    .sum()
            });
        });
    }
    group.finish();
}

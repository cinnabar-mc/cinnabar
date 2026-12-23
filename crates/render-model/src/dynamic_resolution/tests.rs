//! Controller behaviour under simulated loads and caller-supplied time.

use super::*;

const BUDGET: Duration = Duration::from_millis(10);
const LIMITS: ResolutionLimits = ResolutionLimits {
    ceiling: 100,
    floor: 50,
    output: [1920, 1080],
    budget: BUDGET,
};

/// Frame costs as shares of the budget; `per_pixel` is the resolution-dependent part at 100%.
#[derive(Clone, Copy, Debug)]
struct Load {
    fixed: f64,
    per_pixel: f64,
    cpu: f64,
}

impl Load {
    fn gpu(fixed: f64, per_pixel: f64) -> Self {
        Self {
            fixed,
            per_pixel,
            cpu: 0.3,
        }
    }

    /// The displayed frame waits for the slowest of the display, CPU and GPU.
    fn at(self, percent: u8) -> FrameEvidence {
        let side = f64::from(percent) / 100.0;
        let gpu = self.fixed + self.per_pixel * side * side;
        FrameEvidence {
            interval: BUDGET.mul_f64(gpu.max(self.cpu).max(1.0)),
            cpu: BUDGET.mul_f64(self.cpu),
            gpu: Some(BUDGET.mul_f64(gpu)),
        }
    }
}

struct Simulation {
    policy: DynamicResolution,
    now: Duration,
    percent: u8,
    /// Each change's time and new percentage.
    changes: Vec<(Duration, u8)>,
}

impl Simulation {
    fn new(limits: ResolutionLimits) -> Self {
        let mut policy = DynamicResolution::default();
        let percent = policy.update(Duration::ZERO, limits, None);
        Self {
            policy,
            now: Duration::ZERO,
            percent,
            changes: Vec::new(),
        }
    }

    fn step(&mut self, limits: ResolutionLimits, evidence: Option<FrameEvidence>) -> u8 {
        self.now += DynamicResolution::EVALUATION;
        let percent = self.policy.update(self.now, limits, evidence);
        if percent != self.percent {
            self.percent = percent;
            self.changes.push((self.now, percent));
        }
        percent
    }

    fn run(&mut self, load: Load, seconds: u64) {
        let end = self.now + Duration::from_secs(seconds);
        while self.now < end {
            let evidence = load.at(self.percent);
            self.step(LIMITS, Some(evidence));
        }
    }

    /// Times at which the level fell soon after rising.
    fn failed_raises(&self) -> Vec<Duration> {
        self.changes
            .windows(3)
            .filter(|run| {
                run[1].1 > run[0].1 && run[2].1 < run[1].1 && run[2].0 - run[1].0 <= RAISE_TRIAL
            })
            .map(|run| run[2].0)
            .collect()
    }
}

/// A failure's repeats must be at least the doubling backoff apart.
fn assert_backs_off(times: &[Duration], context: &str) {
    let mut delay = FIRST_BACKOFF;
    for pair in times.windows(2) {
        assert!(pair[1] - pair[0] >= delay, "{context}: {times:?}");
        delay = (delay * 2).min(MAX_BACKOFF);
    }
}

/// Steady loads must settle, then move only for probes that back off.
#[test]
fn a_gpu_bound_load_reaches_a_fitting_level_and_stays_there() {
    for fixed in 0..=5 {
        for per_pixel in 6..=20 {
            let load = Load::gpu(f64::from(fixed) / 10.0, f64::from(per_pixel) / 10.0);
            let mut simulation = Simulation::new(LIMITS);
            simulation.run(load, 20);
            let settled = simulation.percent;
            let misses =
                |percent| load.at(percent).interval > LIMITS.budget.mul_f64(MISSED_INTERVAL);
            assert!(!misses(settled), "{load:?} rests at {settled}%");
            assert_eq!(misses(100), settled < 100, "{load:?} rests at {settled}%");
            let first = simulation.changes.len();
            simulation.run(load, 600);
            let failed = simulation.failed_raises();
            assert_backs_off(&failed, &format!("{load:?}"));
            assert!(failed.len() <= 6, "{load:?}: {:?}", simulation.changes);
            for (at, percent) in &simulation.changes[first..] {
                // A level that misses is only ever a trial.
                assert!(
                    !misses(*percent)
                        || simulation
                            .changes
                            .iter()
                            .any(|(next, _)| next > at && *next - *at <= RAISE_TRIAL)
                        || simulation.now - *at <= RAISE_TRIAL,
                    "{load:?} stayed at {percent}%"
                );
            }
        }
    }
}

/// Fewer pixels cannot help while the CPU misses the budget too.
#[test]
fn a_cpu_bound_load_never_drops() {
    for gpu in [0.5, 1.3] {
        let mut simulation = Simulation::new(LIMITS);
        let load = Load {
            cpu: 1.3,
            ..Load::gpu(0.0, gpu)
        };
        simulation.run(load, 120);
        assert!(simulation.changes.is_empty(), "{gpu}");
    }
}

/// Metal's frame span includes display gaps, so GPU time alone proves nothing.
#[test]
fn high_gpu_time_without_missed_frames_never_drops() {
    let mut simulation = Simulation::new(LIMITS);
    for _ in 0..480 {
        let evidence = FrameEvidence {
            interval: BUDGET,
            ..Load::gpu(0.0, 1.5).at(100)
        };
        assert_eq!(simulation.step(LIMITS, Some(evidence)), 100);
    }
}

/// A drop that changes nothing costs quality for no gain.
#[test]
fn a_geometry_bound_load_restores_the_level_and_backs_off() {
    let mut simulation = Simulation::new(LIMITS);
    simulation.run(Load::gpu(1.5, 0.02), 600);
    assert_eq!(simulation.percent, 100);
    let drops: Vec<Duration> = simulation
        .changes
        .iter()
        .filter(|(_, percent)| *percent < 100)
        .map(|(at, _)| *at)
        .collect();
    let restores: Vec<Duration> = simulation
        .changes
        .iter()
        .filter(|(_, percent)| *percent == 100)
        .map(|(at, _)| *at)
        .collect();
    assert!((2..=6).contains(&drops.len()), "{drops:?}");
    assert_eq!(drops.len(), restores.len());
    for (drop, restore) in drops.iter().zip(&restores) {
        assert!(*restore - *drop <= Duration::from_secs(1));
    }
    assert_backs_off(&drops, "geometry-bound");
}

/// One long frame stays in the averages for two evaluations at most.
#[test]
fn a_single_hitch_changes_nothing() {
    let mut simulation = Simulation::new(LIMITS);
    let light = Load::gpu(0.1, 0.4);
    simulation.run(light, 5);
    for _ in 0..2 {
        simulation.step(LIMITS, Some(Load::gpu(0.0, 1.6).at(100)));
    }
    simulation.run(light, 30);
    assert!(simulation.changes.is_empty());
}

/// Menus, stalls and adapters without GPU timing hold the level.
#[test]
fn missing_evidence_restarts_the_timers_without_changing_the_level() {
    let heavy = Load::gpu(0.0, 1.3);
    let untimed = FrameEvidence {
        gpu: None,
        ..heavy.at(100)
    };
    for gap in [None, Some(untimed)] {
        let mut simulation = Simulation::new(LIMITS);
        for _ in 0..40 {
            assert_eq!(simulation.step(LIMITS, gap), 100);
        }
        for _ in 0..10 {
            for evidence in [Some(heavy.at(100)), Some(heavy.at(100)), gap] {
                assert_eq!(simulation.step(LIMITS, evidence), 100);
            }
        }
        simulation.run(heavy, 2);
        let lowered = simulation.percent;
        assert!(lowered < 100);
        for _ in 0..400 {
            assert_eq!(simulation.step(LIMITS, gap), lowered);
        }
    }
}

#[test]
fn the_level_stays_between_the_floor_and_every_ceiling() {
    for ceiling in 10..=100 {
        let limits = ResolutionLimits { ceiling, ..LIMITS };
        let mut simulation = Simulation::new(limits);
        assert_eq!(simulation.percent, ceiling);
        let mut lowest = ceiling;
        for step in 0..400 {
            let load = if step < 200 { 6.0 } else { 0.1 };
            let evidence = Load::gpu(0.0, load).at(simulation.percent);
            let percent = simulation.step(limits, Some(evidence));
            assert!((ceiling.min(limits.floor)..=ceiling).contains(&percent));
            lowest = lowest.min(percent);
        }
        assert_eq!(lowest < ceiling, ceiling >= 56, "{ceiling}%");
        assert_eq!(simulation.percent, ceiling, "a light load restores it");
    }
}

#[test]
fn new_limits_restart_at_the_ceiling() {
    let changes = [
        ResolutionLimits {
            ceiling: 90,
            ..LIMITS
        },
        ResolutionLimits {
            output: [2560, 1440],
            ..LIMITS
        },
        ResolutionLimits {
            budget: BUDGET * 2,
            ..LIMITS
        },
    ];
    for limits in changes {
        let mut simulation = Simulation::new(LIMITS);
        simulation.run(Load::gpu(0.0, 1.5), 3);
        assert!(simulation.percent < 90);
        let evidence = Load::gpu(0.0, 1.5).at(simulation.percent);
        assert_eq!(simulation.step(limits, Some(evidence)), limits.ceiling);
        assert_eq!(
            simulation.policy.evidence_from(),
            simulation.now + SETTLE,
            "earlier samples describe the old size"
        );
    }
}

/// Freed GPU time returns quality one level at a time without waiting for a probe.
#[test]
fn a_lighter_load_raises_the_level_after_five_steady_seconds() {
    let mut simulation = Simulation::new(LIMITS);
    simulation.run(Load::gpu(0.0, 1.5), 3);
    assert_eq!(simulation.percent, 75);
    let dropped = simulation.changes.len();
    simulation.run(Load::gpu(0.0, 0.3), 15);
    let raised: Vec<_> = simulation.changes[dropped..].to_vec();
    assert_eq!(
        raised
            .iter()
            .map(|(_, percent)| *percent)
            .collect::<Vec<_>>(),
        [85, 100]
    );
    assert!(raised[1].0 - raised[0].0 >= RAISE_AFTER);
}

/// Misses the GPU did not cause must not hold a lowered level, nor lower it again.
#[test]
fn a_cpu_bound_load_with_gpu_room_restores_the_ceiling_and_stays_there() {
    for gpu in [0.2, 0.8] {
        let mut simulation = Simulation::new(LIMITS);
        simulation.run(Load::gpu(0.0, 2.5), 10);
        assert_eq!(simulation.percent, 57);
        let dropped = simulation.changes.len();
        let load = Load {
            cpu: 1.2,
            ..Load::gpu(0.0, gpu)
        };
        simulation.run(load, 600);
        let raised: Vec<_> = simulation.changes[dropped..]
            .iter()
            .map(|(_, percent)| *percent)
            .collect();
        assert_eq!(raised, [65, 75, 85, 100], "{gpu}");
    }
}

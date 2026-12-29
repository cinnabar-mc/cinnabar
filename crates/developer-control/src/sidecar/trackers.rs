//! Turns per-frame observations into the events worth recording.

use std::time::Duration;

use serde::Serialize;

use super::EventKind;

/// How long after an attack the server's hurt status still counts as its hit.
const HIT_TICKS: u64 = 20;
/// How long after an attack a death still counts as its kill.
const KILL_TICKS: u64 = 100;
/// Real time one frame-time sample covers.
const SAMPLE_PERIOD: Duration = Duration::from_secs(1);
/// Loaded columns below which no milestone is reported.
const FIRST_MILESTONE: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ActorTarget {
    Player,
    Entity,
}

impl ActorTarget {
    pub fn new(player: bool) -> Self {
        if player { Self::Player } else { Self::Entity }
    }
}

struct Attack {
    actor: u64,
    tick: u64,
    /// Each attack lands once, so fire or poison afterwards is not another hit.
    landed: bool,
}

/// Credits the server's hurt and death statuses to this player's own melee attacks. The server
/// never names an attacker, so credit goes by target and time.
#[derive(Default)]
pub struct CombatCredit {
    recent: Vec<Attack>,
}

impl CombatCredit {
    pub fn attacked(&mut self, actor: u64, tick: u64) {
        self.recent.retain(|attack| {
            attack.actor != actor && tick.saturating_sub(attack.tick) <= KILL_TICKS
        });
        self.recent.push(Attack {
            actor,
            tick,
            landed: false,
        });
    }

    /// Whether `actor` being hurt at `tick` is an attack landing.
    pub fn hurt(&mut self, actor: u64, tick: u64) -> bool {
        self.recent
            .iter_mut()
            .find(|attack| {
                attack.actor == actor
                    && !attack.landed
                    && tick.saturating_sub(attack.tick) <= HIT_TICKS
            })
            .map(|attack| attack.landed = true)
            .is_some()
    }

    /// Whether `actor` dying at `tick` is a kill; a second notice of one death is not.
    pub fn died(&mut self, actor: u64, tick: u64) -> bool {
        let killed = self.recent.iter().position(|attack| {
            attack.actor == actor && tick.saturating_sub(attack.tick) <= KILL_TICKS
        });
        killed.map(|index| self.recent.swap_remove(index)).is_some()
    }
}

/// Reports loaded column counts of 10, 20, 50, 100, 200, 500 and so on, each once per world.
#[derive(Default)]
pub struct ChunkMilestones {
    reached: usize,
}

impl ChunkMilestones {
    /// The milestone `loaded` columns newly reach. An empty world starts over.
    pub fn observe(&mut self, loaded: usize) -> Option<EventKind> {
        let milestone = round_below(loaded);
        if loaded == 0 {
            self.reached = 0;
        }
        (milestone > self.reached).then(|| {
            self.reached = milestone;
            EventKind::ChunkMilestone {
                milestone,
                loaded_columns: loaded,
            }
        })
    }
}

/// The largest 1, 2 or 5 times a power of ten at most `count`, or 0 below the first.
fn round_below(count: usize) -> usize {
    if count < FIRST_MILESTONE {
        return 0;
    }
    let unit = 10_usize.pow(count.ilog10());
    match count / unit {
        1 => unit,
        2..=4 => 2 * unit,
        _ => 5 * unit,
    }
}

/// Collects every rendered frame's real duration into one sample a second.
#[derive(Default)]
pub struct FrameTimes {
    frames: Vec<Duration>,
    total: Duration,
}

impl FrameTimes {
    pub fn record(&mut self, frame: Duration) {
        self.frames.push(frame);
        self.total += frame;
    }

    /// The sample since the last one, once it covers [`SAMPLE_PERIOD`].
    pub fn sample(&mut self) -> Option<EventKind> {
        if self.total < SAMPLE_PERIOD {
            return None;
        }
        let Self { mut frames, total } = std::mem::take(self);
        frames.sort_unstable();
        let count = frames.len();
        let ms = |duration: Duration| duration.as_secs_f64() * 1000.0;
        Some(EventKind::FrameTimeSample {
            fps: count as f64 / total.as_secs_f64(),
            mean_ms: ms(total) / count as f64,
            p99_ms: ms(frames[(count * 99).div_ceil(100) - 1]),
            max_ms: ms(frames[count - 1]),
        })
    }
}

//! Offline BDS 1.26.51 movement-diff replay. Fixture origins and scope are in tests/data.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use serde::Deserialize;
use serde_json::Value;
use sim::{
    Aabb, CollisionQuery, CollisionWorld, MovementInput, PLAYER_NETWORK_OFFSET, PlayerState,
    Simulator, Vec3, WorldQueryError,
};

const SOURCE: &str = "BDS 1.26.51";
const TRACES: &str = "bds-1.26.51-movement-diff.json";
const LOCAL: &str = "CINNABAR_MOVEMENT_DIFF_DIR";

#[derive(Deserialize)]
struct Corpus {
    scenarios: Vec<Scenario>,
}

#[derive(Deserialize)]
struct Scenario {
    name: String,
    #[serde(rename = "description")]
    _description: String,
    world: Vec<Fill>,
    start: Start,
    inputs: Vec<Segment>,
    #[serde(flatten)]
    other: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct Fill {
    from: [i32; 3],
    to: [i32; 3],
    block: Value,
}

#[derive(Deserialize)]
struct Start {
    feet: [f32; 3],
    #[serde(flatten)]
    other: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct Segment {
    ticks: u32,
    #[serde(default)]
    forward: f32,
    #[serde(default)]
    strafe: f32,
    #[serde(default)]
    jump: bool,
    #[serde(flatten)]
    other: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct Traces {
    implementation: String,
    source: String,
    scenarios: BTreeMap<String, Trace>,
}

#[derive(Deserialize)]
struct Trace {
    ticks: Vec<Tick>,
    #[serde(flatten)]
    other: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct Tick {
    tick: u64,
    position: Exact,
    velocity: Option<Exact>,
    on_ground: bool,
}

#[derive(Deserialize)]
struct Exact {
    value: [f32; 3],
    bits: [String; 3],
}

impl Exact {
    /// Uses hex as the oracle and rejects a contradictory decimal even if replay matches.
    fn compare(&self, field: &str, actual: [f32; 3]) -> Result<(), String> {
        for (i, axis) in ["x", "y", "z"].into_iter().enumerate() {
            let hex = &self.bits[i];
            let expected = u32::from_str_radix(hex, 16)
                .map_err(|_| format!("{field}.{axis}: invalid f32 bits {hex:?}"))?;
            let got = actual[i].to_bits();
            if expected != got {
                return Err(format!(
                    "{field}.{axis}: expected 0x{expected:08x}, got 0x{got:08x}, xor 0x{:08x}",
                    expected ^ got
                ));
            }
            if hex.len() != 8 || expected != self.value[i].to_bits() {
                return Err(format!(
                    "{field}.{axis}: inconsistent fixture value and bits {hex:?}"
                ));
            }
        }
        Ok(())
    }
}

struct StoneWorld(Vec<Aabb>);

impl CollisionWorld for StoneWorld {
    /// Stone fills use the shape adapter's default surface friction.
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(
            self.0
                .iter()
                .copied()
                .filter(|shape| shape.intersects(query))
                .collect(),
        ))
    }
}

impl Scenario {
    /// Only admit ordinary movement with no unmodeled blocks, inputs, events or speed changes.
    fn supported(&self, trace: &Trace) -> bool {
        self.other.is_empty()
            && self.start.other.is_empty()
            && trace.other.is_empty()
            && self
                .world
                .iter()
                .all(|fill| fill.block == serde_json::json!({"name":"minecraft:stone"}))
            && self.inputs.iter().all(|run| {
                run.other.is_empty() && run.forward * run.forward + run.strafe * run.strafe <= 1.0
            })
    }

    /// Builds the inclusive fills and advances one continuous simulation from the teleport.
    fn replay(&self, trace: &Trace) -> Result<(), String> {
        let world = StoneWorld(
            self.world
                .iter()
                .map(|fill| {
                    let [x, y, z] = fill.from.map(f64::from);
                    let [right, top, far] = fill.to.map(|v| f64::from(v) + 1.0);
                    Aabb::new(Vec3::new(x, y, z), Vec3::new(right, top, far))
                })
                .collect(),
        );
        let [x, y, z] = self.start.feet.map(f64::from);
        let mut state = PlayerState::new(Vec3::new(x, y, z));
        // The corpus starts grounded at rest, including starts over air.
        state.on_ground = true;
        let simulator = Simulator::default();
        let mut ticks = trace.ticks.iter();
        for segment in &self.inputs {
            let input = MovementInput {
                forward: segment.forward.into(),
                strafe: segment.strafe.into(),
                move_vector_is_raw: true,
                jumping: segment.jump,
                jump_pressed: segment.jump,
                ..Default::default()
            };
            if segment.ticks == 0 {
                return Err("empty input segment".into());
            }
            for _ in 0..segment.ticks {
                let tick = state.tick + 1;
                let expected = ticks
                    .next()
                    .ok_or_else(|| format!("tick {tick}: missing state"))?;
                if expected.tick != tick {
                    return Err(format!("tick {tick}: found tick {}", expected.tick));
                }
                let result = simulator
                    .tick(&mut state, input, &world)
                    .map_err(|error| format!("tick {tick}: {error}"))?;
                let position = result.position;
                let wire = [
                    position.x as f32,
                    position.y as f32 + PLAYER_NETWORK_OFFSET,
                    position.z as f32,
                ];
                expected
                    .position
                    .compare("position", wire)
                    .map_err(|error| format!("tick {tick} {error}"))?;
                if let Some(velocity) = &expected.velocity {
                    let v = result.velocity;
                    velocity
                        .compare("velocity", [v.x as f32, v.y as f32, v.z as f32])
                        .map_err(|error| format!("tick {tick} {error}"))?;
                }
                if result.on_ground != expected.on_ground {
                    return Err(format!(
                        "tick {tick} on_ground: expected {}, got {}",
                        expected.on_ground, result.on_ground
                    ));
                }
            }
        }
        if state.tick == 0 || ticks.next().is_some() {
            return Err(format!(
                "{} inputs for {} recorded ticks",
                state.tick,
                trace.ticks.len()
            ));
        }
        Ok(())
    }
}

/// Pairs scenario names and returns the number outside this adapter's scope.
fn check(corpus: &[u8], traces: &[u8]) -> usize {
    let corpus: Corpus = serde_json::from_slice(corpus).expect("movement-diff corpus");
    let traces: Traces = serde_json::from_slice(traces).expect("movement-diff traces");
    assert_eq!(traces.implementation, "bds");
    assert_eq!(traces.source.split(',').next(), Some(SOURCE));
    let mut names = BTreeSet::new();
    let mut skipped = 0;
    for scenario in &corpus.scenarios {
        let name = &scenario.name;
        assert!(names.insert(name), "duplicate scenario {name}");
        let trace = traces
            .scenarios
            .get(name)
            .unwrap_or_else(|| panic!("{SOURCE} {name}: missing trace"));
        if !scenario.supported(trace) {
            skipped += 1;
            continue;
        }
        scenario
            .replay(trace)
            .unwrap_or_else(|error| panic!("{SOURCE} {name} {error}"));
    }
    assert_eq!(traces.scenarios.len(), names.len(), "unpaired traces");
    assert!(skipped < names.len(), "no supported {SOURCE} scenarios");
    skipped
}

#[test]
fn bds_1_26_51_recorded_ticks() {
    assert_eq!(
        check(
            include_bytes!("../data/corpus.json"),
            include_bytes!("../data/bds-1.26.51-movement-diff.json"),
        ),
        0
    );
}

#[derive(Deserialize)]
struct Synthetic {
    scenario: Scenario,
    trace: Trace,
}

#[test]
fn synthetic_strafe_and_first_bit_difference() {
    let Synthetic {
        scenario,
        mut trace,
    } = serde_json::from_str(include_str!("../data/synthetic.json")).unwrap();
    assert!(scenario.supported(&trace));
    scenario.replay(&trace).unwrap();
    let velocity = trace.ticks[5].velocity.as_mut().unwrap();
    velocity.bits[0] = "3d5b2b36".into();
    velocity.value[0] = f32::from_bits(0x3d5b2b36);
    trace.ticks[6].position.bits[1] = "00000000".into();
    assert_eq!(
        scenario.replay(&trace).unwrap_err(),
        "tick 6 velocity.x: expected 0x3d5b2b36, got 0x3d5b2b37, xor 0x00000001"
    );
}

#[test]
fn local_bds_1_26_51_movement_diff() {
    let Some(dir) = std::env::var_os(LOCAL) else {
        eprintln!("missing fixture: {SOURCE} movement-diff (set {LOCAL})");
        return;
    };
    let dir = Path::new(&dir);
    let (inputs, traces) = if dir.join("tools/movement-diff").is_dir() {
        (
            dir.join("tools/movement-diff/corpus.json"),
            dir.join("crates/bds-sweep/testdata").join(TRACES),
        )
    } else {
        (dir.join("corpus.json"), dir.join(TRACES))
    };
    for path in [&inputs, &traces] {
        if !path.try_exists().unwrap() {
            eprintln!("missing fixture: {SOURCE} movement-diff {}", path.display());
            return;
        }
    }
    let skipped = check(
        &std::fs::read(inputs).unwrap(),
        &std::fs::read(traces).unwrap(),
    );
    eprintln!("{SOURCE} movement-diff: {skipped} scenarios outside the stone and air adapter");
}

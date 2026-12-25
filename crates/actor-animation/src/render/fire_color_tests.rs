use super::super::*;
use assets::{CompiledMolangExpression, EntityGeometryScalar, MolangOp};

const OVERLAY: [f32; 4] = [0.25, 0.5, 0.75, 0.5];
const HURT: [f32; 4] = [0.75, 0.0, 0.0, 0.5];
const FIRE: [f32; 4] = [0.5, 0.25, 0.0, 0.75];

/// One rig whose only controller authors an overlay, a hurt colour and, optionally, a fire colour.
fn store(authored_fire: bool) -> (ActorAnimationStore, TestActor) {
    let identifier = "custom:fire_color";
    let mut compiled = crate::test_support::counting_random_compiled(identifier);
    let mut ops = compiled.molang_ops.into_vec();
    let mut expressions = compiled.molang_expressions.into_vec();
    let mut constant = |color: [f32; 4]| {
        color.map(|value| {
            expressions.push(CompiledMolangExpression {
                first_op: ops.len() as u32,
                op_count: 1,
                max_stack: 1,
            });
            ops.push(MolangOp::Push(EntityGeometryScalar::new(value).unwrap()));
            expressions.len() as u32 - 1
        })
    };
    let layer = &mut compiled.render.layers[0];
    layer.overlay_color = Some(constant(OVERLAY));
    layer.hurt_color = Some(constant(HURT));
    layer.on_fire_color = authored_fire.then(|| constant(FIRE));
    compiled.molang_ops = ops.into();
    compiled.molang_expressions = expressions.into();
    let assets = RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap();
    let mut actor = tests::actor_with_metadata(HashMap::new());
    actor.kind = protocol::ActorKind::Entity {
        identifier: identifier.into(),
    };
    let mut store = ActorAnimationStore::with_assets(Arc::new(assets));
    store.insert(1, 0, &actor);
    (store, actor)
}

/// The overlay the completed tick keeps and the one a frame inside that tick samples.
fn overlays(store: &mut ActorAnimationStore, actor: &TestActor) -> [[f32; 4]; 2] {
    store.advance_tick(
        &HashMap::from([(actor.runtime_id, actor.clone())]),
        None,
        None,
        true,
        true,
        |_| Default::default(),
    );
    let tick = store.get(actor.runtime_id).unwrap().render[0].overlay;
    [tick, sampled(store, actor)]
}

fn sampled(store: &ActorAnimationStore, actor: &TestActor) -> [f32; 4] {
    let mut budget = MAX_MOLANG_OPS_PER_RENDER_FRAME;
    store
        .render_layers(actor, 0.5, [0.0; 2], [0.0; 3], &mut budget, true)
        .unwrap()
        .render[0]
        .overlay
}

#[test]
fn damage_comes_before_fire_and_fire_before_the_overlay() {
    for authored in [false, true] {
        let (mut store, mut actor) = store(authored);
        assert_eq!(overlays(&mut store, &actor), [OVERLAY; 2]);

        actor.status.on_fire = true;
        actor.status.on_fire_time = Some(7);
        let fire = if authored {
            FIRE
        } else {
            default_on_fire_color(true, 7)
        };
        assert_eq!(overlays(&mut store, &actor), [fire; 2]);

        actor.status.overlay_alpha = 0.6;
        assert_eq!(sampled(&store, &actor), HURT, "a hit does not wait a tick");
        assert_eq!(overlays(&mut store, &actor), [HURT; 2]);

        actor.status.overlay_alpha = 0.0;
        assert_eq!(overlays(&mut store, &actor), [fire; 2]);
    }
}

#[test]
fn the_fire_color_starts_after_one_tick_and_lasts_through_the_fade() {
    let (mut store, mut actor) = store(true);
    for (burning, ticks, expected) in [
        (true, Some(0), OVERLAY),
        (true, Some(1), FIRE),
        (true, Some(4_000), FIRE),
        (false, Some(0), FIRE),
        (false, Some(4), FIRE),
        (false, Some(5), OVERLAY),
        (true, None, OVERLAY),
    ] {
        actor.status.on_fire = burning;
        actor.status.on_fire_time = ticks;
        assert_eq!(
            overlays(&mut store, &actor),
            [expected; 2],
            "burning {burning}, {ticks:?}"
        );
    }
}

#[test]
fn the_default_fire_color_ramps_pulses_and_fades() {
    let near = |burning, ticks, expected: [f32; 4]| {
        let actual = default_on_fire_color(burning, ticks);
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(a, b)| (a - b).abs() < 1e-5),
            "burning {burning}, {ticks}: {actual:?}"
        );
    };
    near(true, 0, [0.8, 0.3, 0.0, 0.0]);
    near(true, 5, [0.8, 0.15, 0.0, 0.7]);
    near(true, 10, [0.8, 0.3, 0.0, 0.7]);
    near(false, 0, [0.8, 0.3, 0.0, 0.7]);
    near(false, 5, [0.8, 0.15, 0.0, 0.0]);
}

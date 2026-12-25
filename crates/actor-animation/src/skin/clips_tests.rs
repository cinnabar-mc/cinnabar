use super::*;
use crate::test_support::scalar;
use assets::{
    CompiledEntityAssets, EntityAnimationChannel, EntityAnimationClip, EntityAnimationController,
    EntityAnimationKeyframe, EntityAssetSymbol, EntityControllerState, EntityRigAnimationBinding,
    MolangSymbol,
};
use render_api::SkinGeometrySource;

/// Name symbols: one the skin replaces, and one it does not.
const ALIAS: u32 = 0;
const OTHER: u32 = 1;
/// Clips: the player's own, and the skin's.
const AUTHORED: u32 = 0;
const SKIN: u32 = 1;
const ZOMBIE_ARMS: &str = r#"{"animations":{"move.arms":"animation.skin"}}"#;

/// A rig whose controller nests one that plays the authored clip, beside a clip that only a skin
/// names, bound to its bone by name.
fn nested() -> CompiledEntityAssets {
    let mut compiled = crate::rig_plans::tests::with_controller(
        crate::test_support::counting_random_compiled("minecraft:test"),
    );
    compiled.rig_bindings[0].pre_animation = None;
    compiled.render.layers[0].color = None;
    compiled.molang_expressions = Box::new([]);
    compiled.molang_ops = Box::new([]);
    compiled.molang_symbols = ["move.arms", "root"]
        .map(|name| MolangSymbol {
            kind: MolangSymbolKind::Name,
            identifier: name.into(),
        })
        .into();

    let authored = compiled.animation_clips[0];
    let symbol = authored.symbol + 1;
    let mut symbols = compiled.symbols.into_vec();
    symbols.insert(
        symbol as usize,
        EntityAssetSymbol {
            identifier: "animation.skin".into(),
            ..symbols[authored.symbol as usize].clone()
        },
    );
    compiled.symbols = symbols.into();
    *compiled.rig_bindings[0].render_controller.as_mut().unwrap() += 1;
    compiled.animation_clips = [
        authored,
        EntityAnimationClip {
            symbol,
            first_channel: 1,
            geometry: None,
            ..authored
        },
    ]
    .into();
    let channel = compiled.animation_channels[0].clone();
    compiled.animation_channels = [
        channel.clone(),
        EntityAnimationChannel {
            bone_name: Some("rightitem".into()),
            first_keyframe: 1,
            ..channel
        },
    ]
    .into();
    let rest = EntityAnimationKeyframe {
        expressions: [None; 3],
        ..compiled.animation_keyframes[0]
    };
    compiled.animation_keyframes = [
        rest,
        EntityAnimationKeyframe {
            value: [scalar(0.0), scalar(16.0), scalar(0.0)],
            ..rest
        },
    ]
    .into();

    compiled.rig_animations = Box::new([]);
    compiled.rig_geometries[0].animation_count = 0;
    compiled.rig_controllers[0].name = OTHER;
    let controller = compiled.controllers[0].symbol + 1;
    compiled.controllers = [0, 1]
        .map(|first_state| EntityAnimationController {
            symbol: controller,
            first_state,
            state_count: 1,
            initial_state: 0,
        })
        .into();
    compiled.controller_states = [0, 1]
        .map(|first_animation| EntityControllerState {
            name: OTHER,
            first_animation,
            animation_count: 1,
            ..Default::default()
        })
        .into();
    compiled.controller_animations = [
        EntityControllerAnimationTarget::Controller(1),
        EntityControllerAnimationTarget::Clip(AUTHORED),
    ]
    .map(|target| EntityControllerAnimation {
        target,
        weight: None,
        alias: Some(OTHER),
    })
    .into();
    compiled
}

/// Ticks one rig once per entry of `patches`, wearing a skin with that resource patch.
fn poses(compiled: CompiledEntityAssets, patches: &[Option<&str>]) -> Vec<Vec<BoneTransform>> {
    let assets = Arc::new(
        RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap(),
    );
    let mut store = ActorAnimationStore::with_assets(assets);
    let actor = TestActor::default();
    let runtime_id = actor.runtime_id;
    store.insert(1, 0, &actor);
    let actors = HashMap::from([(runtime_id, actor)]);
    patches
        .iter()
        .map(|patch| {
            let skin = patch.map(|patch| {
                Arc::new(SkinGeometrySource {
                    resource_patch: patch.into(),
                    geometry_data: "".into(),
                    animations: Arc::from([]),
                })
            });
            if let Some(skin) = &skin {
                store.request_skin_preparation(skin);
                store.submit_skin_preparation();
                store.finish_skin_fixture_batch();
            }
            store.advance_tick(&actors, None, None, true, true, |_| ActorTickContext {
                skin_geometry: skin.clone(),
                ..ActorTickContext::default()
            });
            store.get(runtime_id).unwrap().current.to_vec()
        })
        .collect()
}

/// The rig at rest, and posed by the skin's clip alone.
fn expected() -> [Vec<BoneTransform>; 2] {
    let mut authored = nested();
    authored.controller_animations[1].target = EntityControllerAnimationTarget::Clip(SKIN);
    let [rest, posed] = [nested(), authored].map(|compiled| poses(compiled, &[None]).remove(0));
    assert_ne!(rest, posed);
    [rest, posed]
}

/// Zombie, statue and one-armed skins name a clip the player does not play itself; it takes the
/// place of whatever the player calls by that name, a controller included.
#[test]
fn a_worn_skin_plays_its_own_clip_wherever_the_player_uses_the_name() {
    let [_, posed] = expected();
    let mut clip = nested();
    clip.controller_animations[1].alias = Some(ALIAS);
    let mut controller = nested();
    controller.controller_animations[0].alias = Some(ALIAS);
    let mut animated_controller = nested();
    animated_controller.rig_controllers[0].name = ALIAS;
    let mut animated_clip = nested();
    animated_clip.rig_controllers = Box::new([]);
    animated_clip.rig_geometries[0].controller_count = 0;
    animated_clip.rig_geometries[0].animation_count = 1;
    animated_clip.rig_animations = [EntityRigAnimationBinding {
        name: ALIAS,
        clip: AUTHORED,
        weight: None,
        order: 0,
    }]
    .into();
    for compiled in [clip, controller, animated_controller, animated_clip] {
        assert_eq!(
            poses(compiled, &[Some(ZOMBIE_ARMS)]),
            std::slice::from_ref(&posed)
        );
    }
}

#[test]
fn taking_the_skin_off_or_naming_an_unknown_animation_keeps_the_authored_clip() {
    let [rest, posed] = expected();
    let mut compiled = nested();
    compiled.controller_animations[1].alias = Some(ALIAS);
    let unknown = r#"{"animations":{"move.arms":"animation.missing","bob":"animation.skin"}}"#;
    assert_eq!(
        poses(compiled, &[Some(ZOMBIE_ARMS), None, Some(unknown)]),
        [posed, rest.clone(), rest]
    );
}

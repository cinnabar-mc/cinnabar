use std::sync::Arc;

use bevy::{
    ecs::system::RunSystemOnce,
    prelude::{Transform, World},
};
use render_scene::BoltRecord;

use super::*;

const EYE: Vec3 = Vec3::new(8.0, 100.0, 8.0);
const NOON: f64 = 6_000.0;

fn noon() -> AtmosphereFrame {
    AtmosphereFrame::from_bedrock_time(NOON, 0.0, 0.0)
}

/// A world with one stock camera at [`EYE`] under `frame`, without clouds.
fn world(frame: AtmosphereFrame) -> (World, Entity) {
    let mut world = World::new();
    world.insert_resource(frame);
    world.insert_resource(CloudVisibility(false));
    world.init_resource::<FogCulledViews>();
    let camera = world
        .spawn((
            Camera::default(),
            GlobalTransform::from(Transform::from_translation(EYE)),
        ))
        .id();
    (world, camera)
}

fn cull(world: &mut World, camera: Entity) -> Option<CullFog> {
    world.run_system_once(find_fog_culls).unwrap();
    world.resource::<FogCulledViews>().of(camera)
}

/// Whether the cull hides the full section whose nearest face is `gap` blocks along x and whose
/// top is `top`.
fn hides(fog: CullFog, gap: f32, top: f32) -> bool {
    let low = [EYE.x + gap, top - 16.0, EYE.z - 8.0];
    fog.hides(low, low.map(|value| value + 16.0))
}

#[test]
fn sections_past_each_medium_fog_are_hidden_and_straddling_ones_kept() {
    for (name, frame) in [
        ("air", noon()),
        ("water", noon().with_camera_medium(CameraMedium::Water)),
        ("lava", noon().with_camera_medium(CameraMedium::Lava)),
        ("blindness", noon().with_vision_effects(1.0, 0.0, 0.0)),
        ("darkness", noon().with_vision_effects(0.0, 1.0, 0.0)),
    ] {
        let (mut world, camera) = world(frame);
        let fog = cull(&mut world, camera).unwrap_or_else(|| panic!("{name} fog culls"));
        let end = frame.fog_end();
        assert!(hides(fog, end + FOG_MARGIN + 0.1, EYE.y), "{name}: beyond");
        assert!(!hides(fog, end, EYE.y), "{name}: at the fog end");
        // The centre lies past the fog end and only the nearest face reaches inside it.
        assert!(!hides(fog, end - 0.5, EYE.y), "{name}: straddling");
    }
}

/// The fog shaders measure straight-line distance, so height counts as much as x and z.
#[test]
fn the_nearest_corner_is_measured_in_three_dimensions() {
    let fog = CullFog {
        eye: [0.0; 3],
        distance: 30.0,
        ceiling: f32::MAX,
    };
    let hides = |low: [f32; 3]| fog.hides(low, low.map(|value| value + 16.0));
    assert!(!hides([17.0, 17.0, 17.0]), "corner 29.4 away");
    assert!(hides([18.0, 18.0, 18.0]), "corner 31.2 away");
    assert!(!hides([22.0, 0.0, 0.0]), "face 22 away");
    assert!(hides([-8.0, -47.0, -8.0]), "31 blocks straight down");
    assert!(!hides([-8.0, -8.0, -8.0]), "around the eye");
}

#[test]
fn unusable_fog_distances_never_cull() {
    for (start, end) in [
        (0.0, 0.0),
        (0.0, -1.0),
        (0.0, f32::INFINITY),
        (0.0, f32::NAN),
        (f32::NAN, 10.0),
    ] {
        assert_eq!(opaque_distance(start, end, 0.0, EYE), None);
    }
    assert_eq!(opaque_distance(0.0, 10.0, 0.0, Vec3::NAN), None);
    // Inverted fog is opaque only past its start.
    assert!(opaque_distance(50.0, 10.0, 0.0, EYE).unwrap() > 50.0);
}

/// Sections stay wherever the open sky behind them is not the fog colour.
#[test]
fn only_sections_with_fog_coloured_sky_behind_them_are_hidden() {
    let ceiling = |frame, skybox, clouds, y| flat_backdrop_ceiling(frame, skybox, clouds, y);
    let water = noon().with_camera_medium(CameraMedium::Water);
    assert_eq!(ceiling(noon(), false, false, 100.0), Some(100.0));
    assert_eq!(ceiling(water, false, false, 100.0), Some(f32::MAX));
    assert_eq!(ceiling(water, false, true, 100.0), Some(100.0));
    assert_eq!(ceiling(water, false, true, 250.0), None, "clouds below");
    assert_eq!(ceiling(water, true, false, 100.0), None, "pack skybox");
    let midnight = AtmosphereFrame::from_bedrock_time(18_000.0, 0.0, 0.0);
    assert_eq!(ceiling(midnight, false, false, 100.0), None, "stars");
    let end = noon().with_sky_kind(SkyKind::End);
    assert_eq!(ceiling(end, false, false, 100.0), None, "End sky");
    let darkened = noon().with_boss_environment(true, false);
    assert_eq!(ceiling(darkened, false, false, 100.0), None, "boss sky");
}

#[test]
fn views_that_read_fogged_terrain_never_cull() {
    let water = noon().with_camera_medium(CameraMedium::Water);
    let (mut world, camera) = world(water);
    assert!(cull(&mut world, camera).is_some());

    world.entity_mut(camera).insert(ShaderPackRendering);
    assert_eq!(cull(&mut world, camera), None, "shader pack");
    world.entity_mut(camera).remove::<ShaderPackRendering>();

    world
        .entity_mut(camera)
        .insert(EnhancedRendering::default());
    assert_eq!(cull(&mut world, camera), None, "Enhanced");
    world.entity_mut(camera).remove::<EnhancedRendering>();

    world.entity_mut(camera).insert(Smaa::default());
    assert_eq!(cull(&mut world, camera), None, "SMAA");
    world.entity_mut(camera).remove::<Smaa>();

    world.entity_mut(camera).insert(CameraMotionBlur {
        exposure_seconds: 0.01,
        samples: 8,
        reset_epoch: 0,
        delta_seconds: 0.01,
    });
    assert_eq!(cull(&mut world, camera), None, "motion blur");
    world.entity_mut(camera).remove::<CameraMotionBlur>();
    assert!(cull(&mut world, camera).is_some());
}

/// Fully fogged terrain hides unfogged draws, so the cull starts behind the farthest one.
#[test]
fn unfogged_content_pushes_the_cull_out() {
    let (mut world, camera) = world(noon().with_vision_effects(1.0, 0.0, 0.0));
    let near = cull(&mut world, camera).unwrap().distance;
    let [x, y, z] = EYE.to_array();

    world.insert_resource(ParticleGpuFrame {
        opaque: Arc::from([particles::ParticleInstance {
            center_light: [x + 50.0, y, z, 0.0],
            ..Default::default()
        }]),
        ..Default::default()
    });
    assert!(cull(&mut world, camera).unwrap().distance > near.max(50.0));
    world.remove_resource::<ParticleGpuFrame>();

    let vertex = |distance: f32, actor_light| render_model::BlockEntityVertex {
        position: [x + distance, y, z],
        actor_light,
        ..Default::default()
    };
    // The lit vertex fades into fog; the beam and the crack do not.
    let mut frame = render_model::BlockEntityFrame {
        revision: 1,
        solid: Arc::from([vertex(90.0, 1)]),
        ..Default::default()
    };
    world.insert_resource(BlockEntityFrameResource(frame.clone()));
    assert_eq!(cull(&mut world, camera).unwrap().distance, near);
    frame.revision = 2;
    frame.overlay = Arc::from([vertex(70.0, u32::MAX)]);
    world.insert_resource(BlockEntityFrameResource(frame.clone()));
    assert!(cull(&mut world, camera).unwrap().distance > 70.0);
    frame.revision = 3;
    frame.crack = Arc::from([vertex(120.0, 1)]);
    world.insert_resource(BlockEntityFrameResource(frame));
    assert!(cull(&mut world, camera).unwrap().distance > 120.0);

    world.insert_resource(LightningScene {
        records: vec![BoltRecord {
            start: [0.0; 3],
            half_width: 1.0,
            end: [0.0; 3],
            intensity: 1.0,
        }],
    });
    assert_eq!(cull(&mut world, camera), None, "a bolt has no bound");
}

/// Additive actors brighten the fog behind them, so only plain ones may be ignored.
#[test]
fn only_plain_actors_fade_into_fog() {
    use render_api::render_state::{BlendFactor, RenderState};
    let mut additive = BlendState::ALPHA;
    additive.color.destination = BlendFactor::One;
    let raster = |blend| RenderState {
        blend,
        ..Default::default()
    };
    let rig = ActorRigRenderFrame {
        rasters: Arc::from([
            raster(None),
            raster(Some(BlendState::ALPHA)),
            raster(Some(additive)),
        ]),
        ..Default::default()
    };
    let fades = |raster, strength| {
        let mut instance = ActorGpuInstance {
            raster,
            ..Default::default()
        };
        instance.glint[2] = strength;
        fades_into_fog(&rig, &instance)
    };
    assert!(fades(0, 0.0) && fades(1, 0.0));
    assert!(!fades(2, 0.0), "additive");
    assert!(!fades(0, 1.0), "glint");
    assert!(!fades(9, 0.0), "unknown raster");
}

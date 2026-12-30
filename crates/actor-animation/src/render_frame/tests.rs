use super::*;

mod camera_endpoints;
mod continuity;
mod first_presentation;
mod frame_budget;
mod held_scale;
mod material_sampling;
mod reuse;
mod rotation;
mod walk;

pub(super) struct Snapshots<'a>(pub(super) &'a HashMap<u64, TestActor>, pub(super) u64);

impl AnimatedActors for Snapshots<'_> {
    fn animated_actor(&self, id: u64) -> Option<&dyn AnimatedActor> {
        self.0.animated_actor(id)
    }

    fn snapshot_revision(&self, _id: u64) -> Option<u64> {
        Some(self.1)
    }
}

/// Draws a one-clip rig's layer on a second geometry, whose copy of the clip reads keyframe 1.
pub(crate) fn add_layer_geometry(
    mut compiled: assets::CompiledEntityAssets,
) -> assets::CompiledEntityAssets {
    let mut geometry = compiled.geometries[0].clone();
    geometry.identifier = "geometry.layer".into();
    let mut symbols = compiled.symbols.into_vec();
    symbols.insert(
        2,
        assets::EntityAssetSymbol {
            kind: assets::EntityAssetKind::Geometry,
            identifier: geometry.identifier.clone(),
            source_index: geometry.source_index,
            dependencies: Box::new([]),
            mount_equipment: assets::entity::mount::MountEquipment::Unresolved,
        },
    );
    compiled.symbols = symbols.into();
    compiled.geometries = vec![compiled.geometries[0].clone(), geometry].into();
    *compiled.rig_bindings[0].render_controller.as_mut().unwrap() += 1;
    compiled.animation_clips[0].symbol += 1;
    let mut clip = compiled.animation_clips[0];
    clip.geometry = Some(1);
    clip.first_channel = 1;
    compiled.animation_clips = vec![compiled.animation_clips[0], clip].into();
    let mut channel = compiled.animation_channels[0].clone();
    channel.first_keyframe = 1;
    compiled.animation_channels = vec![compiled.animation_channels[0].clone(), channel].into();
    compiled.animation_keyframes = compiled.animation_keyframes.repeat(2).into();
    compiled.render.layers[0].geometry_count = 1;
    compiled.render.geometries = vec![assets::EntityRenderGeometry {
        condition: None,
        geometry: 1,
    }]
    .into();
    compiled
}

/// Java replaces both bone endpoints and keeps every controller and equipment property.
fn assert_java_style(native: &ActorRenderLayers<'_>, java: &ActorRenderLayers<'_>) {
    let mut style = native.render.to_vec();
    for layer in &mut style {
        layer.previous_pose = Arc::from([]);
        layer.pose = Arc::from([]);
    }
    assert_eq!(&*java.render, style.as_slice());
    assert_eq!(java.visibility, native.visibility);
    assert_eq!(java.held_item_scale, native.held_item_scale);
}

/// Captures only authored VM/controller/clock state that render evaluation must not commit.
fn authored_state(store: &ActorAnimationStore) -> String {
    let state = store.rigs.values().next().unwrap();
    format!(
        "{:?}",
        (&state.variables, &state.controllers, &state.clips.clocks)
    )
}

#[test]
fn native_complete_sample_keeps_authored_state_and_borrows_unchanged_skin_layers() {
    let actor = super::super::tests::actor_with_metadata(HashMap::new());
    let mut store = ActorAnimationStore::with_assets(crate::test_support::counting_random_assets());
    store.insert(1, 0, &actor);
    store.advance_tick(
        &HashMap::from([(actor.runtime_id, actor.clone())]),
        None,
        None,
        true,
        true,
        |_| ActorTickContext::default(),
    );
    let before = authored_state(&store);
    let stats = store.stats();
    let rig = store.get(actor.runtime_id).unwrap();
    let completed = (
        rig.completed_tick,
        rig.previous.to_vec(),
        rig.current.to_vec(),
        rig.render.to_vec(),
    );
    for alpha in [0.25, 0.75, 0.25] {
        let mut budget = MAX_MOLANG_OPS_PER_RENDER_FRAME;
        let sampled = store
            .render_layers(&actor, alpha, [0.0; 2], [0.0; 3], &mut budget, true)
            .unwrap();
        assert!(matches!(sampled.render, Cow::Owned(_)));
        assert!(matches!(sampled.skin, Cow::Borrowed(_)));
        assert_eq!(sampled.render[0].color[0], 1.0);
        assert_eq!(sampled.render[0].color[2..], [alpha; 2]);
        assert_eq!(authored_state(&store), before);
        assert_eq!(store.stats(), stats);
    }
    let unchanged = store.get(actor.runtime_id).unwrap();
    assert_eq!(
        (
            unchanged.completed_tick,
            unchanged.previous.to_vec(),
            unchanged.current.to_vec(),
            unchanged.render.to_vec()
        ),
        completed
    );
}

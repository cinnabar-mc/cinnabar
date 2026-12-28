use super::super::jobs::{FACING_REST, GeometryCategory};
use super::*;
use std::sync::Arc;

#[test]
fn expansion_sources_must_share_carrier_revision_and_authored_bindings() {
    let selected =
        ChunkTextureAssets::with_revision(Arc::new(assets::RuntimeAssets::diagnostic()), 1);
    let newer = ChunkTextureAssets::with_revision(Arc::clone(selected.assets()), 2);
    let other = ChunkTextureAssets::with_revision(Arc::new(assets::RuntimeAssets::diagnostic()), 1);
    assert!(expansion_sources_match(
        &selected,
        &selected.clone(),
        selected.identity()
    ));
    assert!(!expansion_sources_match(
        &newer,
        &selected,
        newer.identity()
    ));
    assert!(!expansion_sources_match(
        &other,
        &selected,
        other.identity()
    ));
    assert!(!expansion_sources_match(
        &selected,
        &selected,
        newer.identity()
    ));
    let page = || assets::TextureArray {
        layers: 0,
        mips: Default::default(),
    };
    let authored =
        selected.with_updated_enhanced(Some(Arc::new(assets::texture::EnhancedTextureAssets {
            color_pages: [page(), page()],
            normal_pages: [page(), page()],
            mer_pages: [page(), page()],
            texture_refs: Box::new([]),
        })));
    assert!(!expansion_sources_match(
        &authored,
        &selected,
        selected.identity()
    ));
    assert!(expansion_sources_match(
        &authored,
        &authored.clone(),
        selected.identity()
    ));
}

#[test]
fn release_all_drops_retained_expansion_buffers() {
    let Some(gpu) = crate::gpu_snapshot::Gpu::new() else {
        return;
    };
    let device = RenderDevice::from(gpu.device);
    let queue = RenderQueue::new(gpu.queue);
    let mut geometry = ShaderpackGeometry::new(&device, Some(false));
    geometry
        .expansion
        .write(&device, &queue, &[0, 0], [0; PARAM_WORDS], &[&[[0; 4]]]);
    assert!(geometry.expansion.jobs().is_some());
    assert!(geometry.expansion.params(0).is_some());
    geometry.release_all();
    assert!(geometry.expansion.jobs().is_none());
    assert!(geometry.expansion.params(0).is_none());
    assert!(geometry.inputs.is_none());
    assert!(geometry.views.is_empty() && geometry.shadows.is_empty());
}

/// Inputs with independent GPU buffer identities and one atlas generation.
fn expansion_inputs() -> ExpansionInputs {
    ExpansionInputs {
        materials: BufferId::new(),
        model_templates: BufferId::new(),
        biome_tints: BufferId::new(),
        biome_tint_table: ChunkBiomeTintIdentity::new(4, 5),
        atlas_generation: 1,
        attribute_key: AttributeKey {
            assets: 1,
            revision: 1,
            block_ids: None,
        },
        separate_ao: false,
        old_lighting: false,
    }
}

#[test]
fn palette_refresh_keeps_resident_faces_drawable_until_their_replacement() {
    let previous = expansion_inputs();
    let mut current = previous.clone();
    current.biome_tints = BufferId::new();
    let mut residency = Residency::new(4096, 4096, TerrainLayout::WIDE.stride());
    residency.follow_camera(DVec3::ZERO);
    let mut plan = SectionPlan {
        faces: 1,
        categories: [0..1, 1..1, 1..1],
        ..Default::default()
    };
    plan.facing[GeometryCategory::Solid.index()][FACING_REST] = 0..1;
    let entities = [
        Entity::from_raw_u32(1).unwrap(),
        Entity::from_raw_u32(2).unwrap(),
    ];
    for entity in entities {
        let placement = residency.place(entity, &plan).unwrap();
        let mut placed = plan.clone();
        placed.place(placement.faces.start);
        residency.commit(entity, &placement, &placed, [0; 3]);
    }
    let draws = |residency: &Residency| {
        ViewDraws::build(&DrawInputs::new(
            residency.sections.values(),
            None,
            residency.epoch,
            residency.generation,
            None,
        ))
        .commands
        .len()
    };
    assert_eq!(
        draws(&residency),
        entities.len(),
        "fixture faces draw before refresh"
    );
    current.refresh_residency(Some(&previous), false, &mut residency, entities);
    assert_eq!(draws(&residency), entities.len());
    assert_eq!(residency.undrawn_len(), 0);
    assert_eq!(residency.take_queue().len(), entities.len());
    let placement = residency.place(entities[0], &plan).unwrap();
    let mut placed = plan.clone();
    placed.place(placement.faces.start);
    residency.commit(entities[0], &placement, &placed, [0; 3]);
    assert_eq!(draws(&residency), entities.len());
    let mut changed_table = current.clone();
    changed_table.biome_tint_table = ChunkBiomeTintIdentity::new(4, 6);
    changed_table.refresh_residency(Some(&current), false, &mut residency, entities);
    assert_eq!(draws(&residency), 0, "new index assignments hide old faces");
    let mut changed_atlas = current.clone();
    changed_atlas.atlas_generation += 1;
    changed_atlas.refresh_residency(Some(&current), false, &mut residency, entities);
    assert_eq!(draws(&residency), 0, "atlas changes still hide stale faces");
    let mut palette = changed_atlas.clone();
    palette.biome_tints = BufferId::new();
    palette.refresh_residency(Some(&changed_atlas), false, &mut residency, entities);
    assert_eq!(
        draws(&residency),
        0,
        "palette changes cannot revive stale atlas faces"
    );
}

#[test]
fn idle_shader_geometry_does_not_record_work() {
    use bevy::ecs::system::RunSystemOnce;
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let mut world = World::new();
    world.insert_resource(PipelineCache::new(device.clone(), true));
    world.insert_resource(RenderQueue::new(queue));
    let profiler = RuntimeStageProfiler::new(true);
    world.insert_resource(profiler.clone());
    for geometry in [None, Some(ShaderpackGeometry::new(&device, Some(false)))] {
        if let Some(geometry) = geometry {
            world.insert_resource(geometry);
        }
        world.insert_resource(device.clone());
        world.run_system_once(prepare_shaderpack_geometry).unwrap();
        let snapshot = profiler
            .take_snapshot_if_due(std::time::Duration::ZERO)
            .unwrap();
        assert_eq!(
            snapshot.samples[RuntimeStage::ShaderpackGeometry as usize].count,
            0
        );
    }
}

#[test]
fn terrain_is_ready_once_only_sections_without_room_remain() {
    let (device, _) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let mut geometry = ShaderpackGeometry::ready_fixture(&device);
    geometry.supported = true;
    let faces = |faces| SectionPlan {
        faces,
        categories: [0..faces, faces..faces, faces..faces],
        ..Default::default()
    };
    let [near, far, oversized] = [1, 2, 3].map(|index| Entity::from_raw_u32(index).unwrap());
    geometry
        .residency
        .set_budget(geometry.residency.face_bytes());
    geometry.residency.enqueue(near);
    geometry.residency.enqueue(far);
    assert!(!geometry.terrain_ready());

    geometry.residency.take_queue();
    let placement = geometry.residency.place(near, &faces(1)).unwrap();
    geometry
        .residency
        .commit(near, &placement, &faces(1), [0; 3]);
    assert!(geometry.residency.place(far, &faces(1)).is_none());
    geometry.residency.wait(far, [16, 0, 0]);
    assert!(geometry.terrain_ready());

    let mut eviction = Eviction::default();
    assert!(
        geometry
            .residency
            .place_nearest(oversized, &faces(2), None, &mut eviction)
            .is_none()
    );
    geometry.residency.wait(oversized, [0; 3]);
    assert!(!geometry.all_sections_fit());
    assert!(geometry.terrain_ready());
}

/// Releasing the horizon while sections are still queued would pull it back in once they are
/// left out too, which shows as distant terrain blinking.
#[test]
fn the_horizon_is_released_only_once_queued_sections_settle() {
    let (device, _) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let mut geometry = ShaderpackGeometry::ready_fixture(&device);
    let [waiting, queued] = [1, 2].map(|index| Entity::from_raw_u32(index).unwrap());
    let (eye, reach) = (DVec3::splat(8.0), 1040.0);
    geometry.residency.wait(waiting, [320, 0, 0]);
    geometry.settle_horizon(eye, reach, 0.5);
    let held = geometry.budget_horizon().expect("a section is left out");
    assert!((300.0..320.0).contains(&held));

    geometry.residency.remove(waiting);
    geometry.residency.enqueue(queued);
    geometry.settle_horizon(eye, reach, 0.5);
    assert_eq!(geometry.budget_horizon(), Some(held));

    geometry.residency.remove(queued);
    geometry.settle_horizon(eye, reach, 0.5);
    let released = geometry.budget_horizon().expect("released gradually");
    assert!(released > held && released < held + 16.0);
    geometry.settle_horizon(eye, reach, 3600.0);
    assert_eq!(geometry.budget_horizon(), None, "every section fits");
}

/// Sections along x at `blocks`, as entities numbered from `first`.
fn sections_at(first: u32, blocks: &[i32]) -> Vec<(Entity, [i32; 3])> {
    blocks
        .iter()
        .zip(first..)
        .map(|(x, index)| (Entity::from_raw_u32(index).unwrap(), [*x, 0, 0]))
        .collect()
}

/// Geometry without a device adapter whose budget holds `faces` one-face sections.
fn budgeted_geometry(faces: u64) -> ShaderpackGeometry {
    let (device, _) = wgpu::Device::noop(&Default::default());
    let mut geometry = ShaderpackGeometry::ready_fixture(&RenderDevice::from(device));
    geometry.supported = true;
    let budget = faces * geometry.residency.face_bytes();
    geometry.residency.set_budget(budget);
    geometry
}

/// One frame at `eye` that places at most `budget` of the requested `sections`, one face each.
fn expand(
    geometry: &mut ShaderpackGeometry,
    sections: &[(Entity, [i32; 3])],
    eye: DVec3,
    budget: usize,
) {
    let plan = SectionPlan {
        faces: 1,
        categories: [0..1, 1..1, 1..1],
        ..Default::default()
    };
    let mut requests = geometry.residency.take_requests(Some(eye), |entity| {
        let (_, origin) = sections.iter().find(|(known, _)| *known == entity)?;
        Some(*origin)
    });
    let mut eviction = Eviction::default();
    let mut placed = 0;
    while let Some(Reverse(request)) = requests.pop() {
        if placed == budget {
            requests.push(Reverse(request));
            geometry.residency.defer(requests);
            break;
        }
        let near = Some((eye, request.distance()));
        let placement =
            geometry
                .residency
                .place_nearest(request.entity, &plan, near, &mut eviction);
        let Some(placement) = placement else {
            requests.push(Reverse(request));
            geometry.residency.refuse(requests);
            break;
        };
        geometry
            .residency
            .commit(request.entity, &placement, &plan, request.origin);
        placed += 1;
    }
    geometry.settle_horizon(eye, 1040.0, 1.0 / 60.0);
}

/// Expanding the sections around a teleport's destination takes several frames. Those parked
/// there earlier were refused room at the old place, so they must not pull the horizon in.
#[test]
fn a_teleport_into_parked_terrain_leaves_no_near_horizon_while_it_expands() {
    let mut geometry = budgeted_geometry(4);
    let sections = sections_at(1, &[0, 16, 32, 48, 1008, 1024, 1040]);
    let parked = &sections[4..];
    let (here, there) = (DVec3::splat(8.0), DVec3::new(1016.0, 8.0, 8.0));
    for (entity, _) in &sections {
        geometry.residency.enqueue(*entity);
    }
    geometry.follow_eye(Some(here), false);
    expand(&mut geometry, &sections, here, usize::MAX);
    assert_eq!(geometry.residency.waiting_len(), parked.len());
    assert!(geometry.budget_horizon().is_some());

    for placed in 1..=parked.len() {
        geometry.follow_eye(Some(there), false);
        expand(&mut geometry, &sections, there, 1);
        assert!(geometry.residency.drawable(parked[placed - 1].0));
        // Only the terrain left behind gives up its room.
        assert!(
            geometry
                .budget_horizon()
                .is_none_or(|horizon| horizon > 900.0),
            "frame {placed}: {:?}",
            geometry.budget_horizon()
        );
    }
    assert!(geometry.terrain_ready());
}

/// Recovery waits for readiness, so a retry that outlasts its frame must not read as settled.
#[test]
fn a_deferred_retry_is_ready_only_once_its_sections_are_placed_or_refused() {
    let mut geometry = budgeted_geometry(2);
    let sections = sections_at(1, &[0, 16, 32, 48, 64]);
    let eye = DVec3::splat(8.0);
    for (entity, _) in &sections {
        geometry.residency.enqueue(*entity);
    }
    geometry.follow_eye(Some(eye), false);
    expand(&mut geometry, &sections, eye, usize::MAX);
    assert_eq!(geometry.residency.waiting_len(), 3);
    assert!(geometry.terrain_ready(), "parked sections are not awaited");

    geometry.residency.remove(sections[0].0);
    geometry.residency.remove(sections[1].0);
    geometry.follow_eye(Some(eye), true);
    assert!(!geometry.terrain_ready(), "a retry is due");
    for waiting in [2, 1] {
        expand(&mut geometry, &sections, eye, 1);
        assert_eq!(geometry.residency.waiting_len(), waiting);
        assert!(!geometry.terrain_ready(), "{waiting} sections left to try");
    }
    expand(&mut geometry, &sections, eye, 1);
    assert_eq!(geometry.residency.waiting_len(), 1);
    assert!(geometry.terrain_ready(), "the last one was refused");
}

/// A dimension or session change retires all terrain at once, often around the same position.
#[test]
fn replacing_the_world_in_place_drops_the_old_horizon() {
    let mut geometry = budgeted_geometry(2);
    let old = sections_at(1, &[0, 16, 32]);
    let new = sections_at(10, &[0, 16]);
    let eye = DVec3::splat(8.0);
    for (entity, _) in &old {
        geometry.residency.enqueue(*entity);
    }
    geometry.follow_eye(Some(eye), false);
    expand(&mut geometry, &old, eye, usize::MAX);
    let held = geometry.budget_horizon();
    assert!(held.is_some_and(|horizon| horizon < 32.0));

    geometry.residency.remove(old[2].0);
    geometry.follow_eye(Some(eye), true);
    assert_eq!(geometry.budget_horizon(), held, "the world is still there");

    geometry.residency.remove(old[0].0);
    geometry.residency.remove(old[1].0);
    for (entity, _) in &new {
        geometry.residency.enqueue(*entity);
    }
    geometry.follow_eye(Some(eye), true);
    assert_eq!(geometry.budget_horizon(), None);
    assert_eq!(geometry.retry_eye, Some(eye));
    expand(&mut geometry, &new, eye, usize::MAX);
    assert_eq!(geometry.budget_horizon(), None, "the new world fits");
}

#[test]
fn expansion_budget_uses_headroom_but_defers_after_time_or_face_limits() {
    use std::time::Duration;
    assert!(admits_expansion(0, Duration::MAX));
    let time = render_api::PublicationServiceConfig::DEFAULT.maximum_frame_preparation_time;
    assert!(admits_expansion(32_768, time / 2));
    assert!(!admits_expansion(1, time));
    assert!(!admits_expansion(FRAME_EXPANSION_FACES, Duration::ZERO));
}

#[test]
fn shadowless_caves_neither_consume_the_budget_nor_shorten_the_horizon() {
    use super::super::shadow_cull::ShadowBounds;
    let mut geometry = budgeted_geometry(2);
    let sections = sections_at(1, &[0, 64, 80]);
    let (cave, origin) = sections[1];
    let eye = DVec3::splat(8.0);
    let all = || sections.iter().map(|s| s.0);
    geometry.residency.enqueue_all(all());
    geometry
        .residency
        .update_caves(ShadowBounds::NONE, all(), std::iter::empty(), |id| {
            (id == cave).then_some(origin)
        });
    expand(&mut geometry, &sections, eye, usize::MAX);
    assert!(geometry.terrain_ready());
    assert!(!geometry.residency.drawable(cave));
    assert!(geometry.residency.drawable(sections[2].0));
    assert_eq!(geometry.budget_horizon(), None);
    geometry
        .residency
        .update_caves(ShadowBounds::NONE, all(), [cave].into_iter(), |_| None);
    expand(&mut geometry, &sections, eye, 1);
    assert!(geometry.residency.drawable(cave));
    assert!(!geometry.residency.drawable(sections[2].0));
    assert!(geometry.budget_horizon().is_some());
}

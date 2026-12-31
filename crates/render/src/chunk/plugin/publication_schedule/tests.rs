use super::*;
use bevy::render::Render;

#[derive(Resource, Default)]
struct FramePublication {
    generation: u32,
    stages: Vec<&'static str>,
    water_ranges: Vec<std::ops::Range<u32>>,
    queued: Vec<std::ops::Range<u32>>,
    queued_generation: u32,
    drawn_frames: u32,
}

#[derive(Component)]
struct PublishedAllocation(u32);

fn attributes(mut frame: ResMut<FramePublication>) {
    frame.stages.clear();
    frame.stages.push("attributes");
}

fn geometry(mut commands: Commands, mut frame: ResMut<FramePublication>) {
    assert_eq!(frame.stages, ["attributes"]);
    frame.generation += 1;
    frame.stages.push("geometry");
    commands.spawn(PublishedAllocation(frame.generation));
}

fn liquids(allocations: Query<&PublishedAllocation>, mut frame: ResMut<FramePublication>) {
    assert_eq!(frame.stages, ["attributes", "geometry"]);
    assert!(
        allocations
            .iter()
            .any(|allocation| allocation.0 == frame.generation)
    );
    // Successive snapshots deliberately have different partitions. Queuing the
    // old ranges before this publication would address another chunk's faces.
    let split = frame.generation;
    frame.water_ranges = vec![0..split, split..split + 3];
    frame.stages.push("liquids");
}

fn models(mut frame: ResMut<FramePublication>) {
    assert_eq!(frame.stages, ["attributes", "geometry", "liquids"]);
    frame.stages.push("models");
}

fn queue(mut frame: ResMut<FramePublication>) {
    assert_eq!(
        frame.stages,
        ["attributes", "geometry", "liquids", "models"]
    );
    frame.queued = frame.water_ranges.clone();
    frame.queued_generation = frame.generation;
}

fn draw(mut frame: ResMut<FramePublication>) {
    assert_eq!(frame.queued_generation, frame.generation);
    assert_eq!(frame.queued, frame.water_ranges);
    frame.drawn_frames += 1;
}

#[test]
fn chunk_publication_and_deferred_allocations_are_stable_from_queue_through_draw() {
    let mut schedule = Render::base_schedule();
    configure_chunk_publication(&mut schedule);
    schedule.add_systems((
        attributes.in_set(ChunkPublicationStage::Attributes),
        geometry.in_set(ChunkPublicationStage::Geometry),
        liquids.in_set(ChunkPublicationStage::LiquidSort),
        models.in_set(ChunkPublicationStage::ModelSort),
        queue.in_set(RenderSystems::Queue),
        draw.in_set(RenderSystems::Render),
    ));
    let mut world = World::new();
    world.init_resource::<FramePublication>();
    for _ in 0..4 {
        schedule.run(&mut world);
    }
    assert_eq!(world.resource::<FramePublication>().drawn_frames, 4);
}

/// Terrain publication opens in the prepare section, so none of it is charged to setup.
#[test]
fn chunk_publication_belongs_to_the_prepare_section() {
    use bevy::ecs::schedule::SingleThreadedExecutor;
    use render_scene::{RenderSections, RuntimeStage, RuntimeStageProfiler};
    #[derive(Resource, Default)]
    struct Open(Option<RuntimeStage>);
    let mut app = App::new();
    app.add_schedule(Render::base_schedule())
        .insert_resource(RuntimeStageProfiler::for_gameplay(true, None))
        .init_resource::<Open>();
    // Added first, so a single thread runs the probe before any system it is not ordered after.
    app.edit_schedule(Render, |schedule| {
        schedule.set_executor(SingleThreadedExecutor::new());
        configure_chunk_publication(schedule);
    })
    .add_systems(
        Render,
        (|sections: Res<RenderSections>, mut open: ResMut<Open>| open.0 = sections.open())
            .in_set(ChunkPublicationStage::CoverageBegin),
    );
    crate::runtime_profile_trace::install_surface_trace(app.main_mut());
    app.world_mut().run_schedule(Render);
    assert_eq!(
        app.world().resource::<Open>().0,
        Some(RuntimeStage::RenderPrepare)
    );
}

#[test]
fn replay_keeps_allocations_and_runs_camera_sorting() {
    use bevy::render::pipelined_rendering::FastRenderFrame;
    let mut schedule = Render::base_schedule();
    configure_chunk_publication(&mut schedule);
    schedule.add_systems((
        attributes.in_set(ChunkPublicationStage::Attributes),
        geometry.in_set(ChunkPublicationStage::Geometry),
        (|mut frame: ResMut<FramePublication>| frame.drawn_frames += 1)
            .in_set(ChunkPublicationStage::LiquidSort),
    ));
    let mut world = World::new();
    world.init_resource::<FramePublication>();
    world.insert_resource(FastRenderFrame(true));
    schedule.run(&mut world);
    world.insert_resource(crate::fast_replay::tests::patch());
    schedule.run(&mut world);
    assert_eq!(world.resource::<FramePublication>().generation, 1);
    world.insert_resource(FastRenderFrame(false));
    schedule.run(&mut world);
    let frame = world.resource::<FramePublication>();
    assert_eq!((frame.generation, frame.drawn_frames), (2, 3));
}

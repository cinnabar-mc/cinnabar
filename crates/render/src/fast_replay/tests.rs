use super::*;

pub(crate) fn patch() -> FastReplayPatch {
    FastReplayPatch {
        camera_translation: Vec3::new(120000., 64., -110000.),
        camera_rotation: Quat::from_rotation_y(0.7),
        camera_remainder: Vec3::new(0.002, 0., -0.003),
        partial_tick: 0.5,
        frame_nanos: 10,
    }
}

#[test]
fn unrecorded_passes_and_unsupported_targets_preserve_the_graph() {
    use wgpu::Backend::*;
    for backend in [Vulkan, Dx12] {
        assert!(eligible(backend, 1, false, true, false));
        assert!(!eligible(backend, 1, true, true, false));
        assert!(!eligible(backend, 2, false, true, false));
        assert!(!eligible(backend, 1, false, false, false));
        assert!(!eligible(backend, 1, false, true, true));
    }
    for backend in [Noop, Metal, BrowserWebGpu, Gl] {
        assert!(!eligible(backend, 1, false, true, false));
    }
}

#[test]
fn steady_replay_preserves_the_configured_surface_until_a_real_resize() {
    use bevy::ecs::system::RunSystemOnce;
    use bevy::render::view::window::{ExtractedWindow, need_surface_configuration};
    let mut world = World::new();
    crate::swap_chain::tests::surface::open_window(
        &mut world,
        Entity::PLACEHOLDER,
        [32, 32],
        || {},
    );
    world.insert_resource(FastRenderFrame(true));
    world.insert_resource(patch());
    let mut schedule = Schedule::default();
    schedule
        .add_systems((|| -> () { panic!("steady replay ran surface policy") }).run_if(full_frame));
    for _ in 0..3 {
        schedule.run(&mut world);
        assert!(!world.run_system_once(need_surface_configuration).unwrap());
    }
    world.insert_resource(FastRenderFrame(false));
    world
        .query::<&mut ExtractedWindow>()
        .single_mut(&mut world)
        .unwrap()
        .size_changed = true;
    assert!(world.run_system_once(need_surface_configuration).unwrap());
}

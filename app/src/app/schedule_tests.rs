use crate::runtime::network::session::NetworkConfig;
use bevy::ecs::schedule::{ScheduleLabel, Schedules};
use simulation_clock::identity::SessionGeneration;

use super::*;

mod timing;

/// The client's own frame registrations, as `run` makes them.
fn production_frame_app() -> App {
    let mut app = frame_app_without_late_ends();
    session::configure_finish_system(&mut app);
    app
}

/// The frame before the systems that end a session after its network drain are added.
fn frame_app_without_late_ends() -> App {
    let mut app = App::new();
    configure_client_frame_schedule(&mut app);
    app.add_plugins(FlyCameraPlugin::default());
    configure_client_production_frame_systems(&mut app);
    configure_client_runtime_frame_systems(&mut app);
    app
}

/// The session resources `system` could write.
fn session_writes<M>(
    world: &mut bevy::prelude::World,
    system: impl bevy::prelude::IntoSystem<(), (), M>,
) -> Vec<bevy::ecs::component::ComponentId> {
    use bevy::{
        ecs::system::SystemAccess,
        prelude::{IntoSystem, System},
    };
    let mut system = IntoSystem::into_system(system);
    let SystemAccess::Shared(access) = system.initialize(world) else {
        panic!("a system that ends a session borrows it");
    };
    let mut writes = session_scope::registered_component_ids(world);
    writes.retain(|id| access.combined_access().has_write(*id));
    writes
}

/// The restart is deferred, so it would erase what an ending system wrote for the next session.
/// The browser's ending systems share `SessionWorld` and add only its transport and app exit.
#[test]
fn no_system_that_ends_a_session_writes_a_session_resource() {
    use crate::{
        block_entities::BlockEntityRuntime, environment::ClientPartEnvironment,
        game_session::SessionWorld, particles::ParticleInbox,
    };
    use bevy::prelude::ResMut;
    use client_presentation::{
        aim_assist::ServerAimAssist, camera::ServerCameraView,
        server_camera::ServerCameraInstructions,
    };

    fn writes_the_camera(_: SessionWorld, _: ResMut<ServerCameraView>) {}

    let mut app = production_frame_app();
    crate::particles::configure_particles(&mut app);
    app.insert_session_resource(BlockEntityRuntime::new());
    let others = session_scope::registered_component_ids(app.world()).len();
    app.insert_resource(MenuRuntime::new(false, 2, "Player".to_owned()));
    crate::server_experiences::configure(&mut app);
    let world = app.world_mut();
    let registered = session_scope::registered_component_ids(world);
    assert_eq!(registered.len(), others + 2, "experiences install theirs");
    for id in [
        world.component_id::<BlockEntityRuntime>(),
        world.component_id::<ClientPartEnvironment>(),
        world.component_id::<ParticleInbox>(),
        world.component_id::<ServerAimAssist>(),
        world.component_id::<ServerCameraInstructions>(),
        world.component_id::<ServerCameraView>(),
    ] {
        assert!(registered.contains(&id.expect("the frame installs it")));
    }

    assert!(session_writes(world, drive_session).is_empty());
    assert!(session_writes(world, follow_server_transfer).is_empty());
    assert!(session_writes(world, recover_session_failure).is_empty());
    let camera = world.component_id::<ServerCameraView>().unwrap();
    assert_eq!(session_writes(world, writes_the_camera), [camera]);
}

/// A late end can wait for the frame's last flush; a sync point for it would cost every frame.
#[test]
fn late_session_ends_add_no_sync_point() {
    use bevy::ecs::schedule::ApplyDeferred;
    let sync_points = |late_ends: bool| {
        let mut app = frame_app_without_late_ends();
        crate::particles::configure_particles(&mut app);
        app.add_plugins(crate::shader_pack_inputs::ShaderPackInputsPlugin);
        if late_ends {
            session::configure_finish_system(&mut app);
        }
        app.world_mut().schedule_scope(Update, |world, schedule| {
            schedule.initialize(world).unwrap();
            schedule
                .systems()
                .unwrap()
                .filter(|(_, system)| {
                    system.system_type() == std::any::TypeId::of::<ApplyDeferred>()
                })
                .count()
        })
    };
    let without = sync_points(false);
    assert!(without > 0, "earlier systems defer");
    assert_eq!(sync_points(true), without);
}

#[test]
fn network_config_call_sites_share_the_process_blob_cache() {
    let owner = ClientBlobCacheOwner::default();
    let registry_base = client_packs::test_support::registry_base();
    let first = NetworkConfig {
        registry_base: registry_base.clone(),
        session_generation: SessionGeneration::new(7),
        socket_dir: std::path::PathBuf::from("first-core.sock"),
        display_name: "cache-owner".to_owned(),
        client_random_id: protocol::ClientRandomId::new(-7).unwrap(),
        client_blob_cache: owner.cache(),
        player_skin: client_shell::player_skin::LocalPlayerSkin::generated_default("cache-owner"),
        login_settings: protocol::LoginSettings::default(),
        actor_artwork: None,
        ui_catalog: None,
        globals: None,
        entity_context: Default::default(),
        log_dir: std::path::PathBuf::from("logs"),
        record_session: false,
    };
    let hash = first
        .client_blob_cache
        .as_ref()
        .unwrap()
        .insert(b"verified-across-session")
        .expect("seed verified blob before replacement");
    let replacement = NetworkConfig {
        registry_base,
        session_generation: SessionGeneration::new(8),
        socket_dir: std::path::PathBuf::from("replacement-core.sock"),
        display_name: "cache-owner".to_owned(),
        client_random_id: protocol::ClientRandomId::new(-7).unwrap(),
        client_blob_cache: owner.cache(),
        player_skin: client_shell::player_skin::LocalPlayerSkin::generated_default("cache-owner"),
        login_settings: protocol::LoginSettings::default(),
        actor_artwork: None,
        ui_catalog: None,
        globals: None,
        entity_context: Default::default(),
        log_dir: std::path::PathBuf::from("logs"),
        record_session: false,
    };

    assert!(replacement.client_blob_cache.unwrap().contains(hash));
}

#[test]
fn production_update_schedule_initializes_without_dependency_cycles() {
    let mut app = production_frame_app();
    crate::runtime::frame_profile::install(&mut app, Default::default());

    let mut schedules = app
        .world_mut()
        .remove_resource::<Schedules>()
        .expect("Schedules resource");
    let result = schedules
        .get_mut(Update)
        .expect("production Update schedule")
        .initialize(app.world_mut());
    app.world_mut().insert_resource(schedules);

    assert!(
        result.is_ok(),
        "production Update schedule: {:?}",
        result.err()
    );
}

/// Systems, including auto-inserted sync points, and run conditions the client's own frame
/// registrations dispatch every `Update` and `PostUpdate`. Each one costs executor and parameter
/// work on every frame even when it finds nothing to do, so growth must be deliberate: change
/// these with the registrations, and prefer one set condition over a condition per system.
/// `sync_graphics_mode`, which hands the Fancy Graphics setting to pack compiles before network
/// ingress can start one, and `sync_render_resolution`, which updates the live world-resolution
/// default on window resizes, are among the `Update` systems. So is `apply_aim_policy`, which must
/// settle the server's aim assistance before the frame's ticks read the last drawn ray.
/// One world-ingress check replaces four registry checks. Unordered input, hidden menus,
/// two audio paths and the two late session handlers each have a wake condition.
/// One activity sample and one shared condition cover tick-driven presentation.
const FRAME_DISPATCH_BUDGET: [(&str, usize, usize); 2] =
    [("Update", 153, 15), ("PostUpdate", 1, 0)];

#[test]
fn client_frame_dispatch_stays_within_its_budget() {
    let mut app = production_frame_app();
    let mut schedules = app
        .world_mut()
        .remove_resource::<Schedules>()
        .expect("Schedules resource");
    let mut dispatched = Vec::new();
    for (name, label) in [
        ("Update", Update.intern()),
        ("PostUpdate", bevy::prelude::PostUpdate.intern()),
    ] {
        let Some(schedule) = schedules.get_mut(label) else {
            dispatched.push((name, 0, 0));
            continue;
        };
        let graph = schedule.graph();
        let conditions = graph
            .systems
            .iter()
            .map(|(_, _, conditions)| conditions.len())
            .chain(
                graph
                    .system_sets
                    .iter()
                    .map(|(_, _, conditions)| conditions.len()),
            )
            .sum::<usize>();
        schedule
            .initialize(app.world_mut())
            .unwrap_or_else(|error| panic!("{name} builds: {error:?}"));
        dispatched.push((name, schedule.systems_len(), conditions));
    }
    app.world_mut().insert_resource(schedules);
    assert_eq!(
        dispatched, FRAME_DISPATCH_BUDGET,
        "(schedule, systems, run conditions) dispatched per frame"
    );
}

/// Every host shares the world wiring, so each one follows the vehicle with the rider's view.
#[test]
fn shared_world_wiring_installs_vehicle_look_following() {
    let mut app = App::new();
    crate::game_frame::configure_world(&mut app);
    assert!(
        app.world()
            .contains_resource::<client_presentation::camera::VehicleLookFollow>()
    );
}

/// Every host shares the world wiring, so native and browser clients both show marker layers.
#[test]
fn shared_world_wiring_publishes_terrain_marker_layers() {
    let mut app = App::new();
    crate::game_frame::configure_world(&mut app);
    assert!(
        app.world()
            .contains_resource::<render_scene::TerrainMarkerLayers>()
    );
}

/// Every host shares the world wiring, so native and browser clients both predict finished breaks,
/// after this frame's build actions.
#[test]
fn shared_world_wiring_predicts_held_breaks() {
    use bevy::prelude::{IntoScheduleConfigs, IntoSystem, System};
    let mut app = App::new();
    configure_client_frame_schedule(&mut app);
    crate::game_frame::configure_world(&mut app);
    app.add_systems(
        Update,
        crate::block_use::produce_block_use.before(client_state::ClientFrameSet::Physics),
    );
    let mut schedules = app.world_mut().remove_resource::<Schedules>().unwrap();
    let schedule = schedules.get_mut(Update).unwrap();
    schedule.initialize(app.world_mut()).unwrap();
    let order: Vec<_> = schedule
        .systems()
        .unwrap()
        .map(|(_, system)| system.system_type())
        .collect();
    let position = |system: std::any::TypeId| order.iter().position(|other| *other == system);
    let breaks = IntoSystem::into_system(crate::melee::held_break::predict_held_break);
    let uses = IntoSystem::into_system(crate::block_use::produce_block_use);
    let physics = IntoSystem::into_system(crate::movement::advance_local_physics);
    let breaks = position(breaks.system_type()).expect("the shared wiring predicts breaks");
    assert!(position(uses.system_type()).unwrap() < breaks);
    assert!(breaks < position(physics.system_type()).unwrap());
}

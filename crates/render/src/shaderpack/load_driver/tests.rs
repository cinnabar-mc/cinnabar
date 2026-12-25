use super::*;
use bevy::ecs::system::RunSystemOnce;

const PACK: &str = "Dusk.zip";

fn running() -> (World, mpsc::Sender<LoadResult>) {
    let mut world = World::new();
    world.insert_resource(ShaderPackRequest {
        pack: Some(PACK.into()),
        ..default()
    });
    world.init_resource::<ShaderPackFrameInputs>();
    world.init_resource::<ShaderPackSettledRevision>();
    world.init_resource::<ShaderPackWarnings>();
    world.init_resource::<ShaderPackFarTerrain>();
    world.init_resource::<LoadedShaderPack>();
    world.insert_resource(ShaderPackStatus::Loading(PACK.into()));
    let mut progress = ShaderPackLoadProgress::default();
    let worker = progress.start();
    world.insert_resource(progress);
    let (send, receive) = mpsc::channel();
    world.insert_resource(Loader {
        key: Some(PackKey {
            path: PACK.into(),
            options: None,
            revision: 0,
        }),
        dimension: Some(0),
        foreground: true,
        job: Some(LoadJob {
            receive: Mutex::new(receive),
            progress: worker,
        }),
        ..default()
    });
    (world, send)
}

fn install_fixture_gpu(world: &mut World) -> PackGpu {
    let mut fixture = super::super::plugin::native_tests::ready_world();
    let pack = fixture
        .remove_resource::<LoadedShaderPack>()
        .unwrap()
        .0
        .unwrap();
    world.insert_resource(fixture.remove_resource::<RenderDevice>().unwrap());
    world.insert_resource(fixture.remove_resource::<RenderQueue>().unwrap());
    world.insert_resource(fixture.remove_resource::<RenderAdapter>().unwrap());
    drop(fixture);
    Arc::try_unwrap(pack).ok().unwrap()
}

fn drive(world: &mut World) {
    world.run_system_once(drive_loader).unwrap();
}

fn switch_dimension(world: &mut World, dimension: i32) {
    world.resource_mut::<ShaderPackFrameInputs>().dimension = dimension;
    drive(world);
}

fn failure(world: &World) -> Option<(PathBuf, String)> {
    match world.resource::<ShaderPackStatus>() {
        ShaderPackStatus::Failed { pack, reason } => Some((pack.clone(), reason.clone())),
        _ => None,
    }
}

fn shown(world: &World) -> &Arc<PackGpu> {
    world.resource::<LoadedShaderPack>().0.as_ref().unwrap()
}

fn complete_overworld(world: &mut World, send: mpsc::Sender<LoadResult>, dimensions: [bool; 3]) {
    let mut gpu = install_fixture_gpu(world);
    gpu.warnings = "overworld warning".into();
    assert!(send.send(Ok(BuiltPack { gpu, dimensions })).is_ok());
    drive(world);
}

fn replace_job_receiver(world: &mut World) -> mpsc::Sender<LoadResult> {
    let (send, receive) = mpsc::channel();
    world.resource_mut::<Loader>().job.as_mut().unwrap().receive = Mutex::new(receive);
    send
}

#[test]
fn a_worker_that_exits_without_a_result_fails_its_load() {
    let (mut world, send) = running();
    drop(send);
    drive(&mut world);
    assert_eq!(
        failure(&world),
        Some((PACK.into(), "the load worker stopped".to_owned()))
    );
}

#[test]
fn off_cancels_a_running_load_without_waiting_for_its_worker() {
    let (mut world, _send) = running();
    let worker = world
        .resource::<Loader>()
        .job
        .as_ref()
        .unwrap()
        .progress
        .clone();
    world.resource_mut::<ShaderPackRequest>().pack = None;
    drive(&mut world);
    assert!(worker.is_cancelled());
    assert!(!world.resource::<Loader>().has_request());
    assert!(!world.resource::<ShaderPackLoadProgress>().is_loading());
    assert_eq!(
        *world.resource::<ShaderPackStatus>(),
        ShaderPackStatus::Idle
    );
}

#[test]
fn a_running_superseded_worker_does_not_hold_up_the_next_pack() {
    let (mut world, _running) = running();
    install_fixture_gpu(&mut world);
    world.resource_mut::<ShaderPackRequest>().pack = Some("Lumen.zip".into());
    drive(&mut world);
    let loader = world.resource::<Loader>();
    assert!(loader.job.is_some(), "the next load starts at once");
    assert_eq!(
        loader.key.as_ref().unwrap().path,
        PathBuf::from("Lumen.zip")
    );
    test_time::eventually("the next pack's load settles", || {
        drive(&mut world);
        failure(&world).is_some()
    });
    let (pack, reason) = failure(&world).unwrap();
    assert_eq!(pack, PathBuf::from("Lumen.zip"));
    assert!(!reason.is_empty());
    assert!(world.resource::<Loader>().job.is_none());
}

#[test]
fn shader_dimension_aliases_share_the_loaded_gpu_pack() {
    let (mut world, send) = running();
    complete_overworld(&mut world, send, [true, false, true]);
    let overworld = shown(&world).clone();
    world.clear_trackers();
    switch_dimension(&mut world, 2);

    assert!(Arc::ptr_eq(shown(&world), &overworld));
    assert!(world.resource::<Loader>().job.is_none());
    assert!(!world.resource_ref::<LoadedShaderPack>().is_changed());
    assert!(!world.resource_ref::<ShaderPackLoadProgress>().is_changed());
}

#[test]
fn returning_to_a_loaded_shader_dimension_reuses_its_gpu_pack() {
    let (mut world, send) = running();
    complete_overworld(&mut world, send, [true, false, false]);
    let overworld = shown(&world).clone();
    let revision = world.resource::<ShaderPackLoadProgress>().revision();

    switch_dimension(&mut world, 1);
    let worker = world
        .resource::<Loader>()
        .job
        .as_ref()
        .unwrap()
        .progress
        .clone();
    assert!(Arc::ptr_eq(shown(&world), &overworld));
    assert!(!world.resource::<ShaderPackLoadProgress>().is_loading());
    switch_dimension(&mut world, 0);
    assert!(worker.is_cancelled());
    assert!(world.resource::<Loader>().job.is_none());
    assert!(Arc::ptr_eq(shown(&world), &overworld));
    assert_eq!(
        world.resource::<ShaderPackLoadProgress>().revision(),
        revision
    );

    switch_dimension(&mut world, 1);
    let nether = replace_job_receiver(&mut world);
    let mut gpu = install_fixture_gpu(&mut World::new());
    gpu.warnings = "nether warning".into();
    gpu.far_terrain = true;
    assert!(
        nether
            .send(Ok(BuiltPack {
                gpu,
                dimensions: [false, true, false]
            }))
            .is_ok()
    );
    drive(&mut world);
    assert_eq!(world.resource::<ShaderPackWarnings>().0, "nether warning");
    let nether = shown(&world).clone();
    assert!(!Arc::ptr_eq(&nether, &overworld));

    for (dimension, expected) in [(0, &overworld), (1, &nether)] {
        switch_dimension(&mut world, dimension);
        assert!(world.resource::<Loader>().job.is_none());
        assert!(Arc::ptr_eq(shown(&world), expected));
        assert_eq!(world.resource::<ShaderPackWarnings>().0, expected.warnings);
        assert_eq!(
            world.resource::<ShaderPackFarTerrain>().0,
            expected.far_terrain
        );
        assert_eq!(
            world.resource::<ShaderPackLoadProgress>().revision(),
            revision
        );
        assert!(!world.resource::<ShaderPackLoadProgress>().is_loading());
    }
}

#[test]
fn shader_dimension_failures_restore_vanilla_and_can_recover_in_another_dimension() {
    let (mut world, send) = running();
    complete_overworld(&mut world, send, [true, false, false]);
    let overworld = shown(&world).clone();
    let revision = world.resource::<ShaderPackLoadProgress>().revision();

    switch_dimension(&mut world, 1);
    assert!(
        replace_job_receiver(&mut world)
            .send(Err("bad Nether program".into()))
            .is_ok()
    );
    drive(&mut world);
    assert_eq!(
        failure(&world),
        Some((PACK.into(), "bad Nether program".into()))
    );
    assert!(world.resource::<LoadedShaderPack>().0.is_none());
    assert!(world.resource::<ShaderPackWarnings>().0.is_empty());

    switch_dimension(&mut world, 0);
    assert!(Arc::ptr_eq(shown(&world), &overworld));
    assert!(world.resource::<ShaderPackStatus>().is_ready());
    switch_dimension(&mut world, 1);
    assert_eq!(
        failure(&world),
        Some((PACK.into(), "bad Nether program".into()))
    );
    assert!(world.resource::<Loader>().job.is_none());
    assert_eq!(
        world.resource::<ShaderPackLoadProgress>().revision(),
        revision
    );
}

#[test]
fn shader_dimension_cache_expires_with_pack_options_revision_or_off() {
    let updates: [fn(&mut ShaderPackRequest); 4] = [
        |request| request.pack = Some("Lumen.zip".into()),
        |request| request.options = Some("Dusk.txt".into()),
        |request| request.revision += 1,
        |request| request.pack = None,
    ];
    for update in updates {
        let (mut world, send) = running();
        complete_overworld(&mut world, send, [true, false, true]);
        let revision = world.resource::<ShaderPackLoadProgress>().revision();
        switch_dimension(&mut world, 1);
        let worker = world
            .resource::<Loader>()
            .job
            .as_ref()
            .unwrap()
            .progress
            .clone();

        update(&mut world.resource_mut::<ShaderPackRequest>());
        switch_dimension(&mut world, 2);
        let loader = world.resource::<Loader>();
        assert!(worker.is_cancelled());
        assert!(loader.cache.iter().all(Option::is_none));
        let progress = world.resource::<ShaderPackLoadProgress>();
        if loader.has_request() {
            assert!(loader.job.is_some());
            assert!(progress.is_loading());
            assert_eq!(progress.revision(), revision + 1);
        } else {
            assert!(loader.job.is_none());
            assert!(world.resource::<LoadedShaderPack>().0.is_none());
            assert_eq!(
                *world.resource::<ShaderPackStatus>(),
                ShaderPackStatus::Idle
            );
            assert!(!progress.is_loading());
        }
    }
}

#[test]
fn shader_dimension_aliases_cannot_restore_a_rejected_gpu_pack() {
    use super::super::load_failures::{ViewFailures, receive_view_failures};

    let (mut world, send) = running();
    complete_overworld(&mut world, send, [true, false, true]);
    world.init_resource::<ViewFailures>();
    world
        .resource::<ViewFailures>()
        .record(shown(&world).clone(), "bad view".into());
    world.run_system_once(receive_view_failures).unwrap();
    switch_dimension(&mut world, 2);
    assert!(world.resource::<LoadedShaderPack>().0.is_none());
    assert!(world.resource::<Loader>().job.is_some());
}

/// A finished load says whether its pack opted in, replacing what the pack before it said.
#[test]
fn a_finished_load_publishes_its_far_terrain_opt_in() {
    let opt_in = format!("{}=true", shaderpack::FAR_TERRAIN_PROPERTY);
    for (properties, opted_in) in [(opt_in.as_str(), true), ("", false)] {
        let pack = {
            let mut built = super::super::plugin::native_tests::ready_world_with(properties);
            built.remove_resource::<LoadedShaderPack>().unwrap().0
        };
        let gpu = pack.and_then(Arc::into_inner).expect("the only owner");
        let (mut world, send) = running();
        world.insert_resource(ShaderPackFarTerrain(!opted_in));
        let dimensions = [true, false, false];
        assert!(send.send(Ok(BuiltPack { gpu, dimensions })).is_ok());
        drive(&mut world);
        assert!(world.resource::<ShaderPackStatus>().is_ready());
        assert_eq!(
            *world.resource::<ShaderPackFarTerrain>(),
            ShaderPackFarTerrain(opted_in)
        );
    }
}

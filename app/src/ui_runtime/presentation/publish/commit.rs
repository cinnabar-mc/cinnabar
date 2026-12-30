//! Pure UI rasterization, layout and publication after input enqueue.
use super::*;
use bevy::prelude::{DetectChanges, DetectChangesMut};
use render_model::{UiRebuildCause, UiRebuildCauses};
use std::sync::Arc;

/// Publishes the UI captured during preparation, repeating the last frame when nothing it was
/// built from changed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn publish_ui_runtime(
    player_runtime: Res<client_state::PlayerRuntime>,
    mut runtime: ResMut<UiRuntimeResource>,
    mut prepared: ResMut<PreparedUiPublication>,
    mut presentation: ResMut<UiPresentationResource>,
    mut scene: ResMut<render_scene::UiRenderSceneResource>,
    stats: Res<render_scene::UiRenderStatsResource>,
    hand_rig: Res<render_scene::HandRigScene>,
    nametag_scene: Option<ResMut<render_scene::NametagSceneResource>>,
    mut hand: crate::presentation::viewmodel::ViewmodelPublish,
    profiler: Option<Res<render_scene::RuntimeStageProfiler>>,
    mut item_glint: Option<ResMut<render_scene::UiItemGlintTexture>>,
    mut inputs_changed: Local<InputsChanged>,
) {
    // The frame's revisioned inputs: change ticks of every resource a build reads. This system's
    // own writes never count, and changes accumulate until a build has seen them.
    for (changed, cause) in [
        (runtime.is_changed(), UiRebuildCause::UiRuntime),
        (player_runtime.is_changed(), UiRebuildCause::PlayerState),
        (presentation.is_changed(), UiRebuildCause::Presentation),
    ] {
        if changed {
            inputs_changed.causes.insert(cause);
        }
    }
    // A skipped or failed capture must not acknowledge another writer's replacement scene.
    inputs_changed.tags_replaced |= nametag_scene
        .as_ref()
        .is_none_or(|scene| scene.is_changed());
    let Some(prepared) = prepared.0.take() else {
        return;
    };
    let time = |stage| profiler.as_deref().map(|profiler| profiler.time(stage));
    let _timer = time(render_scene::RuntimeStage::UiPublication);
    // Publication presents the captured inventory by swapping it into the runtime and back, so
    // it leaves the runtime as it found it: the runtime's change tick stays a revision of what
    // other systems wrote. Building writes only the presentation's frame caches, which no other
    // system reads, so its change tick likewise stays a revision of the inputs others wrote.
    let presentation = presentation.bypass_change_detection();
    let build_timer = time(render_scene::RuntimeStage::UiFrameBuild);
    let built = client_ui::ui_runtime::presentation::render_prepared_ui(
        &player_runtime,
        runtime.bypass_change_detection(),
        presentation,
        prepared,
        inputs_changed.causes,
    );
    drop(build_timer);
    let built = match built {
        Ok(built) => built,
        Err(error) => {
            hand.clear();
            presentation.record_frame_failure(&error);
            return;
        }
    };
    inputs_changed.causes = UiRebuildCauses::default();
    if let (Some(profiler), Some(publication)) =
        (profiler.as_deref(), presentation.last_publication())
    {
        profiler.record_ui_publication(publication);
    }
    if let Some(mut scene) = nametag_scene {
        let _timer = time(render_scene::RuntimeStage::UiNametags);
        // Writing only a changed scene keeps the resource unchanged, so render extraction
        // and upload skip identical labels.
        let revision = (!inputs_changed.tags_replaced).then_some(scene.atlas_revision);
        if let Some(next) = presentation.nametag_scene_if_changed(revision)
            && **scene != next
        {
            *scene = next.into();
        }
        inputs_changed.tags_replaced = false;
    }
    let Some(input) = built else {
        // The published frame repeats; the hand still binds this frame's capture to it.
        if !hand_rig.is_active()
            && let Some(input) = scene.input.as_deref()
        {
            hand.bind_cpu_fallback(
                input,
                presentation.cpu_empty_hand_fallback(),
                presentation.hud_frame().held_item_icon,
            );
        }
        return;
    };
    if !hand_rig.is_active() {
        hand.bind_cpu_fallback(
            &input,
            presentation.cpu_empty_hand_fallback(),
            presentation.hud_frame().held_item_icon,
        );
    }
    // Republishing the accepted frame leaves the resource unchanged, so render extraction skips
    // its clone; any accepted or rejected publication changes the revision or input.
    let published = (scene.revision, scene.input.as_ref().map(Arc::as_ptr));
    let result = presentation.publish_frame(scene.bypass_change_detection(), input, &stats);
    if published != (scene.revision, scene.input.as_ref().map(Arc::as_ptr)) {
        scene.set_changed();
    }
    if let Err(error) = result {
        hand.clear();
        presentation.forget_built_frame();
        presentation.record_frame_failure(&UiPresentationError::Render(error));
    } else if let Some(item_glint) = item_glint.as_mut() {
        let next = presentation.item_glint_texture();
        let same = match (item_glint.0.as_ref(), next) {
            (Some(current), Some(next)) => Arc::ptr_eq(current, next),
            (None, None) => true,
            _ => false,
        };
        if !same {
            item_glint.0 = next.cloned();
        }
    }
}

/// The revisioned inputs of the UI frame that changed since the last build saw them.
#[derive(Default)]
pub(crate) struct InputsChanged {
    causes: UiRebuildCauses,
    tags_replaced: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::prelude::{DetectChanges, World};

    /// Supplies only CPU presentation owners, without a window or network connection.
    fn world() -> World {
        let mut world = World::new();
        world.insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            1,
        )));
        world.insert_resource(UiRuntimeResource(UiRuntime::new(1)));
        let mut presentation =
            UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
        presentation.set_menu_view(Some(launcher::menu::MenuView::new(true, "Fixture".into())));
        world.insert_resource(UiPresentationResource(Box::new(presentation)));
        world.init_resource::<PreparedUiPublication>();
        world.init_resource::<render_scene::UiRenderSceneResource>();
        world.init_resource::<render_scene::UiRenderStatsResource>();
        world.init_resource::<ClientWorld>();
        world.init_resource::<session_world::FatalError>();
        world.init_resource::<render_scene::HandRigScene>();
        world
    }

    /// Publishes a captured frame through the same system that drives a connected session.
    fn publish(world: &mut World, size: [u32; 2]) {
        capture(world, size, 0);
        world.run_system_once(publish_ui_runtime).unwrap();
    }

    /// Supplies a frame without animated preview or hands.
    fn capture(world: &mut World, size: [u32; 2], now_millis: u64) {
        let inventory = world
            .resource::<UiRuntimeResource>()
            .capture_presentation_inventory(world.resource::<client_state::PlayerRuntime>());
        world.resource_mut::<PreparedUiPublication>().0 = Some(PendingUiPublication {
            inventory,
            preview: PreviewCapture {
                skin: None,
                ready: false,
                pose: Default::default(),
                shown: false,
                hands: false,
            },
            item_icons: (None, None),
            now_millis,
            physical_size: size,
            dpi_scale: DpiScale::new(1.0).unwrap(),
        });
    }

    /// The session's recorded fatal error, if publication ended it.
    fn fatal_error(world: &World) -> &Option<String> {
        &world.resource::<session_world::FatalError>().0
    }

    #[test]
    fn settled_menu_artwork_allows_publication_to_repeat() {
        use client_ui::ui_runtime::presentation::FrameReuse;
        use render_model::UiPublication;

        let mut world = world();
        {
            let mut presentation = world.resource_mut::<UiPresentationResource>();
            presentation.startup_mut().release(1);
            presentation.set_frame_reuse(FrameReuse::Skip);
        }
        let mut view = launcher::menu::MenuView::new(true, "Fixture".into());
        let mut now = 0;
        let mut featured = menu_icons::Featured::default();
        let mut frame = |world: &mut World, view: &launcher::menu::MenuView| {
            world.increment_change_tick();
            client_shell::ui_resources::update(
                &mut world.resource_mut::<UiPresentationResource>(),
                |presentation| {
                    menu_icons::sync_view(presentation, Some(view.clone()), &mut featured)
                },
            );
            capture(world, [1280, 720], now);
            now += 16;
            world.run_system_cached(publish_ui_runtime).unwrap();
            world
                .resource::<UiPresentationResource>()
                .last_publication()
        };
        assert!(matches!(
            frame(&mut world, &view),
            Some(UiPublication::Built(_))
        ));
        test_time::eventually("settled menu repeats", || {
            frame(&mut world, &view) == Some(UiPublication::Repeated)
        });
        view.screen = launcher::menu::MenuScreen::Settings;
        assert!(matches!(
            frame(&mut world, &view),
            Some(UiPublication::Built(_))
        ));
    }

    /// A warm, unchanged frame republishes nothing, so render extraction does not clone the scene.
    #[test]
    fn unchanged_frame_leaves_the_published_scene_unchanged() {
        let mut world = world();
        let published = |world: &World| {
            let scene = world.resource_ref::<render_scene::UiRenderSceneResource>();
            (scene.last_changed(), scene.revision, scene.input.is_some())
        };
        publish(&mut world, [1280, 720]);
        let first = published(&world);
        assert!(first.2);
        world.increment_change_tick();
        publish(&mut world, [1280, 720]);
        assert_eq!(published(&world), first);
        world.increment_change_tick();
        publish(&mut world, [1024, 600]);
        let resized = published(&world);
        assert!(resized.0 != first.0 && resized.1 > first.1);
    }

    /// Steady labels leave the resource unchanged, so extraction and the atlas upload skip them;
    /// a new atlas revision alone republishes.
    #[test]
    fn labels_republish_only_when_the_atlas_revision_moves() {
        let mut world = world();
        world.init_resource::<render_scene::NametagSceneResource>();
        let published = |world: &World| {
            let scene = world.resource_ref::<render_scene::NametagSceneResource>();
            (scene.last_changed(), scene.atlas_revision)
        };
        publish(&mut world, [1280, 720]);
        let first = published(&world);
        assert_ne!(first.1, 0);
        world.increment_change_tick();
        publish(&mut world, [1280, 720]);
        assert_eq!(published(&world), first);
        let mut scene = world.resource_mut::<render_scene::NametagSceneResource>();
        let stale = render_model::NametagScene {
            atlas_revision: 0,
            ..(**scene).clone()
        };
        *scene.bypass_change_detection() = stale.into();
        world.increment_change_tick();
        publish(&mut world, [1280, 720]);
        let republished = published(&world);
        assert!(republished.0 != first.0 && republished.1 == first.1);
    }

    #[test]
    fn replaced_labels_are_restored_after_a_frame_without_capture() {
        use render_scene::NametagSceneResource;
        let mut world = world();
        world.init_resource::<NametagSceneResource>();
        capture(&mut world, [1280, 720], 0);
        world.run_system_cached(publish_ui_runtime).unwrap();
        world.increment_change_tick();
        let mut stale = (**world.resource::<NametagSceneResource>()).clone();
        assert!(stale.records.is_empty());
        stale.records.push(Default::default());
        world.insert_resource(NametagSceneResource::from(stale));
        world.run_system_cached(publish_ui_runtime).unwrap();
        world.increment_change_tick();
        capture(&mut world, [1280, 720], 1);
        world.run_system_cached(publish_ui_runtime).unwrap();
        assert!(world.resource::<NametagSceneResource>().records.is_empty());
    }

    #[test]
    fn rejected_render_publication_does_not_end_the_session() {
        let mut world = world();
        world
            .resource_mut::<render_scene::UiRenderSceneResource>()
            .revision = u64::MAX;
        publish(&mut world, [1280, 720]);
        assert!(fatal_error(&world).is_none(), "{:?}", fatal_error(&world));
        assert!(
            world
                .resource::<render_scene::UiRenderSceneResource>()
                .input
                .is_none()
        );
    }

    #[test]
    fn overflowing_text_publishes_without_ending_the_session() {
        let mut world = world();
        let mut view = launcher::menu::MenuView::new(true, "Fixture".into());
        view.screen = launcher::menu::MenuScreen::Settings;
        world
            .resource_mut::<UiPresentationResource>()
            .set_menu_view(Some(view));
        publish(&mut world, [254, 124]);
        assert!(fatal_error(&world).is_none(), "{:?}", fatal_error(&world));
        assert!(
            world
                .resource::<render_scene::UiRenderSceneResource>()
                .input
                .is_some()
        );
        publish(&mut world, [1280, 720]);
        assert!(fatal_error(&world).is_none(), "{:?}", fatal_error(&world));
    }

    #[test]
    fn rejected_ui_frame_does_not_end_the_session_and_next_frame_publishes() {
        for size in [[0, 0], [0, 720], [1280, 0]] {
            let mut world = world();
            publish(&mut world, size);
            assert!(fatal_error(&world).is_none(), "{:?}", fatal_error(&world));
            assert_eq!(
                world
                    .resource::<UiPresentationResource>()
                    .rejected_frame_count(),
                1
            );
            publish(&mut world, [1280, 720]);
            assert!(fatal_error(&world).is_none(), "{:?}", fatal_error(&world));
            assert!(
                world
                    .resource::<render_scene::UiRenderSceneResource>()
                    .input
                    .is_some()
            );
        }
    }
}

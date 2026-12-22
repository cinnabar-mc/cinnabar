//! Which mod frames let the UI repeat its previous frame.

use super::super::{
    ModRuntime, begin_mod_frame, drive_mod, input::prepare_mod_input, interaction, packet_render,
    pointer, registration::HostMetadata,
};
use crate::ui_runtime::presentation::{publish::PreparedUiPublication, publish_ui_runtime};
use bevy::{
    ecs::system::RunSystemOnce,
    input::{
        keyboard::KeyboardInput,
        mouse::{MouseButtonInput, MouseWheel},
    },
    prelude::*,
    window::{CursorOptions, PrimaryWindow},
};
use client_shell::ui_resources::{UiPresentationResource, UiRuntimeResource};
use client_ui::ui_runtime::{
    UiRuntime,
    presentation::{FrameReuse, PendingUiPublication, PreviewCapture},
};
use mod_host::{ModGrants, ModHost};

/// The guest frame, counted from one, on which a changing fixture changes its output.
const CHANGE: u32 = 5;

/// Milliseconds the captured UI clock has reached; it advances every frame, as in play.
#[derive(Resource, Default)]
struct UiClock(u64);

/// Captures an unchanging gameplay view at an advancing time.
fn capture(
    ui: Res<UiRuntimeResource>,
    player: Res<client_state::PlayerRuntime>,
    mut clock: ResMut<UiClock>,
    mut prepared: ResMut<PreparedUiPublication>,
) {
    clock.0 += 16;
    prepared.0 = Some(PendingUiPublication {
        inventory: ui.capture_presentation_inventory(&player),
        preview: PreviewCapture {
            skin: None,
            ready: false,
            pose: Default::default(),
            shown: false,
            hands: false,
        },
        item_icons: (None, None),
        now_millis: clock.0,
        physical_size: [1280, 720],
        dpi_scale: ui::DpiScale::new(1.0).unwrap(),
    });
}

/// The WIT package's name and version, which fixtures import.
fn package() -> (&'static str, &'static str) {
    include_str!("../../../../crates/mod-api/wit/extension.wit")
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("package ")
        .trim_end_matches(';')
        .split_once('@')
        .unwrap()
}

/// Guest code running `action` only on the frame [`CHANGE`], counted in memory at `counter`.
fn once(counter: u32, action: &str) -> String {
    format!(
        "i32.const {counter} i32.const {counter} i32.load i32.const 1 i32.add i32.store \
         i32.const {counter} i32.load i32.const {CHANGE} i32.eq if {action} end"
    )
}

/// A guest showing the label "Hello" and running `frame` every frame.
fn label_guest(frame: &str) -> String {
    let (name, version) = package();
    include_str!("../../../../crates/mod-host/src/tests/guest.wat")
        .replace("$HUD", &format!("{name}/hud@{version}"))
        .replace("$ENVIRONMENT", &format!("{name}/environment@{version}"))
        .replace("$INPUT", &format!("{name}/input@{version}"))
        .replace("$TEXT", "Hello")
        .replace("$LENGTH", "5")
        .replace("$FRAME", frame)
}

/// A guest hiding two vanilla HUD elements on the frame [`CHANGE`].
fn hiding_guest() -> String {
    let (name, version) = package();
    include_str!("../../../../crates/mod-host/src/tests/hud_surface.wat")
        .replace("$HUD", &format!("{name}/hud@{version}"))
        .replace("$SURFACE_LENGTH", "0")
        .replace("$PATCH_LENGTH", "0")
        .replace("$TEXT_LENGTH", "0")
        .replace("$SURFACE", "")
        .replace("$PATCH", "")
        .replace("$TEXT", "")
        .replace("$WIDTH", "0")
        .replace("$SCALE", "0")
        .replace("$INIT", "")
        .replace("$FRAME", &once(99000, "call $hide-two"))
        .replace("$ERROR", "0")
}

/// A guest showing one touch button, which it removes on the frame that reads a tap of it.
fn touch_guest() -> String {
    let (name, version) = package();
    include_str!("../../../../crates/mod-host/src/tests/touch.wat")
        .replace("$TOUCH", &format!("{name}/touch@{version}"))
        .replace("$ERROR", "0")
        .replace("$INIT", "call $buttons")
        .replace("$FRAME", "call $presses")
}

/// Loads a guest and restarts it under the drawing session the frame driver binds, which revokes
/// guests from any other session.
fn load(guest: &str, grants: ModGrants) -> ModHost {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("guest.wat");
    std::fs::write(&path, guest).unwrap();
    let mut host = ModHost::load_with_grants(&path, grants).unwrap();
    host.bind_drawing_session(mod_api::drawing::DrawingSession::default());
    assert!(host.reload_if_changed().unwrap());
    host
}

/// The mod systems and UI publication in schedule order, with one loaded guest attached once the
/// UI repeats its frames.
fn app(guest: &str, grants: ModGrants) -> App {
    let host = load(guest, grants);
    let mut presentation = client_ui::test_support::mini_hud_presentation();
    presentation.startup_mut().release(1);
    presentation.set_frame_reuse(FrameReuse::Skip);
    let mut runtime = ModRuntime::new(host, HostMetadata::environment(0));
    runtime
        .hosts
        .use_scheduling_clock(|| std::time::Duration::ZERO);
    let mut app = App::new();
    app.add_message::<KeyboardInput>()
        .add_message::<MouseButtonInput>()
        .add_message::<MouseWheel>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<Time<bevy::time::Real>>()
        .init_resource::<UiClock>()
        .init_resource::<interaction::ModInteraction>()
        .init_resource::<packet_render::Drawing>()
        .init_resource::<PreparedUiPublication>()
        .init_resource::<render_scene::UiRenderSceneResource>()
        .init_resource::<render_scene::UiRenderStatsResource>()
        .init_resource::<render_scene::HandRigScene>()
        .init_resource::<crate::runtime::world::ClientWorld>()
        .init_resource::<crate::runtime::shutdown::FatalError>()
        .init_resource::<pointer::Pending>()
        .insert_resource(crate::environment::VisualTimeOverride(None))
        .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            1,
        )))
        .insert_resource(UiRuntimeResource(UiRuntime::new(1)))
        .insert_resource(UiPresentationResource(presentation))
        .add_systems(
            Update,
            (
                begin_mod_frame,
                prepare_mod_input,
                drive_mod,
                capture,
                publish_ui_runtime,
            )
                .chain(),
        );
    app.world_mut().spawn((
        Window {
            focused: true,
            ..Default::default()
        },
        CursorOptions::default(),
        PrimaryWindow,
    ));
    test_time::eventually("the UI repeats without a mod", || {
        frame(&mut app) == (false, false)
    });
    app.insert_resource(runtime);
    app
}

/// Runs one frame; whether the presentation was marked changed and whether the UI was built.
fn frame(app: &mut App) -> (bool, bool) {
    let state = |app: &App| {
        let presentation = app.world().resource_ref::<UiPresentationResource>();
        (presentation.last_changed(), presentation.frames_built())
    };
    let before = state(app);
    app.update();
    let after = state(app);
    (before.0 != after.0, before.1 != after.1)
}

/// The guest frames after its first that changed the presentation; each must build the UI, and
/// every other one must repeat it.
fn changing_frames(app: &mut App) -> Vec<u32> {
    frame(app);
    let changing = (2..=CHANGE * 2)
        .filter(|index| {
            let (changed, built) = frame(app);
            assert_eq!(changed, built, "frame {index}: changed and built differ");
            changed
        })
        .collect();
    let host = app.world().resource::<ModRuntime>().hosts.host(0);
    assert!(host.is_active(), "the fixture guest failed");
    changing
}

fn hud() -> ModGrants {
    ModGrants {
        hud: true,
        ..Default::default()
    }
}

/// An active mod with nothing new to show leaves the presentation unchanged and the UI repeats,
/// even while its label stays on screen.
#[test]
fn an_idle_mod_frame_leaves_the_ui_unchanged() {
    let mut app = app(&label_guest(""), hud());
    assert_eq!(changing_frames(&mut app), [0; 0]);
    let mut runtime = app.world_mut().resource_mut::<ModRuntime>();
    assert_eq!(runtime.hosts.merged_label(), Some("Hello"));
}

/// A new label is drawn on the frame the mod sets it, and only that frame is built.
#[test]
fn a_changed_mod_label_builds_that_frame() {
    let set = once(2048, "i32.const 1 i32.const 4 i32.const 512 call $label");
    let mut app = app(&label_guest(&set), hud());
    assert_eq!(changing_frames(&mut app), [CHANGE]);
    let mut runtime = app.world_mut().resource_mut::<ModRuntime>();
    assert_eq!(runtime.hosts.merged_label(), Some("ello"));
}

/// Vanilla HUD elements hide on the frame the mod hides them.
#[test]
fn hiding_vanilla_hud_elements_builds_that_frame() {
    let mut app = app(&hiding_guest(), hud());
    assert_eq!(changing_frames(&mut app), [CHANGE]);
}

/// A tapped mod button reaches its mod on that frame, and the button's removal draws on it.
#[test]
fn a_mod_touch_tap_builds_that_frame() {
    let controls = ModGrants {
        controls: true,
        ..Default::default()
    };
    let mut app = app(&touch_guest(), controls);
    assert_eq!(changing_frames(&mut app), [0; 0]);
    app.world_mut()
        .resource_mut::<UiPresentationResource>()
        .bypass_change_detection()
        .complete_mod_touch_tap(semantic_input::touch::mod_button(0).unwrap());
    assert_eq!(frame(&mut app), (true, true));
    let touch = app.world().resource::<ModRuntime>().hosts.touch_buttons();
    assert!(touch.is_empty(), "the tap did not reach its mod");
    assert_eq!(frame(&mut app), (false, false));
}

/// A panel marks the presentation changed on every frame it shows, including the ones that open
/// and close it; a closed panel does not.
#[test]
fn a_mod_panel_marks_changes_only_while_it_shows() {
    let mut world = World::new();
    let mut presentation = client_ui::test_support::mini_hud_presentation();
    let panel: ui::mod_panel::Panel = serde_json::from_value(serde_json::json!({
        "controls": [],
        "surface": mod_ui::test_support::sample_surface(&[]),
    }))
    .unwrap();
    presentation
        .mod_ui_mut()
        .set_mod_panel(mod_ui::PanelUiOwner::Environment(0), Some(&panel))
        .unwrap();
    world.insert_resource(UiPresentationResource(presentation));
    for (open, changes) in [
        (false, false),
        (true, true),
        (true, true),
        (false, true),
        (false, false),
    ] {
        let before = world
            .resource_ref::<UiPresentationResource>()
            .last_changed();
        world.increment_change_tick();
        world
            .run_system_once(move |presentation: ResMut<UiPresentationResource>| {
                super::PresentationWrites::new(presentation)
                    .mod_ui_mut()
                    .set_mod_panel_open(open);
            })
            .unwrap();
        let after = world
            .resource_ref::<UiPresentationResource>()
            .last_changed();
        assert_eq!(before != after, changes, "panel open: {open}");
    }
}

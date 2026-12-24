//! An active mod marks the UI presentation changed, and so builds the UI frame, only on the frames
//! it changes something.

use super::super::{
    ModRuntime, begin_mod_frame,
    gameplay::GameplayContext,
    input::{focus_tests, prepare_mod_input},
    interaction, packet_render, pointer,
    registration::HostMetadata,
};
use super::drive_mod;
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
use chunk_pipeline::WorldStream;
use client_extensions::modding::drawing_policy::session_permissions;
use client_presentation::{
    environment::{WeatherState, WorldClock, bind_session_generation},
    local_player::LocalViewPose,
};
use client_shell::ui_resources::{UiPresentationResource, UiRuntimeResource};
use client_ui::ui_runtime::{
    UiRuntime,
    presentation::{FrameReuse, PendingUiPublication, PreviewCapture},
};
use mod_host::{ModGrants, ModHost};

/// The guest frame, counted from one, on which the changing guest changes its label.
const CHANGE: u32 = 5;

/// Captures an unchanging gameplay view at an advancing time, as preparation does in play.
fn capture(
    ui: Res<UiRuntimeResource>,
    player: Res<client_state::PlayerRuntime>,
    mut now_millis: Local<u64>,
    mut prepared: ResMut<PreparedUiPublication>,
) {
    *now_millis += 16;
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
        now_millis: *now_millis,
        physical_size: [1280, 720],
        dpi_scale: ui::DpiScale::new(1.0).unwrap(),
    });
}

/// A guest showing the label "Hello" and running `frame` every frame.
fn label_guest(frame: &str) -> String {
    let (name, version) = include_str!("../../../../crates/mod-api/wit/extension.wit")
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("package ")
        .trim_end_matches(';')
        .split_once('@')
        .unwrap();
    include_str!("../../../../crates/mod-host/src/tests/guest.wat")
        .replace("$HUD", &format!("{name}/hud@{version}"))
        .replace("$ENVIRONMENT", &format!("{name}/environment@{version}"))
        .replace("$INPUT", &format!("{name}/input@{version}"))
        .replace("$TEXT", "Hello")
        .replace("$LENGTH", "5")
        .replace("$FRAME", frame)
}

/// Loads a guest under the drawing session the frame driver binds for `connection`, zero without
/// a world; any other session would revoke it.
fn load(guest: &str, grants: ModGrants, connection: u64) -> ModHost {
    let host = ModHost::prepare_snapshot_in_session(
        std::path::Path::new("idle-presentation.wasm"),
        &wat::parse_str(guest).unwrap(),
        grants,
        None,
        Some(mod_api::drawing::DrawingSession {
            connection,
            permissions: session_permissions(connection),
            ..Default::default()
        }),
    )
    .unwrap();
    assert!(host.is_active());
    host
}

/// Puts the UI's session in the live world `stream` serves, as mods observe one.
fn enter_world(app: &mut App, stream: WorldStream) {
    let session = app.world().resource::<UiRuntimeResource>().session_id();
    let mut clock = WorldClock::default();
    bind_session_generation(&mut clock, &mut WeatherState::default(), session);
    app.insert_resource(session_world::ClientWorld::with_stream(stream))
        .insert_resource(clock)
        .insert_resource(LocalViewPose::new(Vec3::ZERO, Quat::IDENTITY))
        .insert_resource(
            crate::session::SessionController::default().with_address(Some("play.example.test")),
        );
}

/// A loaded guest's frame systems before UI publication, over a view that repeats without them.
fn app(guest: &str, grants: ModGrants) -> App {
    app_in(guest, grants, None)
}

/// [`app`] in the live world `stream` serves, when given.
fn app_in(guest: &str, grants: ModGrants, stream: Option<WorldStream>) -> App {
    let mut presentation = client_ui::test_support::mini_hud_presentation();
    presentation.startup_mut().release(1);
    presentation.set_frame_reuse(FrameReuse::Skip);
    let mut app = App::new();
    app.add_message::<KeyboardInput>()
        .add_message::<MouseButtonInput>()
        .add_message::<MouseWheel>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<Time<bevy::time::Real>>()
        .init_resource::<interaction::ModInteraction>()
        .init_resource::<packet_render::Drawing>()
        .init_resource::<pointer::Pending>()
        .init_resource::<PreparedUiPublication>()
        .init_resource::<render_scene::UiRenderSceneResource>()
        .init_resource::<render_scene::UiRenderStatsResource>()
        .init_resource::<render_scene::HandRigScene>()
        .init_resource::<session_world::ClientWorld>()
        .init_resource::<session_world::FatalError>()
        .insert_resource(crate::environment::VisualTimeOverride(None))
        .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            1,
        )))
        .insert_resource(UiRuntimeResource(UiRuntime::new(1)))
        .insert_resource(UiPresentationResource(presentation))
        .add_systems(Update, (capture, publish_ui_runtime).chain());
    app.world_mut().spawn((
        Window {
            focused: true,
            ..Default::default()
        },
        CursorOptions::default(),
        PrimaryWindow,
    ));
    let connection = stream
        .as_ref()
        .map_or(0, |stream| stream.authority().actor_session_id());
    if let Some(stream) = stream {
        enter_world(&mut app, stream);
    }
    test_time::eventually("the UI repeats without a mod", || {
        frame(&mut app) == (false, false)
    });
    let mut runtime = ModRuntime::new(
        load(guest, grants, connection),
        HostMetadata::environment(0),
    );
    // A wall-clock budget could suspend the guest's callback on a slow runner.
    runtime
        .hosts
        .use_scheduling_clock(|| std::time::Duration::ZERO);
    app.insert_resource(runtime).add_systems(
        Update,
        (begin_mod_frame, prepare_mod_input, drive_mod)
            .chain()
            .before(capture),
    );
    app
}

/// Runs one frame: whether the presentation was marked changed and whether the UI was built. No
/// frame may mark the UI runtime.
fn frame(app: &mut App) -> (bool, bool) {
    let state = |app: &App| {
        let presentation = app.world().resource_ref::<UiPresentationResource>();
        (
            presentation.last_changed(),
            presentation.frames_built(),
            app.world()
                .resource_ref::<UiRuntimeResource>()
                .last_changed(),
        )
    };
    let before = state(app);
    app.update();
    let after = state(app);
    assert_eq!(before.2, after.2, "the UI runtime was marked changed");
    (before.0 != after.0, before.1 != after.1)
}

/// The guest frames after its first that marked the presentation changed. Each must build the UI,
/// and every other one must repeat it.
fn changing_frames(app: &mut App) -> Vec<u32> {
    assert_eq!(frame(app), (true, true), "the guest's first output draws");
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

fn label(app: &mut App) -> Option<String> {
    let mut runtime = app.world_mut().resource_mut::<ModRuntime>();
    runtime.hosts.merged_label().map(str::to_owned)
}

fn hud() -> ModGrants {
    ModGrants {
        hud: true,
        ..Default::default()
    }
}

/// A mod whose label stays the same lets the UI repeat while it keeps running.
#[test]
fn an_idle_mod_leaves_the_presentation_unchanged() {
    let mut app = app(&label_guest(""), hud());
    assert_eq!(changing_frames(&mut app), [0; 0]);
    assert_eq!(label(&mut app).as_deref(), Some("Hello"));
}

/// Reading a live world's sidebar for the mod leaves the presentation unchanged too.
#[test]
fn an_idle_mod_in_a_live_world_leaves_the_presentation_unchanged() {
    let stream = WorldStream::new(protocol::WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    });
    let mut app = app_in(&label_guest(""), hud(), Some(stream));
    let observed = |gameplay: GameplayContext, ui: Res<UiRuntimeResource>| {
        gameplay.world_observation(&ui).is_some()
    };
    assert!(
        app.world_mut().run_system_once(observed).unwrap(),
        "the driver reads the sidebar only in an observed world"
    );
    assert_eq!(changing_frames(&mut app), [0; 0]);
    assert_eq!(label(&mut app).as_deref(), Some("Hello"));
}

/// A new label marks the presentation on the frame the mod sets it, and only then.
#[test]
fn a_changed_mod_label_marks_the_presentation_that_frame() {
    // Counts frames in guest memory, then relabels itself with the last four letters.
    let relabel = format!(
        "i32.const 2048 i32.const 2048 i32.load i32.const 1 i32.add i32.store \
         i32.const 2048 i32.load i32.const {CHANGE} i32.eq \
         if i32.const 1 i32.const 4 i32.const 512 call $label end"
    );
    let mut app = app(&label_guest(&relabel), hud());
    assert_eq!(changing_frames(&mut app), [CHANGE]);
    assert_eq!(label(&mut app).as_deref(), Some("ello"));
}

/// A mod with a panel lets the UI repeat while the panel is closed; opening, showing and closing
/// it each mark the presentation.
#[test]
fn a_mod_panel_marks_the_presentation_only_while_it_shows() {
    let controls = ModGrants {
        controls: true,
        ..Default::default()
    };
    let mut app = app(&focus_tests::fixture(), controls);
    assert_eq!(changing_frames(&mut app), [0; 0]);
    let set_open = |app: &mut App, open| {
        let mut runtime = app.world_mut().resource_mut::<ModRuntime>();
        runtime.hosts.host_mut(0).set_panel_open(open);
    };
    let shown = |app: &App| {
        let presentation = app.world().resource::<UiPresentationResource>();
        presentation.mod_ui().mod_panel_open()
    };
    set_open(&mut app, true);
    // Input routing would close a panel the driver has not presented yet.
    app.world_mut().run_system_cached(drive_mod).unwrap();
    for _ in 0..2 {
        assert_eq!(frame(&mut app), (true, true), "a shown panel");
        assert!(shown(&app));
    }
    set_open(&mut app, false);
    assert_eq!(frame(&mut app), (true, true), "the closing frame");
    assert!(!shown(&app));
    for _ in 0..3 {
        assert_eq!(frame(&mut app), (false, false), "a closed panel");
    }
}

/// Taking a completed tap from the presentation marks it once.
#[test]
fn a_completed_tap_marks_the_presentation_once() {
    let mut app = app(&label_guest(""), hud());
    changing_frames(&mut app);
    let button = ui::mod_touch::TouchButton {
        id: "tap".into(),
        label: "Tap".into(),
        anchor: ui::mod_hud::Anchor::TopLeft,
        offset: [0.0; 2],
        size: [20.0; 2],
    };
    let mut presentation = app.world_mut().resource_mut::<UiPresentationResource>();
    let presentation = presentation.bypass_change_detection();
    presentation.set_mod_touch_buttons(std::iter::once((0, &button)));
    presentation.complete_mod_touch_tap(semantic_input::touch::mod_button(0).unwrap());
    // Only the queued tap is left for the driver to take.
    presentation.set_mod_touch_buttons(std::iter::empty());
    assert_eq!(frame(&mut app), (true, true));
    assert_eq!(frame(&mut app), (false, false));
}

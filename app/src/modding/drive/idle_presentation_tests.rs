//! An active mod marks the UI presentation changed, and so builds the UI frame, only on the frames
//! it changes something.

use super::super::{
    ModHosts, ModRuntime, begin_mod_frame, configure_registration_systems,
    gameplay::GameplayContext,
    input::{focus_tests, prepare_mod_input},
    interaction, packet_render, pointer,
    registration::{
        Entry, HostMetadata, REGISTRATION_FILE, RegisteredHost, VERSION, Watcher, selection,
    },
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
use launcher_host::marketplace::{Guard, Manifest};
use mod_host::{ModGrants, ModHost};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

#[path = "event_read_tests.rs"]
mod event_read_tests;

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

/// The mod API package's name and version.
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

/// A guest whose `init` and `frame` bodies can call `$hello` and `$relabel` to show the labels
/// "Hello" and "ello", `$surface` to show a HUD surface, `$hide` to hide the crosshair,
/// `$rescale` to set a GUI scale of 1.5 and `$pressed` to read the demo key. Memory at 32 is
/// theirs.
fn hud_guest(init: &str, frame: &str) -> String {
    let (name, version) = package();
    let document = serde_json::json!({"namespace": "hud", "root": {
        "type": "panel", "size": ["100%", "100%"], "controls": [{"box": {
            "type": "custom", "renderer": "cinnabar_rounded_rectangle", "size": [20, 10],
            "anchor_from": "top_left", "anchor_to": "top_left", "color": [1, 0, 0, 1]}}]}});
    let surface =
        serde_json::json!({"screen": "hud.root", "document": document.to_string()}).to_string();
    let length = surface.len();
    let data: String = surface
        .bytes()
        .map(|byte| format!("\\{byte:02x}"))
        .collect();
    format!(
        r#"(component
  (type $elements (enum "crosshair" "status-effects" "sidebar" "hunger" "position"))
  (import "{name}/hud@{version}" (instance $hud
    (export "vanilla-element" (type $element (eq $elements)))
    (export "set-label" (func (param "text" string) (result (result (error string)))))
    (export "set-surface" (func (param "json" string) (result (result (error string)))))
    (export "set-hidden-elements"
      (func (param "elements" (list $element)) (result (result (error string)))))))
  (import "{name}/input@{version}" (instance $input
    (export "demo-pressed" (func (result bool)))))
  (import "{name}/presentation@{version}" (instance $presentation
    (export "set-gui-scale"
      (func (param "scale" (option f32)) (result (result (error string)))))))
  (alias export $hud "set-label" (func $set-label))
  (alias export $hud "set-surface" (func $set-surface))
  (alias export $hud "set-hidden-elements" (func $set-hidden))
  (alias export $input "demo-pressed" (func $demo-pressed))
  (alias export $presentation "set-gui-scale" (func $set-scale))
  (core module $memory-module
    (memory (export "memory") 1)
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 4096))
  (core instance $mem (instantiate $memory-module))
  (alias core export $mem "memory" (core memory $memory))
  (alias core export $mem "realloc" (core func $realloc))
  (core func $lower-label (canon lower (func $set-label) (memory $memory) (realloc $realloc)))
  (core func $lower-surface
    (canon lower (func $set-surface) (memory $memory) (realloc $realloc)))
  (core func $lower-hidden (canon lower (func $set-hidden) (memory $memory) (realloc $realloc)))
  (core func $lower-scale (canon lower (func $set-scale) (memory $memory) (realloc $realloc)))
  (core func $lower-pressed (canon lower (func $demo-pressed)))
  (core module $code
    (import "host" "label" (func $set-label (param i32 i32 i32)))
    (import "host" "surface" (func $set-surface (param i32 i32 i32)))
    (import "host" "hidden" (func $set-hidden (param i32 i32 i32)))
    (import "host" "scale" (func $set-scale (param i32 f32 i32)))
    (import "host" "pressed" (func $pressed (result i32)))
    (import "host" "memory" (memory 1))
    (data (i32.const 0) "Hello")
    (data (i32.const 1024) "{data}")
    (func $hello i32.const 0 i32.const 5 i32.const 512 call $set-label)
    (func $relabel i32.const 1 i32.const 4 i32.const 512 call $set-label)
    (func $surface i32.const 1024 i32.const {length} i32.const 512 call $set-surface)
    (func $hide i32.const 16 i32.const 1 i32.const 512 call $set-hidden)
    (func $rescale i32.const 1 f32.const 1.5 i32.const 512 call $set-scale)
    (func (export "init") {init})
    (func (export "frame") {frame}))
  (core instance $host
    (export "label" (func $lower-label))
    (export "surface" (func $lower-surface))
    (export "hidden" (func $lower-hidden))
    (export "scale" (func $lower-scale))
    (export "pressed" (func $lower-pressed))
    (export "memory" (memory $memory)))
  (core instance $run (instantiate $code (with "host" (instance $host))))
  (func (export "init") (canon lift (core func $run "init")))
  (func (export "frame") (canon lift (core func $run "frame"))))"#
    )
}

/// Loads a guest under the drawing session the frame driver binds for `connection`, zero without
/// a world; any other session would revoke it.
fn load(guest: &str, grants: ModGrants, connection: u64) -> ModHost {
    let host = ModHost::prepare_snapshot_in_session(
        Path::new("idle-presentation.wasm"),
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

fn live_world() -> WorldStream {
    WorldStream::new(protocol::WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    })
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
    let connection = stream
        .as_ref()
        .map_or(0, |stream| stream.authority().actor_session_id());
    app_with(load(guest, grants, connection), stream)
}

/// [`app_in`] for a host already loaded in the session `stream` serves.
fn app_with(host: ModHost, stream: Option<WorldStream>) -> App {
    let mut app = view(stream);
    let mut runtime = ModRuntime::new(host, HostMetadata::environment(0));
    // A wall-clock budget could suspend the guest's callback on a slow runner.
    runtime.hosts.use_scheduling_clock(|| Duration::ZERO);
    app.insert_resource(runtime);
    add_mod_systems(&mut app);
    app
}

/// A mod's frame systems, before UI publication captures the view.
fn add_mod_systems(app: &mut App) {
    app.add_systems(
        Update,
        (begin_mod_frame, prepare_mod_input, drive_mod)
            .chain()
            .before(capture),
    );
}

/// UI publication over a view that repeats, in the live world `stream` serves when given.
fn view(stream: Option<WorldStream>) -> App {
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
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .add_systems(Update, (capture, publish_ui_runtime).chain());
    app.world_mut().spawn((
        Window {
            focused: true,
            ..Default::default()
        },
        CursorOptions::default(),
        PrimaryWindow,
    ));
    if let Some(stream) = stream {
        enter_world(&mut app, stream);
    }
    test_time::eventually("the UI repeats without a mod", || {
        frame(&mut app) == (false, false)
    });
    app
}

/// An app whose registration worker serves the mod list in `root`, naming only `entry`.
fn registering(root: &Path, entry: &Entry) -> App {
    let list = serde_json::json!({"version": VERSION, "request_id": "listed", "mods": [entry]});
    std::fs::write(
        root.join(REGISTRATION_FILE),
        serde_json::to_vec(&list).unwrap(),
    )
    .unwrap();
    let mut app = view(None);
    app.insert_resource(Watcher::start(root.to_owned()).unwrap());
    add_mod_systems(&mut app);
    configure_registration_systems(&mut app);
    app
}

/// A mod the registration worker admitted from the list in `root`.
struct Watched {
    /// Dropped before `root`, which its worker reads.
    app: App,
    root: tempfile::TempDir,
    component: PathBuf,
}

/// Registers a guest as Settings does and waits until it runs.
fn watch(guest: &str, grants: ModGrants) -> Watched {
    let root = tempfile::tempdir().unwrap();
    let component = root.path().join("watched.wasm");
    std::fs::write(&component, wat::parse_str(guest).unwrap()).unwrap();
    let entry = Entry {
        component: component.clone(),
        enabled: true,
        grants,
        ..Default::default()
    };
    let mut app = registering(root.path(), &entry);
    admitted(&mut app);
    Watched {
        app,
        root,
        component,
    }
}

/// Waits until the watched guest runs. Its first frame binds a drawing session, which revokes it
/// until the worker admits it again under that session, so one still running after a frame stays.
fn admitted(app: &mut App) {
    until(app, "the watched mod runs", |app| {
        app.world()
            .get_resource::<ModRuntime>()
            .is_some_and(|runtime| runtime.hosts.host(0).is_active())
    });
}

/// Runs frames until `done`, and returns what [`frame`] reported for the last.
fn until(app: &mut App, what: &str, mut done: impl FnMut(&mut App) -> bool) -> (bool, bool) {
    let mut last = (false, false);
    test_time::eventually(what, || {
        last = frame(app);
        done(app)
    });
    last
}

/// Checks that frames come to leave the presentation unchanged and repeat the UI, and stay so.
fn assert_idles(app: &mut App, what: &str) {
    test_time::eventually(what, || frame(app) == (false, false));
    for _ in 0..CHANGE {
        assert_eq!(frame(app), (false, false), "{what}");
    }
}

/// Runs the watched guest's callback once with the demo key pressed, between two frames, so only
/// the next registration refresh can present what it changes.
fn press(app: &mut App) {
    let mut runtime = app.world_mut().resource_mut::<ModRuntime>();
    // A wall-clock budget could suspend the guest's callback on a slow runner.
    runtime.hosts.use_scheduling_clock(|| Duration::ZERO);
    runtime.hosts.begin_frame();
    runtime.hosts.host_mut(0).frame(true).unwrap();
}

/// The mod surfaces the presentation retains.
fn retained(app: &App) -> &mod_ui::ModUi {
    app.world().resource::<UiPresentationResource>().mod_ui()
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

#[test]
fn observations_require_an_active_reader_for_each_grant() {
    use super::presentation_facts::Readers;

    let guest = label_guest("");
    for (connection, enabled) in [(0, true), (1, false), (1, true)] {
        let grants = ModGrants {
            player_state: enabled,
            entities: enabled,
            terrain: enabled,
            ..hud()
        };
        let mut hosts = ModHosts::new(load(&guest, grants, connection), Vec::new());
        let readers = Readers::active(&hosts);
        assert_eq!(readers.player, enabled);
        assert_eq!(readers.actors, enabled && connection != 0);
        assert_eq!(readers.terrain, enabled && connection != 0);

        hosts.host_mut(0).revoke();
        let readers = Readers::active(&hosts);
        assert!(!readers.player && !readers.actors && !readers.terrain);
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
    let mut app = app_in(&label_guest(""), hud(), Some(live_world()));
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

/// A session opened from a running core without an address has no world identity, but its local
/// player facts still reach a granted mod under the scope of the player-state snapshot.
#[test]
fn local_facts_reach_a_granted_mod_without_a_destination_identity() {
    use super::super::{module_observations::ModuleObserver, presentation_facts::Readers};

    let stream = WorldStream::new(protocol::WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    });
    let mut app = view(Some(stream));
    app.insert_resource(crate::session::SessionController::default());
    for granted in [true, false] {
        let observe =
            move |gameplay: GameplayContext,
                  ui: ResMut<UiRuntimeResource>,
                  player: Res<client_state::PlayerRuntime>,
                  mut presentation: ResMut<UiPresentationResource>| {
                let world = gameplay.world_observation(&ui);
                assert_eq!(world, None);
                let readers = Readers {
                    player: granted,
                    ..Default::default()
                };
                let (modules, _) = ModuleObserver::default().capture(
                    &gameplay,
                    &ui,
                    world.as_ref(),
                    &player,
                    None,
                    &readers,
                    mod_host::module_observations::ModuleObservations::default(),
                );
                let mut snapshots = super::super::presentation_facts::Snapshots::default();
                let (snapshot, cold) =
                    test_alloc::count(|| snapshots.player_state(granted, &gameplay, &player, &ui));
                if let Some(first) = &snapshot {
                    let (reused, warm) = test_alloc::count(|| {
                        snapshots.player_state(granted, &gameplay, &player, &ui)
                    });
                    assert!(std::sync::Arc::ptr_eq(first, &reused.unwrap()));
                    assert_eq!(warm, 0);
                    assert!(cold > warm);
                }
                let live = snapshot.map(|snapshot| (snapshot.session, snapshot.dimension));
                assert_eq!(live.is_some(), granted);
                let scope = gameplay.action_scope(&ui).filter(|_| readers.player);
                assert_eq!(scope, live);
                let display = snapshots.display(
                    0,
                    scope,
                    &player,
                    &ui,
                    presentation.bypass_change_detection(),
                );
                assert_eq!(display.is_some(), granted);
                assert_eq!(modules.attributes.map(|r| (r.session, r.dimension)), live);
                assert_eq!(modules.abilities.map(|r| (r.session, r.dimension)), live);
                assert_eq!(
                    modules.movement_states.map(|r| (r.session, r.dimension)),
                    live
                );
            };
        app.world_mut().run_system_once(observe).unwrap();
    }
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

/// Pointer movement and visibility changes invalidate a settled panel.
#[test]
fn a_mod_panel_repeats_until_input_or_visibility_changes() {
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
    assert!(frame(&mut app).1, "opening the panel builds");
    assert_idles(&mut app, "a shown panel");
    for point in [Some(Vec2::new(40.0, 40.0)), None] {
        let world = app.world_mut();
        world
            .query::<&mut Window>()
            .single_mut(world)
            .unwrap()
            .set_cursor_position(point);
        assert_eq!(frame(&mut app), (true, true), "pointer at {point:?}");
        assert_idles(&mut app, "a stationary pointer");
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

/// Registration refreshes a watched mod's output every frame. Marking an unchanged one there
/// would build the UI on every frame while any mod is loaded.
#[test]
fn an_idle_watched_mod_leaves_the_presentation_unchanged() {
    let mut watched = watch(&label_guest(""), hud());
    let app = &mut watched.app;
    assert_idles(app, "an idle watched mod");
    assert_eq!(label(app).as_deref(), Some("Hello"));
}

/// Each kind of output a watched mod changes marks the presentation on the refresh presenting it.
#[test]
fn a_watched_mods_changed_output_marks_the_presentation_once() {
    let outputs = ["$relabel", "$surface", "$hide"];
    let steps: String = (1..)
        .zip(outputs)
        .map(|(press, output)| {
            format!("i32.const 32 i32.load i32.const {press} i32.eq if call {output} end ")
        })
        .collect();
    let presses = format!(
        "call $pressed if \
         i32.const 32 i32.const 32 i32.load i32.const 1 i32.add i32.store {steps} end"
    );
    let mut watched = watch(&hud_guest("call $hello", &presses), hud());
    let app = &mut watched.app;
    assert_idles(app, "the untouched guest");
    for output in outputs {
        press(app);
        assert_eq!(frame(app), (true, true), "{output}");
        assert_idles(app, output);
    }
    assert_eq!(label(app).as_deref(), Some("ello"));
    assert!(retained(app).has_hud_surfaces());
    let hidden = retained(app).hidden_hud_elements();
    assert!(hidden.contains(ui::mod_hud::VanillaElement::Crosshair));
}

/// A watched mod's GUI scale draws while the mod renews it, and disabling the mod ends it.
#[test]
fn a_watched_mods_gui_scale_lasts_while_renewed() {
    let toggled = "call $pressed if i32.const 32 i32.const 32 i32.load i32.eqz i32.store end \
                   i32.const 32 i32.load if call $rescale end";
    let mut watched = watch(&hud_guest("call $hello", toggled), hud());
    let (app, root, component) = (&mut watched.app, &watched.root, &watched.component);
    let scale = |app: &App| {
        let presentation = app.world().resource::<UiPresentationResource>();
        presentation.effective_gui_scale([1280, 720])
    };
    assert_idles(app, "the untouched guest");
    let native = scale(app);
    for expected in [1.5, native, 1.5] {
        press(app);
        assert_eq!(frame(app), (true, true), "scale {expected}");
        assert_eq!(scale(app), expected);
        assert_idles(app, "a renewed scale");
    }
    selection::disable(root.path(), component, "disable".into()).unwrap();
    let cleared = until(app, "the disabled mod's scale ends", |app| {
        scale(app) == native
    });
    assert_eq!(cleared, (true, true));
}

/// Opening and closing a watched mod's panel each mark the presentation.
#[test]
fn a_watched_mods_panel_visibility_marks_the_presentation() {
    let controls = ModGrants {
        controls: true,
        ..Default::default()
    };
    let mut watched = watch(&focus_tests::fixture(), controls);
    let app = &mut watched.app;
    assert_idles(app, "a closed panel");
    for open in [true, false] {
        let mut runtime = app.world_mut().resource_mut::<ModRuntime>();
        runtime.hosts.host_mut(0).set_panel_open(open);
        assert_eq!(frame(app), (true, true), "open: {open}");
        assert_eq!(retained(app).mod_panel_open(), open);
    }
    assert_idles(app, "a panel closed again");
}

/// A reload presents the fresh instance's output, and removal clears it.
#[test]
fn reloading_and_removing_a_watched_mod_marks_the_presentation() {
    let guest = hud_guest(
        "call $hello call $surface",
        "call $pressed if call $relabel end",
    );
    let mut watched = watch(&guest, hud());
    let (app, root, component) = (&mut watched.app, &watched.root, &watched.component);
    press(app);
    assert_eq!(frame(app), (true, true));
    assert_eq!(label(app).as_deref(), Some("ello"));

    selection::reload(root.path(), component, "reload".into()).unwrap();
    let reloaded = until(app, "the fresh instance presents its label", |app| {
        label(app).as_deref() == Some("Hello")
    });
    assert_eq!(reloaded, (true, true));
    assert!(retained(app).has_hud_surfaces());
    assert_idles(app, "the reloaded mod");

    selection::disable(root.path(), component, "disable".into()).unwrap();
    let cleared = until(app, "the removed mod's output clears", |app| {
        let retained = retained(app);
        !retained.has_hud_surfaces() && retained.mod_label_passes().is_none()
    });
    assert_eq!(cleared, (true, true));
    until(app, "the removed mod is retired", |app| {
        !app.world().contains_resource::<ModRuntime>()
    });
    assert_idles(app, "no mod");
}

/// Withdrawing a watched mod's grants clears its surface, and granting them again restores it.
#[test]
fn revoking_and_restoring_a_watched_mods_grants_marks_the_presentation() {
    let mut watched = watch(&hud_guest("call $surface", ""), hud());
    let (app, root, component) = (&mut watched.app, &watched.root, &watched.component);
    assert!(retained(app).has_hud_surfaces());

    selection::revoke_all(root.path(), component, "revoke".into()).unwrap();
    let cleared = until(app, "the revoked mod's surface clears", |app| {
        !retained(app).has_hud_surfaces()
    });
    assert_eq!(cleared, (true, true));
    admitted(app);
    assert_idles(app, "a mod without grants");
    assert!(!retained(app).has_hud_surfaces());

    let capability = ModGrants::CAPABILITIES
        .iter()
        .position(|capability| capability.name == "hud")
        .unwrap();
    selection::permission(root.path(), component, capability, true, "grant".into()).unwrap();
    let restored = until(app, "the granted mod's surface returns", |app| {
        retained(app).has_hud_surfaces()
    });
    assert_eq!(restored, (true, true));
    assert_idles(app, "the granted mod");
}

/// A marketplace mod loses its output on the frame its signed release is no longer current.
#[test]
fn an_expired_marketplace_mod_clears_its_output_once() {
    let root = tempfile::tempdir().unwrap();
    let component = root.path().canonicalize().unwrap().join(format!(
        "{}expiry.wasm",
        launcher::mods::MARKETPLACE_FILE_PREFIX
    ));
    let guest = label_guest("");
    std::fs::write(&component, wat::parse_str(&guest).unwrap()).unwrap();
    let entry = Entry {
        component: component.clone(),
        enabled: true,
        ..Default::default()
    };
    let mut app = registering(root.path(), &entry);
    until(&mut app, "the mod list is applied", |app| {
        !app.world().resource::<Watcher>().preparing()
    });
    let manifest: Manifest = serde_json::from_value(serde_json::json!({
        "slug": "fixture-mod", "version": "1.0.0", "sha256": "00", "bytes": 1, "grants": {},
        "approved_at": 1, "client_revision": "fixture", "policy": "fixture",
        "publication": "manual"
    }))
    .unwrap();
    let authorized =
        |expires_at| Guard::authorized(component.clone(), "11", manifest.clone(), expires_at);
    // The worker has no signed evidence to admit a release with, so its host is installed here
    // and only the frame's own authority check sees the release.
    app.world_mut().resource_mut::<Watcher>().marketplace = Arc::new(authorized(u64::MAX));
    app.insert_resource(ModRuntime::new(
        load(&guest, hud(), 0),
        HostMetadata {
            registration: Some(RegisteredHost {
                entry,
                identity: [0; 32],
            }),
            ..HostMetadata::environment(0)
        },
    ));
    assert_idles(&mut app, "a current release");
    assert!(retained(&app).mod_label_passes().is_some());

    let expired = authorized(1);
    // Moves the snapshot's revision past the current release's, as a live refresh would.
    expired.hold("another release");
    app.world_mut().resource_mut::<Watcher>().marketplace = Arc::new(expired);
    assert_eq!(frame(&mut app), (true, true));
    assert!(retained(&app).mod_label_passes().is_none());
    assert_idles(&mut app, "an expired release");
}

/// Refreshing a watched mod that has no panel keeps the panel a packet session published.
#[test]
fn an_idle_watched_mod_keeps_a_packet_sessions_panel() {
    let mut watched = watch(&label_guest(""), hud());
    let app = &mut watched.app;
    let panel: ui::mod_panel::Panel = serde_json::from_value(serde_json::json!({
        "controls": [], "surface": {"screen": "fixture.root",
            "document": r#"{"namespace":"fixture","root":{"type":"panel"}}"#}
    }))
    .unwrap();
    // Publishing reports a change unless the session's panel is still the retained one.
    let publish = |app: &mut App| {
        let mut presentation = app.world_mut().resource_mut::<UiPresentationResource>();
        let owner = mod_ui::PanelUiOwner::PacketSession(1);
        presentation.mod_ui_mut().set_mod_panel(owner, Some(&panel))
    };
    assert_eq!(publish(app), Ok(true));
    assert_idles(app, "a packet session's panel");
    assert_eq!(publish(app), Ok(false));
}

/// Import and grant must belong to the same active component.
#[test]
fn actor_details_require_a_matching_granted_import() {
    use crate::modding::presentation_facts::Readers;
    use mod_host::module_observations::ActorImports;
    let (name, version) = package();
    let effects = format!(
        r#"(component
        (import "{name}/player-state@{version}" (instance
          (type $e (record (field "effect-id" u8) (field "ambient" bool)))
          (export "actor-effect" (type $effect (eq $e)))
          (export "read-actor-effects" (func (param "runtime-ids" (list u64))
            (result (result (list (option (list $effect))) (error string)))))))
        (core module $m (func (export "init")) (func (export "frame") unreachable))
        (core instance $i (instantiate $m))
        (func (export "init") (canon lift (core func $i "init")))
        (func (export "frame") (canon lift (core func $i "frame"))))"#
    );
    let players = ModGrants {
        players: true,
        ..Default::default()
    };
    let unrelated = load(&label_guest(""), players, 1);
    let denied = load(&effects, ModGrants::default(), 1);
    let mut hosts = ModHosts::new(unrelated, vec![denied]);
    assert!(Readers::active(&hosts).details == Default::default());
    let granted = load(
        &effects,
        ModGrants {
            entities: true,
            ..Default::default()
        },
        1,
    );
    *hosts.host_mut(1) = granted;
    let reads = Readers::active(&hosts).details;
    assert!(reads.players == ActorImports::default());
    assert!(reads.entities.effects && !reads.entities.equipment);
    assert!(hosts.host_mut(1).frame(false).is_err());
    assert!(!hosts.host(1).is_active());
    assert!(Readers::active(&hosts).details == Default::default());
}

/// Reads one remote player's effects in `data-changed` and in `frame`. Its label is each callback's
/// last answer, in that order: "Y" for a present actor and "N" for an absent one. `event` runs
/// at the start of `data-changed`.
fn effects_guest(event: &str) -> String {
    let (name, version) = package();
    format!(
        r#"(component
  (import "{name}/hud@{version}" (instance $hud
    (export "set-label" (func (param "text" string) (result (result (error string)))))))
  (import "{name}/player-state@{version}" (instance $player-state
    (type $e (record (field "effect-id" u8) (field "ambient" bool)))
    (export "actor-effect" (type $effect (eq $e)))
    (export "read-actor-effects" (func (param "runtime-ids" (list u64))
      (result (result (list (option (list $effect))) (error string)))))))
  (type $sources (enum "items" "recipes"))
  (export $source "data-source" (type $sources))
  (alias export $hud "set-label" (func $set-label))
  (alias export $player-state "read-actor-effects" (func $read))
  (core module $memory-module
    (memory (export "memory") 1)
    (global $next (mut i32) (i32.const 4096))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $old i32)
      global.get $next local.get 2 i32.add i32.const 1 i32.sub
      i32.const 0 local.get 2 i32.sub i32.and local.tee $old
      local.get 3 i32.add global.set $next local.get $old))
  (core instance $mem (instantiate $memory-module))
  (alias core export $mem "memory" (core memory $memory))
  (alias core export $mem "realloc" (core func $realloc))
  (core func $lower-label (canon lower (func $set-label) (memory $memory) (realloc $realloc)))
  (core func $lower-read (canon lower (func $read) (memory $memory) (realloc $realloc)))
  (core module $code
    (import "host" "label" (func $label (param i32 i32 i32)))
    (import "host" "read" (func $read (param i32 i32 i32)))
    (import "host" "memory" (memory 1))
    (data (i32.const 1024) "NN")
    (func $answer (param $at i32)
      i32.const 512 i64.const 2 i64.store
      i32.const 512 i32.const 1 i32.const 256 call $read
      i32.const 256 i32.load8_u if unreachable end
      local.get $at i32.const 89 i32.const 78
      i32.const 260 i32.load i32.load8_u select i32.store8)
    (func (export "init"))
    (func (export "data-changed") (param i32 i32) {event} i32.const 1024 call $answer)
    (func (export "frame")
      i32.const 1025 call $answer
      i32.const 1024 i32.const 2 i32.const 256 call $label))
  (core instance $host
    (export "label" (func $lower-label))
    (export "read" (func $lower-read))
    (export "memory" (memory $memory)))
  (core instance $run (instantiate $code (with "host" (instance $host))))
  (func (export "init") (canon lift (core func $run "init")))
  (func (export "frame") (canon lift (core func $run "frame")))
  (func (export "data-changed") (param "sources" (list $source))
    (canon lift (core func $run "data-changed") (memory $memory) (realloc $realloc))))"#
    )
}

/// Runs a package of `effects_guest`, which may own the screens, beside a player with effects.
/// The first frame delivers the session's data. Without `address` only the socket directory is
/// known, as `--socket-dir` connects.
fn effects_app(event: &str, screen: bool, address: Option<&str>) -> App {
    use sha2::{Digest, Sha256};
    let mut stream = WorldStream::new(protocol::WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    });
    stream
        .submit(
            1,
            protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(protocol::ActorSpawnEvent {
                dimension: 0,
                unique_id: 2,
                runtime_id: 2,
                kind: protocol::ActorKind::Player {
                    uuid: [2; 16],
                    username: "fixture".into(),
                },
                position: [0.; 3],
                velocity: [0.; 3],
                pitch: 0.,
                yaw: 0.,
                head_yaw: 0.,
                body_yaw: 0.,
                held_item: Default::default(),
                metadata: [protocol::ActorMetadata {
                    key: protocol_ids::ActorDataKey::VisibleMobEffects.wire_value(),
                    value: protocol::ActorMetadataValue::Long(3),
                }]
                .into(),
                attributes: [].into(),
                properties: [].into(),
                links: [].into(),
            })),
        )
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let component = wat::parse_str(effects_guest(event)).unwrap();
    let hash: String = Sha256::digest(&component)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    std::fs::write(dir.path().join("mod.wasm"), component).unwrap();
    std::fs::write(
        dir.path().join(mod_host::package::MANIFEST),
        format!(
            "id = \"effects\"\nversion = \"0.1.0\"\napi = \"0.1\"\n\
             permissions = [\"screen\", \"items\"]\n[files]\n\"mod.wasm\" = \"{hash}\"\n"
        ),
    )
    .unwrap();
    let connection = stream.authority().actor_session_id();
    let host = ModHost::prepare_package_in_session(
        dir.path(),
        mod_host::package::Package::read(dir.path()).unwrap(),
        ModGrants {
            players: true,
            items: true,
            screen,
            ..hud()
        },
        None,
        Some(mod_api::drawing::DrawingSession {
            connection,
            permissions: session_permissions(connection),
            ..Default::default()
        }),
    )
    .unwrap();
    let mut app = app_with(host, Some(stream));
    app.insert_resource(crate::session::SessionController::default().with_address(address));
    app
}

/// A session without a destination identity still has admitted actors.
#[test]
fn actor_reads_need_no_destination_identity() {
    let mut app = effects_app("", false, None);
    let identified = |gameplay: GameplayContext, ui: Res<UiRuntimeResource>| {
        gameplay.world_observation(&ui).is_some()
    };
    assert!(!app.world_mut().run_system_once(identified).unwrap());
    app.update();
    assert_eq!(label(&mut app).as_deref(), Some("YY"));
}

/// A socket-only session can present a body even though it cannot identify the destination.
#[test]
fn actor_bones_follow_the_live_session_without_a_destination_identity() {
    use crate::modding::{actor_bones::Publication, actor_details::FrameActors};
    let mut app = effects_app("", false, None);
    let observe =
        |gameplay: GameplayContext, ui: Res<UiRuntimeResource>, runtime: Res<ModRuntime>| {
            assert!(gameplay.world_observation(&ui).is_none());
            let world = gameplay.live_actors(&ui).unwrap();
            let mut drawn = Publication::drawn_body(world, 2);
            let mut observer = Default::default();
            let actors = FrameActors::new(&mut observer, Some(world), Some(&mut drawn));
            let rows = actors.finish(&runtime.hosts);
            assert!(rows.actor_bones.unwrap().contains_key(&2));
            let mut stale = Publication::drawn_body(world, 2);
            let actors = FrameActors::new(&mut observer, None, Some(&mut stale));
            assert!(actors.finish(&runtime.hosts).actor_bones.is_none());
            assert!(stale.take(Some(world)).is_none());
        };
    app.world_mut().run_system_once(observe).unwrap();
}

/// Event callbacks run before the frame's observations, for the screen owner and other packages.
#[test]
fn event_callbacks_read_the_current_actors() {
    for screen in [false, true] {
        let mut app = effects_app("", screen, Some("play.example.test"));
        app.update();
        assert_eq!(label(&mut app).as_deref(), Some("YY"), "screen: {screen}");
    }
}

/// The only reader stops in an event callback, so neither this frame nor a later event captures.
#[test]
fn a_reader_stopped_by_an_event_leaves_no_actor_capture() {
    use crate::modding::actor_details::FrameActors;
    for screen in [false, true] {
        let mut app = effects_app("unreachable", screen, Some("play.example.test"));
        // A capture retains the item registry generation it projected.
        let generation = {
            let world = app.world().resource::<session_world::ClientWorld>();
            let authority = world.stream().unwrap().authority();
            Arc::clone(authority.item_presentation_generation())
        };
        let retained = Arc::strong_count(&generation);
        app.world_mut().run_system_cached(drive_mod).unwrap();
        let mut runtime = app.world_mut().remove_resource::<ModRuntime>().unwrap();
        assert!(!runtime.hosts.host(0).is_active());
        assert_eq!(Arc::strong_count(&generation), retained);

        let world = app.world().resource::<session_world::ClientWorld>();
        let mut observer = Default::default();
        let mut actors = FrameActors::new(
            &mut observer,
            Some(world.stream().unwrap().authority()),
            None,
        );
        actors.observe(&mut runtime.hosts, 0).unwrap();
        assert_eq!(Arc::strong_count(&generation), retained);
    }
}

//! Slot reads through the real presentation and screen ownership.

use super::*;
use crate::modding::registration::HostMetadata;
use mod_host::ScreenCells;
use protocol::{ContainerIdentity, InventoryEvent};

/// A standalone guest whose frame traps, stopping it, unless it reads a slot snapshot.
const READER: &str = r#"(component
  (import "cinnabar:extension/screen@0.1.0" (instance $screen
    (type $r (record (field "x" f64) (field "y" f64) (field "width" f64) (field "height" f64)))
    (export "rect" (type $rect (eq $r)))
    (type $c (record (field "collection" string) (field "index" u32) (field "bounds" $rect)
      (field "press" (tuple f64 f64))))
    (export "cell" (type $cell (eq $c)))
    (export "cells" (func (result (option (list $cell)))))))
  (alias export $screen "cells" (func $cells))
  (core module $memory-module
    (memory (export "memory") 2)
    (global $next (mut i32) (i32.const 1024))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) (local $at i32)
      (local.set $at (i32.and (i32.add (global.get $next) (i32.const 7)) (i32.const -8)))
      (global.set $next (i32.add (local.get $at) (local.get 3)))
      (local.get $at)))
  (core instance $mem (instantiate $memory-module))
  (alias core export $mem "memory" (core memory $memory))
  (alias core export $mem "realloc" (core func $realloc))
  (core func $lower (canon lower (func $cells) (memory $memory) (realloc $realloc)))
  (core module $code
    (import "host" "cells" (func $cells (param i32)))
    (import "host" "memory" (memory 1))
    (func (export "init"))
    (func (export "frame")
      (call $cells (i32.const 0))
      (if (i32.eqz (i32.load8_u (i32.const 0))) (then unreachable))))
  (core instance $host
    (export "cells" (func $lower))
    (export "memory" (memory $memory)))
  (core instance $run (instantiate $code (with "host" (instance $host))))
  (func (export "init") (canon lift (core func $run "init")))
  (func (export "frame") (canon lift (core func $run "frame"))))"#;

/// Loads the reader as a component without a package.
fn reader(dir: &std::path::Path) -> ModHost {
    let grants = mod_host::ModGrants {
        screen: true,
        ..Default::default()
    };
    ModHost::load_snapshot_with_grants(&dir.join("reader.wat"), READER.as_bytes(), grants).unwrap()
}

/// Draws the open container with no mod's screens over it; false without the UI fixture.
fn draw_container(app: &mut App, size: [u32; 2]) -> bool {
    if app
        .world()
        .resource::<UiPresentationResource>()
        .engine_container_frame()
        .is_none()
    {
        let Some(presentation) = client_ui::test_support::engine_presentation() else {
            eprintln!(
                "skipping {}: missing installed UI carrier (make assets)",
                std::thread::current().name().unwrap_or("screen cell test")
            );
            return false;
        };
        app.insert_resource(UiPresentationResource(Box::new(presentation)));
    }
    app.world_mut()
        .resource_scope(|world, mut presentation: Mut<UiPresentationResource>| {
            presentation
                .build(
                    world.resource::<client_state::PlayerRuntime>(),
                    world.resource::<UiRuntimeResource>(),
                    0,
                    size,
                    ui::DpiScale::new(1.0).unwrap(),
                )
                .unwrap();
        });
    true
}

/// Delivers one frame of the screens, then runs the guest's frame, which stops it on a trap.
fn drive_reader(
    mut runtime: ResMut<ModRuntime>,
    player: Res<client_state::PlayerRuntime>,
    ui: Res<UiRuntimeResource>,
    mut presentation: ResMut<UiPresentationResource>,
    mut input: ScreenInput,
) {
    drive(
        &mut runtime,
        &mut FrameActors::new(&mut Default::default(), None, None),
        &player,
        &ui,
        &mut presentation,
        None,
        None,
        true,
        &mut input,
    );
    let host = runtime.hosts.host_mut(0);
    assert_eq!(host.frame(false).is_ok(), host.is_active());
}

#[test]
fn a_standalone_component_reads_slots_until_the_container_closes() {
    let (mut app, _) = input_app();
    if !draw_container(&mut app, [1280, 720]) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let host = reader(dir.path());
    assert!(host.package().is_none());
    app.insert_resource(ModRuntime::new(host, HostMetadata::environment(0)))
        .add_systems(Update, drive_reader);
    let active = |app: &App| {
        app.world()
            .resource::<ModRuntime>()
            .hosts
            .host(0)
            .is_active()
    };
    app.update();
    assert!(active(&app), "the open container's slots are read");
    app.world_mut()
        .resource_scope(|world, mut ui: Mut<UiRuntimeResource>| {
            ui.toggle_inventory(
                &mut world.resource_mut::<client_state::PlayerRuntime>(),
                None,
            );
            assert!(!ui.inventory_open());
        });
    app.update();
    assert!(!active(&app), "a closed container leaves nothing to read");
}

#[test]
fn a_reader_keeps_its_slots_when_another_mod_takes_the_screens() {
    let dir = tempfile::tempdir().unwrap();
    let mut runtime = ModRuntime::new(reader(dir.path()), HostMetadata::environment(0));
    let host = runtime.hosts.host_mut(0);
    host.set_screen_cells(Some(ScreenCells::default()));
    runtime.screens.owner = Some(0);
    set_owner(
        &mut runtime,
        &mut FrameActors::new(&mut Default::default(), None, None),
        None,
    );
    let host = runtime.hosts.host_mut(0);
    host.frame(false).unwrap();
    assert!(host.is_active());
}

#[test]
fn screen_cells_are_absent_without_a_screen_and_empty_under_a_view() {
    let mut state = ScreenState::default();
    let (mut app, _) = input_app();
    let presentation = app.world().resource::<UiPresentationResource>();
    assert_eq!(state.screen_cells(presentation, None), None);
    if !draw_view(&mut app) {
        return;
    }
    let presentation = app.world().resource::<UiPresentationResource>();
    let current = presentation
        .mod_ui()
        .mod_screen_layout()
        .unwrap()
        .screen
        .as_str();
    assert_eq!(state.screen_cells(presentation, None), None);
    assert_eq!(
        state.screen_cells(presentation, Some(current)),
        Some(mod_host::ScreenCells::default())
    );
    assert!(state.cells.is_none());
}

/// Smelting progress lays the furnace out afresh without moving a slot.
#[test]
fn furnace_progress_reuses_the_slot_snapshot() {
    let (mut app, _) = input_app();
    app.world_mut()
        .resource_scope(|world, mut ui: Mut<UiRuntimeResource>| {
            let mut player = world.resource_mut::<client_state::PlayerRuntime>();
            ui.toggle_inventory(&mut player, None);
            let open = InventoryEvent::Open(protocol::ContainerOpenEvent {
                container: ContainerIdentity::window(7),
                window_type: protocol::WINDOW_TYPE_FURNACE,
                position: [0, 64, 0],
                runtime_entity_id: -1,
            });
            ui.enqueue_inventory_event(&mut player, 1, 1, open).unwrap();
            ui.drain_pending_inventory(&mut player);
        });
    let progress = |app: &mut App, value| {
        app.world_mut()
            .resource_scope(|world, mut ui: Mut<UiRuntimeResource>| {
                let mut player = world.resource_mut::<client_state::PlayerRuntime>();
                for property in 0..4 {
                    ui.inventory_ledger_mut(&mut player)
                        .apply(&InventoryEvent::Data(protocol::ContainerDataEvent {
                            container: ContainerIdentity::window(7),
                            property,
                            value,
                        }));
                }
            });
    };
    let read = |app: &App, state: &mut ScreenState| {
        let presentation = app.world().resource::<UiPresentationResource>();
        let (frame, layout) = presentation.engine_container_projection().unwrap();
        let rows = state.screen_cells(presentation, Some(layout.screen().0));
        (Arc::clone(&frame.hits), rows.unwrap())
    };
    let mut state = ScreenState::default();
    progress(&mut app, 40);
    // The second build settles the layout the first one's input feeds back into.
    for _ in 0..2 {
        if !draw_container(&mut app, [1280, 720]) {
            return;
        }
    }
    let (before, rows) = read(&app, &mut state);
    assert_ne!(rows, ScreenCells::default());
    // A marker in the cache shows whether the next read collects the slots again.
    state.cells.as_mut().unwrap().rows = Some(ScreenCells::default());
    progress(&mut app, 90);
    assert!(draw_container(&mut app, [1280, 720]));
    let (after, reused) = read(&app, &mut state);
    assert!(!Arc::ptr_eq(&before, &after), "progress lays out afresh");
    assert_eq!(reused, ScreenCells::default());
    assert!(draw_container(&mut app, [1000, 700]));
    assert_ne!(read(&app, &mut state).1, ScreenCells::default());
}

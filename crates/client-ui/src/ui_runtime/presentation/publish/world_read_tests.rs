use super::*;
use world::{BlockEntityKey, BlockEntityNbt, NbtCompound, NbtValue};

const STATION: [i32; 3] = [-17, 64, -1];

/// Creates an admitted world owner with no streaming workers.
fn world() -> client_world::WorldAuthority {
    client_world::WorldAuthority::new(
        protocol::WorldBootstrap {
            local_player_unique_id: 11,
            local_player_runtime_id: 42,
            dimension: 0,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        },
        Arc::new(assets::RuntimeAssets::diagnostic()),
        None,
        [0.0; 3],
        None,
    )
}

/// Admits a station window at a negative global block position before frame capture.
fn open(window_type: i8) -> (player_state::PlayerState, UiRuntime) {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    runtime
        .enqueue_inventory_event(
            &mut player,
            1,
            1,
            protocol::InventoryEvent::Open(protocol::ContainerOpenEvent {
                container: protocol::ContainerIdentity::window(7),
                window_type,
                position: STATION,
                runtime_entity_id: -1,
            }),
        )
        .unwrap();
    runtime.drain_pending_inventory(&mut player);
    assert!(runtime.inventory_open());
    (player, runtime)
}

/// Commits an original typed NBT fixture at the open station's position.
fn commit(world: &mut client_world::WorldAuthority, root: &NbtCompound) {
    let bytes = root.encode_root().unwrap();
    let nbt = BlockEntityNbt::decode_prefix(&bytes).unwrap().0;
    let [x, y, z] = STATION;
    world
        .commit_block_entity_update(BlockEntityKey::new(0, x, y, z), nbt)
        .unwrap();
}

/// The item's pages and the lectern's saved spread are separate NBT fields.
fn lectern(spread: i32, texts: &[&str]) -> NbtCompound {
    let pages = texts
        .iter()
        .map(|&text| {
            let mut page = NbtCompound::default();
            page.insert("text", NbtValue::String(text.into()));
            NbtValue::Compound(page)
        })
        .collect();
    let mut tag = NbtCompound::default();
    tag.insert("pages", NbtValue::List(pages));
    let mut book = NbtCompound::default();
    book.insert("tag", NbtValue::Compound(tag));
    let mut root = NbtCompound::default();
    root.insert("hasBook", NbtValue::Byte(1));
    root.insert("book", NbtValue::Compound(book));
    root.insert("page", NbtValue::Int(spread));
    root
}

/// Observes the open window without constructing a HUD frame.
fn observe(
    player: &player_state::PlayerState,
    runtime: &mut UiRuntime,
    world: &client_world::WorldAuthority,
) -> bool {
    observations::open_lectern(player, runtime, Some(world.inventory_ui()))
}

#[test]
fn inventory_world_read_opens_lectern_before_same_frame_screen_and_title_capture() {
    let mut world = world();
    let mut root = lectern(1, &["First", "Second", "Third"]);
    root.insert("CustomName", NbtValue::String("Current title".into()));
    root.insert("totalPages", NbtValue::Int(99));
    commit(&mut world, &root);
    let (player, mut runtime) = open(protocol::WINDOW_TYPE_LECTERN);
    let mut presentation =
        UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    capture_hud_frame(
        &player,
        &mut runtime,
        &mut presentation,
        Some(world.inventory_ui()),
        true,
        0,
        Default::default(),
    );
    let state = runtime
        .screen_state()
        .book
        .as_ref()
        .expect("book opens during capture");
    assert_eq!(state.spread(), 2);
    assert_eq!(state.pages[state.page], "Third");
    assert_eq!(
        inventory_pointer::InventoryScreen::of_runtime(&player, &runtime),
        inventory_pointer::InventoryScreen::Book
    );
    assert_eq!(
        presentation.hud_frame().window_text.custom_title.as_deref(),
        Some("Current title")
    );
    assert!(!runtime.has_client_packet());
    assert!(runtime.commit_book(false));
    assert_eq!(
        runtime.take_client_packet(),
        Some(protocol::lectern_update_packet(1, 3, STATION))
    );
    assert!(!runtime.has_client_packet());
}

#[test]
fn lectern_close_writes_the_low_bytes_of_the_saved_spread_and_actual_page_count() {
    for (spread, pages, expected) in [
        (99, ["Only"].as_slice(), (99, 1)),
        (0, [].as_slice(), (0, 0)),
        (256, [""; 257].as_slice(), (0, 1)),
    ] {
        let mut world = world();
        commit(&mut world, &lectern(spread, pages));
        let (player, mut runtime) = open(protocol::WINDOW_TYPE_LECTERN);
        assert!(observe(&player, &mut runtime, &world));
        let state = runtime.screen_state().book.as_ref().unwrap();
        assert_eq!(state.spread(), spread as usize * 2);
        assert_eq!(state.pages.len(), pages.len());
        assert!(runtime.commit_book(false));
        assert_eq!(
            runtime.take_client_packet(),
            Some(protocol::lectern_update_packet(
                expected.0, expected.1, STATION
            ))
        );
    }
}

#[test]
fn a_new_lectern_observation_supersedes_local_turns_without_echoing_the_server() {
    let mut world = world();
    let pages = ["First", "Second", "Third", "Fourth", "Fifth"];
    commit(&mut world, &lectern(0, &pages));
    let (mut player, mut runtime) = open(protocol::WINDOW_TYPE_LECTERN);
    assert!(observe(&player, &mut runtime, &world));
    assert!(runtime.book_key(&mut player, semantic_input::KeyboardKey::PageDown));
    assert_eq!(
        runtime.take_client_packet(),
        Some(protocol::lectern_update_packet(1, 5, STATION))
    );
    assert!(!observe(&player, &mut runtime, &world));
    assert_eq!(runtime.screen_state().book.as_ref().unwrap().page, 2);

    commit(&mut world, &lectern(2, &pages));
    assert!(observe(&player, &mut runtime, &world));
    assert_eq!(runtime.screen_state().book.as_ref().unwrap().page, 4);
    assert!(!runtime.has_client_packet());
    assert!(runtime.commit_book(false));
    assert_eq!(
        runtime.take_client_packet(),
        Some(protocol::lectern_update_packet(2, 5, STATION))
    );
}

#[test]
fn an_absent_book_or_invalid_lectern_does_not_send_a_close_update() {
    let mut empty = lectern(0, &["Removed"]);
    empty.insert("hasBook", NbtValue::Byte(0));
    for root in [empty, lectern(-1, &["Invalid"]), NbtCompound::default()] {
        let mut world = world();
        let (player, mut runtime) = open(protocol::WINDOW_TYPE_LECTERN);
        commit(&mut world, &lectern(0, &["Present"]));
        assert!(observe(&player, &mut runtime, &world));
        commit(&mut world, &root);
        assert!(observe(&player, &mut runtime, &world));
        assert!(runtime.screen_state().book.is_none());
        assert!(!runtime.inventory_open());
        assert!(runtime.commit_book(false));
        assert!(!runtime.has_client_packet());
    }
}

#[test]
fn inventory_world_read_keeps_storage_cache_identity_and_retires_it_with_session() {
    let mut world = world();
    let mut root = NbtCompound::default();
    root.insert("id", NbtValue::String("Barrel".into()));
    commit(&mut world, &root);
    let (mut player, mut runtime) = open(protocol::WINDOW_TYPE_CONTAINER);
    observe_storage_block(&mut runtime, &player, Some(world.inventory_ui()));
    let (position, identity) = runtime.session.storage_block.as_ref().unwrap().clone();
    assert_eq!(position, STATION);
    observe_storage_block(&mut runtime, &player, Some(world.inventory_ui()));
    assert!(Arc::ptr_eq(
        &identity,
        &runtime.session.storage_block.as_ref().unwrap().1
    ));
    player.begin_session(2);
    runtime.begin_session(2);
    assert!(runtime.session.storage_block.is_none());
}

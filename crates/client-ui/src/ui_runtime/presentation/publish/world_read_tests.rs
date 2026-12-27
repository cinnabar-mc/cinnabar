use super::*;
use world::{BlockEntityKey, BlockEntityNbt, NbtCompound, NbtValue};

const STATION: [i32; 3] = [-17, 64, -1];
const OPEN_SEQUENCE: u64 = 2;

/// Both world fixtures start in the station's dimension.
fn bootstrap() -> protocol::WorldBootstrap {
    protocol::WorldBootstrap {
        local_player_unique_id: 11,
        local_player_runtime_id: 42,
        dimension: 0,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    }
}

/// Creates an admitted world owner with no streaming workers.
fn world() -> client_world::WorldAuthority {
    client_world::WorldAuthority::new(
        bootstrap(),
        Arc::new(assets::RuntimeAssets::diagnostic()),
        None,
        [0.0; 3],
        None,
    )
}

/// Successive windows deliberately reuse both ID and block position.
fn station_open(window_type: i8) -> protocol::InventoryEvent {
    protocol::InventoryEvent::Open(protocol::ContainerOpenEvent {
        container: protocol::ContainerIdentity::window(7),
        window_type,
        position: STATION,
        runtime_entity_id: -1,
    })
}

/// Admits a station window at a negative global block position before frame capture.
fn open(window_type: i8) -> (player_state::PlayerState, UiRuntime) {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    runtime
        .enqueue_inventory_event(&mut player, 1, OPEN_SEQUENCE, station_open(window_type))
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
fn the_next_lectern_tick_restores_the_saved_spread_without_echoing_it() {
    let pages = ["First", "Second", "Third", "Fourth", "Fifth"];
    for reply in [None, Some(0), Some(2)] {
        let mut world = world();
        commit(&mut world, &lectern(0, &pages));
        let (mut player, mut runtime) = open(protocol::WINDOW_TYPE_LECTERN);
        assert!(runtime.tick_lectern(&mut player, world.inventory_ui(), 10, || OPEN_SEQUENCE));
        assert!(runtime.book_key(&mut player, semantic_input::KeyboardKey::PageDown));
        assert_eq!(
            runtime.take_client_packet(),
            Some(protocol::lectern_update_packet(1, 5, STATION))
        );
        if let Some(spread) = reply {
            commit(&mut world, &lectern(spread, &pages));
        }
        assert!(!observe(&player, &mut runtime, &world));
        assert!(!runtime.tick_lectern(&mut player, world.inventory_ui(), 10, || OPEN_SEQUENCE));
        assert_eq!(runtime.screen_state().book.as_ref().unwrap().page, 2);

        assert!(runtime.tick_lectern(&mut player, world.inventory_ui(), 11, || OPEN_SEQUENCE));
        let saved = reply.unwrap_or(0);
        assert_eq!(
            runtime.screen_state().book.as_ref().unwrap().page,
            saved as usize * 2
        );
        assert!(!runtime.has_client_packet());
        runtime.finish_book(&mut player, false);
        assert_eq!(
            runtime.take_client_packet(),
            Some(protocol::lectern_update_packet(saved as u8, 5, STATION))
        );
        assert!(!runtime.has_client_packet());
        assert!(player.inventory.ledger().pending_batch().unwrap().is_none());
    }
}

#[test]
fn a_lectern_waits_for_book_data_queued_before_the_window_open() {
    let mut stream = chunk_pipeline::WorldStream::new(bootstrap());
    stream
        .submit(
            OPEN_SEQUENCE - 1,
            protocol::WorldEvent::BlockEntityUpdate(protocol::BlockEntityUpdateEvent {
                dimension: 0,
                position: STATION,
                nbt: lectern(1, &["First", "Second", "Third"])
                    .encode_root()
                    .unwrap(),
            }),
        )
        .unwrap();
    let (mut player, mut runtime) = open(protocol::WINDOW_TYPE_LECTERN);
    stream.commit(OPEN_SEQUENCE).unwrap();
    assert!(stream.committed_sequence() < OPEN_SEQUENCE);
    assert!(
        !runtime.tick_lectern(&mut player, stream.authority().inventory_ui(), 1, || {
            stream.committed_sequence()
        })
    );
    assert!(!observe(&player, &mut runtime, stream.authority()));
    assert!(runtime.inventory_open());
    assert!(runtime.screen_state().book.is_none());
    assert!(!runtime.has_client_packet());

    test_time::eventually("lectern block entity committed", || {
        stream.poll([0.0; 3], 0);
        assert!(stream.take_fatal_error().is_none());
        stream.committed_sequence() >= OPEN_SEQUENCE
    });
    assert!(
        runtime.tick_lectern(&mut player, stream.authority().inventory_ui(), 2, || {
            stream.committed_sequence()
        })
    );
    let book = runtime.screen_state().book.as_ref().unwrap();
    assert_eq!(book.page, 2);
    assert_eq!(book.pages[book.page], "Third");
    assert!(!runtime.has_client_packet());
    runtime.finish_book(&mut player, false);
    assert_eq!(
        runtime.take_client_packet(),
        Some(protocol::lectern_update_packet(1, 3, STATION))
    );
}

#[test]
fn a_missing_lectern_retires_at_the_open_sequence_even_with_later_inventory_traffic() {
    let world = world();
    let (mut player, mut runtime) = open(protocol::WINDOW_TYPE_LECTERN);
    runtime
        .enqueue_inventory_event(
            &mut player,
            1,
            OPEN_SEQUENCE + 1,
            protocol::InventoryEvent::Options(protocol::InventoryOptions::default()),
        )
        .unwrap();
    assert!(runtime.drain_pending_inventory(&mut player));
    assert!(!runtime.tick_lectern(&mut player, world.inventory_ui(), 1, || OPEN_SEQUENCE - 1));
    assert!(runtime.inventory_open());
    assert!(runtime.tick_lectern(&mut player, world.inventory_ui(), 1, || OPEN_SEQUENCE));
    assert!(!runtime.inventory_open());
    assert_eq!(player.inventory.ledger().window_kind(), None);
    assert!(player.inventory.ledger().pending_batch().unwrap().is_none());
    assert!(!runtime.has_client_packet());
}

#[test]
fn a_replacement_lectern_at_the_same_position_waits_for_its_own_book() {
    let mut world = world();
    let (mut player, mut runtime) = open(protocol::WINDOW_TYPE_LECTERN);
    commit(&mut world, &lectern(0, &["Old"]));
    assert!(runtime.tick_lectern(&mut player, world.inventory_ui(), 1, || OPEN_SEQUENCE));
    commit(&mut world, &NbtCompound::default());
    let replacement = OPEN_SEQUENCE + 3;
    runtime
        .enqueue_inventory_event(
            &mut player,
            1,
            replacement,
            station_open(protocol::WINDOW_TYPE_LECTERN),
        )
        .unwrap();
    assert!(runtime.drain_pending_inventory(&mut player));
    assert!(runtime.tick_lectern(&mut player, world.inventory_ui(), 1, || replacement - 1));
    assert!(runtime.inventory_open());
    assert!(runtime.screen_state().book.is_none());
    commit(&mut world, &lectern(0, &["New"]));
    assert!(runtime.tick_lectern(&mut player, world.inventory_ui(), 2, || replacement));
    assert_eq!(runtime.screen_state().book.as_ref().unwrap().pages, ["New"]);
    assert!(!runtime.has_client_packet());
}

#[test]
fn an_invalid_lectern_retires_its_window_even_before_the_first_page_opens() {
    let mut empty = lectern(0, &["Removed"]);
    empty.insert("hasBook", NbtValue::Byte(0));
    for root in [empty, lectern(-1, &["Invalid"]), NbtCompound::default()] {
        for opened in [false, true] {
            let mut world = world();
            let (mut player, mut runtime) = open(protocol::WINDOW_TYPE_LECTERN);
            let before_open = OPEN_SEQUENCE - 1;
            if opened {
                commit(&mut world, &lectern(0, &["Present"]));
                assert!(runtime.tick_lectern(&mut player, world.inventory_ui(), 1, || before_open));
                assert!(runtime.screen_state().book.is_some());
            }
            commit(&mut world, &root);
            if !opened {
                assert!(
                    !runtime.tick_lectern(&mut player, world.inventory_ui(), 2, || before_open)
                );
                assert!(runtime.inventory_open());
            }
            let committed = if opened { before_open } else { OPEN_SEQUENCE };
            assert!(runtime.tick_lectern(&mut player, world.inventory_ui(), 2, || committed));
            assert!(runtime.screen_state().book.is_none());
            assert!(!runtime.inventory_open());
            assert_eq!(player.inventory.ledger().window_kind(), None);
            assert!(player.inventory.ledger().pending_batch().unwrap().is_none());
            assert!(!runtime.has_client_packet());

            runtime
                .enqueue_inventory_event(
                    &mut player,
                    1,
                    OPEN_SEQUENCE + 1,
                    protocol::InventoryEvent::Options(protocol::InventoryOptions::default()),
                )
                .unwrap();
            assert!(runtime.drain_pending_inventory(&mut player));
            assert!(!runtime.inventory_open());
            assert!(!runtime.has_client_packet());
        }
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

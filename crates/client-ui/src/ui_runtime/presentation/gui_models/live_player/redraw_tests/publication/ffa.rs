//! An FFA fight publishes its HUD without building it between state changes: the player turns on
//! every rendered frame, sprints and sneaks, and the labels a hit shows wait to fade.

use serde_json::{Value, json};
use ui_screens::hud_renderers::LocatorView;

use super::*;
use crate::ui_runtime::{
    SequencedUiEvent,
    presentation::{ItemIconFrames, capture_hud_frame},
};

const RENDER_HZ: u64 = 300;
const TICK_MILLIS: u64 = 50;
/// Milliseconds each label stays before it fades.
const ITEM_NAME_WAIT: u64 = 1_500;
const ACTIONBAR_WAIT: u64 = 2_000;
const CHAT_WAIT: u64 = 10_000;
const FADE: u64 = 500;
/// The labels a hit shows, by control name.
const LABELS: [&str; 3] = ["ffa_item_name", "ffa_actionbar", "ffa_chat"];
/// Held frames before publication storage is warm: one game tick of them.
const WARM_FRAMES: usize = (RENDER_HZ * TICK_MILLIS / 1_000) as usize;

/// A HUD whose controller factories create one waiting label each, beside the doll when `doll`.
fn hud(doll: bool) -> Value {
    let wait = |millis: u64| {
        let seconds = millis as f64 / 1_000.0;
        json!({"anim_type":"wait","duration":seconds,"next":"@hud.ffa_fade"})
    };
    let row = |name: &str, text: &str, bindings: Value, wait: &str| {
        json!({"type":"panel","size":["100%",10],"controls":[{(name):{
            "type":"label","text":text,"localize":false,"bindings":bindings,"anims":[wait]}}]})
    };
    let created = |factory: &str, id: &str, template: &str| {
        json!({"type":"stack_panel","size":["100%","100%c"],
            "factory":{"name":factory,"control_ids":{(id):template}}})
    };
    let mut controls = vec![
        json!({"item_names":created("item_text_factory", "item_text", "@hud.ffa_item_name_row")}),
        json!({"actionbars":created(
            "hud_actionbar_text_factory", "hud_actionbar_text", "@hud.ffa_actionbar_row")}),
        json!({"chat_lines":created("chat_item_factory", "chat_item", "@hud.ffa_chat_row")}),
    ];
    if doll {
        controls.push(
            json!({"doll":{"type":"custom","renderer":"hud_player_renderer","size":[48,56],
            "anchor_from":"top_left","anchor_to":"top_left","offset":[8,8],
            "bindings":[{"binding_name":"#paper_doll_visible","binding_name_override":"#visible"}]}}),
        );
    }
    let item_name = json!([{"binding_name":"#item_text"}]);
    let [item, actionbar, chat] = LABELS;
    json!({"namespace":"hud",
        "ffa_fade":{"anim_type":"alpha","from":1,"to":0,"duration":FADE as f64 / 1_000.0},
        "ffa_item_name_wait":wait(ITEM_NAME_WAIT),
        "ffa_actionbar_wait":wait(ACTIONBAR_WAIT),
        "ffa_chat_wait":wait(CHAT_WAIT),
        "ffa_item_name_row":row(item, "#item_text", item_name, "@hud.ffa_item_name_wait"),
        "ffa_actionbar_row":row(actionbar, "$actionbar_text", json!([]), "@hud.ffa_actionbar_wait"),
        "ffa_chat_row":row(chat, "gg", json!([]), "@hud.ffa_chat_wait"),
        "hud_screen":{"type":"screen","controls":controls}})
}

/// The overlay the first-person view draws beside the HUD.
fn crosshair() -> Value {
    json!({"namespace":"hud_crosshair","hud_crosshair_screen":{"type":"screen","controls":[
        {"cursor":{"type":"custom","renderer":"cursor_renderer","size":[16,16]}}]}})
}

/// What publishing one frame did.
struct Frame {
    built: bool,
    /// Whether a game tick passed since the last frame.
    ticked: bool,
    published: Option<UiRenderInput>,
    allocations: usize,
}

/// A first-person fighter whose hand the GPU rig draws, with no locator marker in the world.
struct Fight {
    session: Session,
    doll: bool,
    /// Whether survival rows show, which read the game tick.
    survival: bool,
    /// Rendered frames so far, which turn the camera.
    frames: u64,
    tick: u64,
    /// Whether the script changed the UI since the last frame.
    changed: bool,
}

impl Fight {
    /// A fighter holding nothing, with a sword in the first slot and a settled HUD.
    fn new(doll: bool) -> Self {
        let mut session = Session::new();
        session.presentation.set_server_ui_pack(&ServerUiPack {
            ui_layers: vec![vec![
                (
                    "ui/_ui_defs.json".into(),
                    br#"{"ui_defs":["ui/hud_screen.json","ui/ffa_crosshair.json"]}"#.to_vec(),
                ),
                (
                    "ui/hud_screen.json".into(),
                    hud(doll).to_string().into_bytes(),
                ),
                (
                    "ui/ffa_crosshair.json".into(),
                    crosshair().to_string().into_bytes(),
                ),
            ]],
            ..Default::default()
        });
        session.presentation.hud_frame.hand_rig_active = true;
        session
            .runtime
            .publish_inventory_authority(&mut session.player, protocol::InventoryAuthority::Server);
        session
            .runtime
            .publish_local_runtime_id(&mut session.player, 1, 1)
            .unwrap();
        let sword = protocol::vanilla_item_registry()
            .iter()
            .find(|entry| entry.identifier.as_ref() == "minecraft:iron_sword")
            .unwrap()
            .clone();
        let mut slots = vec![protocol::NetworkItemStack::empty(); 36];
        slots[0] = protocol::NetworkItemStack {
            network_id: sword.network_id,
            count: 1,
            ..protocol::NetworkItemStack::empty()
        };
        assert!(
            session
                .stream
                .seed_item_registry(protocol::ItemRegistryEvent {
                    entries: Arc::from([sword]),
                })
        );
        session
            .runtime
            .inventory_ledger_mut(&mut session.player)
            .apply(&protocol::InventoryEvent::Content(
                protocol::InventoryContentEvent {
                    container: protocol::ContainerIdentity::window(0),
                    slots: slots.into(),
                    storage_item: protocol::NetworkItemStack::empty(),
                },
            ));
        session.player.inventory.set_local_selected_slot(1);
        let tick = session.now / TICK_MILLIS;
        let mut fight = Self {
            session,
            doll,
            survival: false,
            frames: 0,
            tick,
            changed: true,
        };
        fight.settle();
        assert_eq!(fight.session.presentation.player_model_drawn(), doll);
        fight
    }

    /// Runs frames until background work lands and one needs no build.
    fn settle(&mut self) {
        test_time::eventually("the FFA HUD settles", || {
            let now = self.session.now + 4;
            !self.frame(now).built && self.session.presentation.menu_artwork_loader.settled()
        });
    }

    /// Prepares and publishes the frame at `now` as the app's UI systems do, deriving whether its
    /// inputs changed from the captures' own reports.
    fn frame(&mut self, now: u64) -> Frame {
        let session = &mut self.session;
        session.now = now;
        self.frames += 1;
        let ticks = now / TICK_MILLIS - self.tick;
        self.tick += ticks;
        let yaw = self.frames as f32 * 1.5;
        let feed = &mut session.feed;
        (feed.yaw, feed.head_yaw) = (yaw, yaw + 5.0);
        feed.pitch = (self.frames % 60) as f32 - 30.0;
        // Combo movement: sprinting broken by a sneak every fourth tick.
        feed.sneaking = self.tick.is_multiple_of(4);
        feed.sprinting = !feed.sneaking;
        feed.position[2] += feed.velocity[2] * ticks as f32;
        session.pose = PlayerPreviewPose::new(feed.yaw, feed.head_yaw, feed.pitch, feed.sneaking);
        session.stream.sync_local_player_pose(&session.feed);
        session
            .stream
            .advance_actor_interpolation_frame(u32::try_from(ticks).unwrap());
        session.presentation.begin_live_capture();
        session
            .presentation
            .capture_hud_player(Some(session.stream.authority().local_player_ui()), false);

        let mut changed = std::mem::take(&mut self.changed) | session.runtime.expire_hud(now);
        let capture = capture_hud_frame(
            &session.player,
            &mut session.runtime,
            &mut session.presentation,
            Some(session.stream.authority().inventory_ui()),
            true,
            now,
            ItemIconFrames::default(),
        );
        changed |= capture.runtime_changed | capture.presentation_changed;
        let (sine, cosine) = yaw.to_radians().sin_cos();
        let view = session.runtime.locator_view(0, || {
            Some(LocatorView {
                forward: [-sine, 0.0, cosine],
                ..Default::default()
            })
        });
        changed |= session.presentation.hud_frame.locator_view != view;
        session.presentation.hud_frame.locator_view = view;

        let before = session.presentation.frames_built();
        let prepared = session.prepared();
        let (published, allocations) = test_alloc::count(|| {
            render_prepared_ui(
                &session.player,
                &mut session.runtime,
                &mut session.presentation,
                prepared,
                if changed {
                    UiRebuildCause::UiRuntime.into()
                } else {
                    Default::default()
                },
            )
            .unwrap()
        });
        Frame {
            built: session.presentation.frames_built() != before,
            ticked: ticks != 0,
            published,
            allocations,
        }
    }

    /// Lands a hit on the next game tick: the fighter swaps to the sword while the server sends an
    /// action bar and a chat line. Returns when, once all three labels show and only wait.
    fn hit(&mut self) -> u64 {
        let now = (self.session.now + 1).next_multiple_of(TICK_MILLIS);
        let session = &mut self.session;
        session.player.inventory.set_local_selected_slot(0);
        session
            .runtime
            .session
            .hud
            .set_actionbar(Arc::from("Combat: 14s"), 1, now);
        session
            .runtime
            .apply(
                &mut session.player,
                SequencedUiEvent {
                    session_id: 1,
                    fifo_sequence: 2,
                    local_millis: now,
                    server_tick: None,
                    event: protocol::UiEvent::Text(protocol::TextEvent {
                        category: protocol::TextCategory::MessageOnly,
                        kind: protocol::TextKind::Chat,
                        needs_translation: false,
                        source: None,
                        message: Arc::from("gg"),
                        parameters: Arc::from([]),
                        xuid: Arc::from(""),
                        platform_chat_id: Arc::from(""),
                        filtered_message: None,
                    }),
                },
            )
            .unwrap();
        self.changed = true;
        assert!(self.frame(now).built, "a hit builds the HUD");
        let nodes = self.session.presentation.hud_draw_nodes();
        for label in LABELS {
            assert!(
                nodes.iter().any(|node| node.name == label),
                "{label} must draw to wait"
            );
        }
        self.settle();
        now
    }

    /// Renders at [`RENDER_HZ`] until `until` and checks that no frame builds, except on a game
    /// tick while survival rows show, or allocates once warm. Returns the frames rendered.
    fn hold(&mut self, until: u64) -> usize {
        let from = self.session.now;
        let (mut held, mut moved) = (0, 0);
        for now in render_times(from).take_while(|now| *now < until) {
            let frame = self.frame(now);
            let (at, doll) = (now - from, self.doll);
            assert!(
                !frame.built || (self.survival && frame.ticked),
                "doll {doll}: the frame {at} ms into the hold built the HUD"
            );
            if !frame.built {
                moved += usize::from(frame.published.is_some());
            }
            if held >= WARM_FRAMES && !self.survival {
                assert_eq!(
                    frame.allocations, 0,
                    "doll {doll}: the frame {at} ms into the hold allocated"
                );
            }
            held += 1;
        }
        assert_eq!(
            moved > 0,
            self.doll,
            "only a drawn doll publishes its poses"
        );
        let shown = self.session.presentation.last_input.clone().unwrap();
        self.session.assert_matches_full_build(&shown, "a held HUD");
        held
    }
}

/// The whole milliseconds of each rendered frame after `from`.
fn render_times(from: u64) -> impl Iterator<Item = u64> {
    (1..).map(move |frame| from + frame * 1_000 / RENDER_HZ)
}

#[test]
fn a_fight_builds_its_hud_only_for_hits_and_wait_ends() {
    for doll in [false, true] {
        let mut fight = Fight::new(doll);
        let hit = fight.hit();
        assert!(fight.hold(hit + ITEM_NAME_WAIT) > 300);
        assert!(
            fight.frame(hit + ITEM_NAME_WAIT).built,
            "the item name's wait ends on time"
        );
        let faded = hit + ACTIONBAR_WAIT + FADE + 2 * TICK_MILLIS;
        for now in (hit + ITEM_NAME_WAIT..=faded).step_by(10) {
            fight.frame(now);
        }
        assert!(fight.hold(faded + 1_000) > 250);
        assert!(!fight.frame(hit + CHAT_WAIT - 1).built);
        assert!(
            fight.frame(hit + CHAT_WAIT).built,
            "the chat line's wait ends on time"
        );
    }
}

/// Health and hunger read the game tick, so only the frame that crosses one may build.
#[test]
fn survival_rows_build_a_fight_hud_on_game_ticks_alone() {
    for doll in [false, true] {
        let mut fight = Fight::new(doll);
        fight.survival = true;
        let session = &mut fight.session;
        session
            .player
            .facts
            .publish_player_game_mode(protocol::PlayerGameMode::Survival);
        let full = ui::BoundedStat::new(20, 20);
        session
            .runtime
            .session
            .hud
            .set_stats(full, full, full, full);
        let anchor = (session.now + 1).next_multiple_of(TICK_MILLIS);
        session.runtime.observe_presentation_tick(1, anchor);
        let hit = fight.hit();
        assert!(fight.hold(hit + ITEM_NAME_WAIT) > 300);
    }
}

/// Verification builds every frame it could have repeated or reposed and compares them.
#[cfg(debug_assertions)]
#[test]
fn held_fight_frames_match_their_builds() {
    for doll in [false, true] {
        let mut fight = Fight::new(doll);
        let hit = fight.hit();
        fight
            .session
            .presentation
            .set_frame_reuse(FrameReuse::Verify);
        // The first six ticks, then the end of the item name's wait.
        for from in [fight.session.now, hit + ITEM_NAME_WAIT - 2 * TICK_MILLIS] {
            for now in render_times(from).take(90) {
                assert!(fight.frame(now).built);
            }
        }
        assert_eq!(fight.session.presentation.frame_reuse_mismatches(), 0);
    }
}

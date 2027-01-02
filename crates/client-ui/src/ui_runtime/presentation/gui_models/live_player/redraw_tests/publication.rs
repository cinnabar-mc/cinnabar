//! Publication moves a drawn doll without building the HUD, and ignores one the HUD leaves out.

use super::*;
use crate::ui_runtime::presentation::{
    FrameReuse, PendingUiPublication, PreviewCapture, ServerUiPack,
    gui_models::atlas,
    player_preview::{PlayerPreviewPose, PreviewHandItem, PreviewTexture},
    render_prepared_ui,
};
use render_model::{UiPublication, UiRebuildCause};

mod ffa;

/// A sprinting player whose HUD publishes as the app's does.
struct Session {
    presentation: UiPresentationRuntime,
    stream: chunk_pipeline::WorldStream,
    player: player_state::PlayerState,
    runtime: UiRuntime,
    feed: client_world::LocalPlayerFeed,
    pose: PlayerPreviewPose,
    skin: Option<Arc<[u8]>>,
    shown: bool,
    hands: bool,
    now: u64,
}

impl Session {
    /// A session showing the doll, settled so that only changes build.
    fn new() -> Self {
        let (mut presentation, stream) = fixture_with_sprinting(true);
        presentation.set_frame_reuse(FrameReuse::Skip);
        presentation.set_preview_cosmetics(&[]);
        // The fixture has no crosshair.
        presentation.hud.hud_frame.first_person = false;
        let icons = assets::encode_icon_catalog([1; 32], &[], &[]).unwrap();
        presentation.images.icon_catalog = Some(Arc::new(
            assets::RuntimeIconCatalog::decode(&icons).unwrap(),
        ));
        presentation.images.icon_refs = Some(Box::new([]));
        let mut player = player_state::PlayerState::new(1);
        player
            .facts
            .publish_player_game_mode(protocol::PlayerGameMode::Creative);
        let mut feed = cape_tests::feed();
        feed.sprinting = true;
        feed.velocity[2] = 0.28;
        let mut session = Self {
            presentation,
            stream,
            player,
            runtime: UiRuntime::new(1),
            feed,
            pose: Default::default(),
            skin: None,
            shown: true,
            hands: false,
            now: 10_000,
        };
        session.sprint();
        session.settle();
        session
    }

    /// Advances the player by one tick and captures its doll.
    fn sprint(&mut self) {
        self.now += 16;
        self.feed.position[2] += self.feed.velocity[2];
        self.stream.sync_local_player_pose(&self.feed);
        self.stream.advance_actor_interpolation_ticks(1);
        self.pose.head_yaw_degrees += 3.0;
        self.presentation.begin_live_capture();
        self.presentation
            .capture_hud_player(Some(self.stream.authority().local_player_ui()), false);
    }

    /// What the app's preparation captures for the frame at `now`.
    fn prepared(&self) -> PendingUiPublication {
        PendingUiPublication {
            inventory: self.runtime.capture_presentation_inventory(&self.player),
            preview: PreviewCapture {
                skin: self.skin.clone(),
                ready: true,
                pose: self.pose,
                shown: self.shown,
                hands: self.hands,
            },
            item_icons: (None, None),
            now_millis: self.now,
            physical_size: [1280, 720],
            dpi_scale: ui::DpiScale::new(1.0).unwrap(),
        }
    }

    /// Publishes a frame, telling publication whether its revisioned inputs held.
    fn render(&mut self, inputs_unchanged: bool) -> Option<UiRenderInput> {
        let prepared = self.prepared();
        render_prepared_ui(
            &self.player,
            &mut self.runtime,
            &mut self.presentation,
            prepared,
            if inputs_unchanged {
                Default::default()
            } else {
                UiRebuildCause::Presentation.into()
            },
        )
        .unwrap()
    }

    /// Publishes a frame whose revisioned inputs held: whether it built, and what it published.
    fn publish(&mut self) -> (bool, Option<UiRenderInput>) {
        let built = self.presentation.frames_built();
        let input = self.render(true);
        (self.presentation.frames_built() != built, input)
    }

    /// Publishes until background work lands and a frame needs no build.
    fn settle(&mut self) {
        test_time::eventually("the HUD settles", || {
            self.now += 16;
            !self.publish().0 && self.presentation.menu.menu_artwork_loader.settled()
        });
    }

    /// Checks `published` is what building the HUD from nothing draws now.
    fn assert_matches_full_build(&mut self, published: &UiRenderInput, what: &str) {
        self.presentation.publication.last_frame = None;
        let full = self.render(false).expect("a changed frame builds");
        assert_eq!(published.models, full.models, "{what}: poses differ");
        assert!(*published == full, "{what}: the frame differs");
    }

    /// Checks the next frame builds the HUD in full, and that moving afterwards needs no build.
    fn assert_builds(&mut self, what: &str) {
        let (built, input) = self.publish();
        assert!(built, "{what} must build the HUD");
        self.assert_matches_full_build(&input.unwrap(), what);
        self.settle();
        self.sprint();
        assert!(!self.publish().0, "{what}: moving afterwards built the HUD");
    }
}

/// A pack that leaves the doll out pays nothing for a moving player, until a reload draws it.
#[test]
fn moving_an_undrawn_doll_repeats_the_hud() {
    let mut session = Session::new();
    session.presentation.set_server_ui_pack(&ServerUiPack {
        ui_layers: vec![vec![
            (
                "ui/_ui_defs.json".into(),
                br#"{"ui_defs":["ui/hud_screen.json"]}"#.to_vec(),
            ),
            (
                "ui/hud_screen.json".into(),
                br#"{"namespace":"hud","hud_screen":{"type":"screen","controls":[
                    {"empty":{"type":"panel","size":[8,8]}}]}}"#
                    .to_vec(),
            ),
        ]],
        ..Default::default()
    });
    session.render(false).expect("a pack change builds");
    assert!(!session.presentation.player_model_drawn());
    session.settle();
    for step in 0..8 {
        session.sprint();
        let (built, input) = session.publish();
        assert!(!built && input.is_none(), "step {step} built the HUD");
    }
    // Each visibility change builds once, which observes whether the HUD draws the doll.
    for shown in [false, true] {
        session.shown = shown;
        assert!(session.publish().0, "shown={shown} builds once");
        session.sprint();
        assert!(!session.publish().0, "shown={shown} then repeats");
    }
    session
        .presentation
        .set_server_ui_pack(&ServerUiPack::default());
    let input = session.render(false).expect("a pack change builds");
    assert!(session.presentation.player_model_drawn());
    assert!(!input.models.is_empty());
}

/// An obfuscated sidebar and the moving doll can update the same retained frame.
#[test]
fn a_glyph_roll_and_a_pose_change_share_one_publication_without_assembly() {
    let mut session = Session::new();
    let hud = serde_json::json!({"namespace":"hud","hud_screen":{"type":"screen","controls":[
        {"doll":{"type":"custom","renderer":"hud_player_renderer","size":[48,56]}},
        {"sidebar":{"type":"label","localize":false,"text":"§kSecret"}}
    ]}});
    session.presentation.set_server_ui_pack(&ServerUiPack {
        ui_layers: vec![vec![
            (
                "ui/_ui_defs.json".into(),
                br#"{"ui_defs":["ui/hud_screen.json"]}"#.to_vec(),
            ),
            ("ui/hud_screen.json".into(), hud.to_string().into_bytes()),
        ]],
        ..Default::default()
    });
    session.render(false).unwrap();
    session.settle();
    assert!(session.presentation.player_model_drawn());
    let emitted = session.presentation.publication.redrawn_nodes;
    session.sprint();
    let (built, input) = session.publish();
    assert!(!built);
    assert!(session.presentation.publication.redrawn_nodes > emitted);
    session.assert_matches_full_build(&input.unwrap(), "simultaneous glyph and pose updates");
}

/// A moving doll publishes new poses over the same draw buffers, as a full build would draw it.
#[test]
fn moving_a_drawn_doll_publishes_poses_without_building_the_hud() {
    let mut session = Session::new();
    let mut scene = UiRenderScene::default();
    let stats = UiRenderStats::default();
    let mut previous = session.presentation.publication.last_input.clone().unwrap();
    scene.publish(previous.clone(), &stats).unwrap();
    for round in 0..3 {
        for step in 0..3 {
            session.sprint();
            let (built, input) = session.publish();
            let input = input.expect("a moved doll publishes");
            assert!(!built, "round {round} step {step} built the HUD");
            assert_eq!(
                session.presentation.last_publication(),
                Some(UiPublication::PoseOnly)
            );
            assert_ne!(input.models, previous.models);
            assert!(input.shares_draw_buffers(&previous));
            assert!(input.revision > previous.revision);
            scene.publish(input.clone(), &stats).unwrap();
            assert_eq!(scene.revision, input.revision);
            previous = input;
        }
        // A doll that held its pose publishes nothing.
        let (built, input) = session.publish();
        assert!(!built && input.is_none());
        assert_eq!(
            session.presentation.last_publication(),
            Some(UiPublication::Repeated)
        );
        session.assert_matches_full_build(&previous, "moved doll");
    }
}

/// Verification builds each moved frame and compares it with the pose-only one.
#[cfg(debug_assertions)]
#[test]
fn verified_doll_poses_match_their_builds() {
    let mut session = Session::new();
    session.presentation.set_frame_reuse(FrameReuse::Verify);
    for _ in 0..6 {
        session.sprint();
        let (built, input) = session.publish();
        assert!(built && input.is_some());
    }
    assert_eq!(session.presentation.frame_reuse_mismatches(), 0);
}

/// Everything about the doll besides its pose still builds the HUD.
#[test]
fn doll_visibility_and_dressing_changes_build_the_hud() {
    let mut session = Session::new();
    for visible in [false, true] {
        session.shown = visible;
        session.presentation.hud.hud_frame.paper_doll_visible = visible;
        session.assert_builds(if visible { "appearing" } else { "disappearing" });
        assert_eq!(session.presentation.player_model_drawn(), visible);
    }

    session.skin = Some(vec![90; 64 * 64 * 4].into());
    session.publish();
    assert_eq!(
        session.presentation.last_publication(),
        Some(UiPublication::Built(UiRebuildCause::PlayerPreview.into()))
    );
    session.skin = Some(vec![91; 64 * 64 * 4].into());
    session.assert_builds("a skin");

    let armor = PreviewTexture {
        rgba: Arc::from([200, 100, 30, 1]),
        width: 1,
        height: 1,
        tint: Some([40, 70, 200]),
    };
    session.presentation.gui_models.sources.textures.insert(
        atlas::key([1, 1], &armor.rgba),
        ui::IconRef {
            color_mask: None,
            page: 0,
            uv: [0, 0, 1, 1],
            glint: false,
        },
    );
    session.presentation.preview.player_preview_gear.armor[0] = Some(armor.clone());
    session.assert_builds("armor");
    session.presentation.preview.player_preview_gear.armor[0] = Some(PreviewTexture {
        tint: Some([200, 40, 70]),
        ..armor
    });
    session.assert_builds("an armor dye");

    session
        .presentation
        .gui_models
        .sources
        .held
        .entry("fixture:held".into())
        .or_default()
        .insert(
            0,
            super::super::super::held::HeldModel::ready(held_sprite()),
        );
    session.presentation.preview.player_preview_gear.hands[0] = Some(PreviewHandItem {
        shield_pattern: None,
        grip: None,
        glint: None,
        identifier: "fixture:held".into(),
        metadata: 0,
        use_animation: Default::default(),
        charged_projectile: Default::default(),
    });
    session.assert_builds("a held item");
    session.presentation.preview.player_preview_gear.hands[0] = None;
    session.assert_builds("an emptied hand");

    let slim = tests::player_catalog_geometry(br#"{"format_version":"1.12.0","minecraft:geometry":[{
        "description":{"identifier":"geometry.test_player","texture_width":64,"texture_height":64},
        "bones":[{"name":"body","pivot":[0,24,0],"cubes":[{"origin":[-3,12,-2],"size":[6,12,4],"uv":[16,16]}]}]}]}"#.to_vec());
    session.stream = tests::player_stream(Arc::clone(&slim), slim);
    session.sprint();
    session.assert_builds("another body");
}

/// Shown hand rasters follow the pitch, which only a build can redraw.
#[test]
fn turning_shown_hands_builds_the_hud() {
    let mut session = Session::new();
    session.hands = true;
    session.assert_builds("shown hands");
    session.pose.pitch_degrees = 30.0;
    session.assert_builds("turned hands");
}

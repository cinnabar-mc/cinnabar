//! Reads of what the server shows the player, from the shared snapshot through the imports.

use super::*;
use crate::{
    ModGrants, WorldObservation,
    display::{Display, DisplayCache},
};
use cinnabar::extension::player_state::Host as _;
use mod_api::MAX_DISPLAY_TEXT_BYTES;
use ui::{BossBarStore, BossColor, BossOverlay, ShownTexts};

/// Shows one styled bar as the `sequence`th boss event.
fn show_bar(bars: &mut BossBarStore, sequence: u64, target_entity_id: i64) {
    bars.apply(
        sequence,
        ui::BossBarEvent {
            target_entity_id,
            action: ui::BossAction::Show,
            title: "Boss".into(),
            filtered_title: "".into(),
            health: 0.25,
            style: ui::BossStyle {
                color: BossColor::RebeccaPurple,
                overlay: BossOverlay::Notched12,
                darken_sky: None,
                create_world_fog: None,
            },
        },
    )
    .unwrap();
}

fn world() -> WorldObservation {
    WorldObservation {
        session: 7,
        world: "example".into(),
        dimension: 0,
        position: (1., 2., 3.),
        alive: true,
        runtime_id: 1,
    }
}

#[test]
fn display_reads_are_frozen_bounded_and_fenced() {
    let mut state = State::new(ModGrants::default(), String::new(), Default::default());
    let world = world();
    let scope = Some((world.session, world.dimension));
    let texts = ShownTexts {
        title: Some("first".into()),
        subtitle: Some("second".into()),
        actionbar: Some("action".into()),
        tip: Some("tip".into()),
        popup: Some("popup".into()),
        jukebox_popup: Some("record".into()),
    };
    let mut bars = BossBarStore::default();
    show_bar(&mut bars, 1, -8);
    let json: Arc<str> = format!("{}é", "a".repeat(mod_api::MAX_OPEN_FORM_BYTES - 1)).into();
    let mut cache = DisplayCache::default();
    let form = Some((7, 42, 9, &json));
    let display = cache
        .capture(scope, texts.clone(), Some(&bars.stacked()), form)
        .unwrap();
    assert!(Arc::ptr_eq(
        &display,
        &cache
            .capture(scope, texts.clone(), Some(&bars.stacked()), form)
            .unwrap()
    ));
    state.player_state.world = Some(world.clone());
    state.player_state.observations.display = Some(display);
    assert!(state.read_display_revision().unwrap().is_err());
    assert!(state.read_display_texts().unwrap().is_err());
    assert!(state.read_boss_bars().unwrap().is_err());
    assert!(state.read_open_form().unwrap().is_err());
    state.grants.player_state = true;
    let mut frozen = state.frame_transaction();
    let revision = frozen.read_display_revision().unwrap().unwrap().unwrap();
    let texts = frozen.read_display_texts().unwrap().unwrap();
    assert_eq!(texts.len(), mod_api::MAX_DISPLAY_TEXTS);
    assert_eq!(texts[1].kind, "subtitle");
    assert_eq!(texts[1].text, "second");
    let rows = frozen.read_boss_bars().unwrap().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].id, rows[0].progress), (-8, 0.25));
    assert_eq!(rows[0].title, "Boss");
    assert_eq!(rows[0].color, "rebecca-purple");
    assert_eq!(rows[0].overlay, "notched-12");
    let open = frozen.read_open_form().unwrap().unwrap().unwrap();
    assert_eq!((open.session, open.form_id, open.revision), (7, 42, 9));
    assert!(open.truncated);
    assert_eq!(open.json.len(), mod_api::MAX_OPEN_FORM_BYTES - 1);
    for _ in 4..mod_api::MAX_DISPLAY_READS {
        frozen.read_display_revision().unwrap().unwrap();
    }
    assert!(frozen.read_open_form().is_err());
    frozen.player_state.begin_callback();
    bars.clear();
    state.player_state.observations.display = cache.capture(
        scope,
        Default::default(),
        Some(&bars.stacked()),
        Some((8, 42, 9, &json)),
    );
    assert_eq!(
        frozen.read_display_revision().unwrap().unwrap(),
        Some(revision)
    );
    drop(frozen);
    assert_ne!(
        state.read_display_revision().unwrap().unwrap(),
        Some(revision)
    );
    assert!(state.read_display_texts().unwrap().unwrap().is_empty());
    assert!(state.read_boss_bars().unwrap().unwrap().is_empty());
    assert!(state.read_open_form().unwrap().unwrap().is_none());
    state.player_state.begin_callback();
    let successful = state.frame_transaction();
    state.player_state.world.as_mut().unwrap().dimension = 1;
    state.accept_frame(successful, true, true, 0);
    assert!(state.read_display_revision().unwrap().unwrap().is_none());
    state.player_state.revoke();
    assert!(state.player_state.observations.display.is_none());
    assert!(
        cache
            .capture(None, Default::default(), Some(&bars.stacked()), form)
            .is_none()
    );
}

/// A popup at the protocol's message limit gains a line break the HUD draws within its bound.
#[test]
fn an_oversized_text_reads_as_a_prefix() {
    for last in ["x", "é"] {
        let body = "x".repeat(MAX_DISPLAY_TEXT_BYTES - last.len());
        let texts = ShownTexts {
            popup: Some(format!("\n{body}{last}").into()),
            ..Default::default()
        };
        let display = DisplayCache::default()
            .capture(Some((7, 0)), texts, None, None)
            .unwrap();
        let rows = display.texts();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, "popup");
        let kept = &body[..MAX_DISPLAY_TEXT_BYTES - "\n".len() - (last.len() - 1)];
        assert!(rows[0].text == format!("\n{kept}"), "{last}");
    }
}

/// The HUD draws only the first bars, so later ones neither show nor change the revision.
#[test]
fn only_the_bars_the_hud_draws_are_read() {
    let mut bars = BossBarStore::default();
    let mut cache = DisplayCache::default();
    let shown = mod_api::MAX_DISPLAY_BARS as i64;
    for id in 0..shown {
        show_bar(&mut bars, id as u64 + 1, id);
    }
    let mut capture = |bars: &BossBarStore| {
        cache
            .capture(
                Some((7, 0)),
                ShownTexts::default(),
                Some(&bars.stacked()),
                None,
            )
            .unwrap()
    };
    let ids = |display: &Display| display.bars().iter().map(|bar| bar.id).collect::<Vec<_>>();
    let full = capture(&bars);
    assert_eq!(ids(&full), (0..shown).collect::<Vec<_>>());
    show_bar(&mut bars, shown as u64 + 1, shown);
    let waiting = capture(&bars);
    assert!(Arc::ptr_eq(&full, &waiting));
    bars.retain_actors(|id| id != 0);
    let moved = capture(&bars);
    assert_eq!(ids(&moved), (1..=shown).collect::<Vec<_>>());
    assert_ne!(moved.revision, full.revision);

    let hidden = cache
        .capture(Some((7, 0)), ShownTexts::default(), None, None)
        .unwrap();
    assert!(hidden.bars().is_empty());
    assert_ne!(hidden.revision, moved.revision);
    let restored = cache
        .capture(
            Some((7, 0)),
            ShownTexts::default(),
            Some(&bars.stacked()),
            None,
        )
        .unwrap();
    assert_eq!(ids(&restored), ids(&moved));
    assert_ne!(restored.revision, hidden.revision);
}

/// Screen events run before the frame observes its world, under the same grant and fence.
#[test]
fn event_callbacks_read_the_display_of_its_own_world_until_the_frame_ends() {
    let shown = (7, 0);
    let elsewhere = (7, 1);
    let display = DisplayCache::default()
        .capture(
            Some(shown),
            ShownTexts {
                title: Some("Arena".into()),
                ..Default::default()
            },
            None,
            None,
        )
        .unwrap();
    let grants = ModGrants {
        player_state: true,
        players: true,
        ..Default::default()
    };
    let mut state = State::new(grants, String::new(), Default::default());
    let poses = Arc::default();
    for (scope, rows) in [(Some(shown), 1), (Some(elsewhere), 0), (None, 0)] {
        state
            .player_state
            .set_event_display(scope, Some(Arc::clone(&display)));
        state
            .player_state
            .set_event_actors(crate::module_observations::ModuleObservations {
                actor_lives: Arc::new(vec![crate::module_observations::ActorLifeObservation {
                    head_available: false,
                    runtime_id: 9,
                    player: true,
                    life: crate::ActorLife {
                        life: 77,
                        dead: false,
                    },
                }]),
                actor_bones: Some(Arc::clone(&poses)),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(state.player_state.observations.actor_lives[0].runtime_id, 9);
        let bones = state.player_state.observations.actor_bones.as_ref();
        assert!(Arc::ptr_eq(bones.unwrap(), &poses));
        assert_eq!(state.read_display_texts().unwrap().unwrap().len(), rows);
        assert_eq!(
            state.read_display_revision().unwrap().unwrap().is_some(),
            rows == 1
        );
    }
    // A deferred lifecycle event is dispatched after module publication and before
    // the player snapshot, even with no destination identity to supply a world.
    state
        .player_state
        .set_event_display(Some(shown), Some(Arc::clone(&display)));
    state
        .player_state
        .set_modules(crate::module_observations::ModuleObservations {
            display: Some(Arc::clone(&display)),
            ..Default::default()
        });
    state.player_state.begin_frame();
    assert_eq!(state.read_display_texts().unwrap().unwrap().len(), 1);
    state.player_state.set_snapshot(None).unwrap();
    assert!(state.read_display_texts().unwrap().unwrap().is_empty());

    state
        .player_state
        .set_event_display(Some(shown), Some(display));
    state.player_state.clear_presentation();
    assert!(state.read_display_texts().unwrap().unwrap().is_empty());
}

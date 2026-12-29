//! Player pictures follow availability, authority and visibility without disturbing controls
//! that draw something else.

use std::sync::Arc;

use render_model::UiTexturePage;
use serde_json::{Value, json};
use ui::mod_panel::Surface;

use super::tests::{Harness, OWNER, publish};
use super::{ActorAuthority, PublishedHudSurface};
use crate::{ModUi, PanelUiOwner};

const OTHER: PanelUiOwner = PanelUiOwner::Environment(1);

/// An always shown image bound to `name`, only when its visibility changes if `conditional`.
fn picture(name: &str, conditional: bool) -> Value {
    let mut binding = json!({"binding_name":name,"binding_name_override":"#texture"});
    if conditional {
        binding["binding_condition"] = "visibility_changed".into();
    }
    json!({"type":"image","texture":"","size":[16,16],"bindings":[binding]})
}

/// A HUD whose root holds `controls`.
fn hud(controls: Value, bindings: Value) -> Arc<Surface> {
    let document = json!({"namespace":"hud","root":{
        "type":"panel","size":["100%","100%"],"controls":controls}});
    let hud: Surface = serde_json::from_value(json!({
        "screen":"hud.root","document":document.to_string(),"bindings":bindings}))
    .unwrap();
    hud.validate_hud().unwrap();
    Arc::new(hud)
}

/// A one-colour face of `side` texels.
fn face(side: u32, shade: u8) -> UiTexturePage {
    UiTexturePage::owned(
        [side; 2],
        [shade, 0, 0, 255].repeat((side * side) as usize).into(),
    )
    .unwrap()
}

/// Paints one HUD frame with `faces` available by runtime ID, returning the images drawn. Every
/// one must sample a face, never the solid white a missing texture draws.
fn paint(harness: &mut Harness, ui: &mut ModUi, faces: &[(u64, &UiTexturePage)]) -> usize {
    ui.set_player_heads(|id| {
        let (_, face) = faces.iter().find(|(listed, _)| *listed == id)?;
        Some(face)
    });
    ui.prepare_player_heads(&harness.engine);
    harness.paint(ui, false);
    let sprites = (harness.nodes.iter())
        .filter(|node| matches!(node.visual(), ui::UiVisual::Sprite { .. }))
        .count();
    let solid = |node: &ui::UiNode| matches!(node.visual(), ui::UiVisual::Solid { .. });
    assert!(!harness.nodes.iter().any(solid), "only faces draw");
    sprites
}

#[test]
fn a_face_joining_leaving_or_resizing_repaints_only_the_controls_that_draw_it() {
    let (mut harness, mut ui) = (Harness::new(), ModUi::default());
    let hud = hud(
        json!([{"a":picture("#a", false)},{"b":picture("#b", false)}]),
        json!({"#a":{"player_head":7},"#b":{"player_head":8}}),
    );
    publish(&mut ui, &[(OWNER, 1, &hud)]);
    let (a, b, resized) = (face(8, 200), face(8, 50), face(16, 90));
    let oversized = face(257, 90);
    assert_eq!(paint(&mut harness, &mut ui, &[(7, &a)]), 1);
    let steady = ui.hud_surface_paints(OWNER)[0];
    for (faces, drawn) in [
        (&[(7, &a), (8, &b)][..], 2),
        (&[(7, &a), (8, &resized)], 2),
        (&[(7, &a)], 1),
        (&[(7, &a), (8, &b)], 2),
        (&[(7, &a), (8, &oversized)], 1),
    ] {
        let before = ui.hud_surface_paints(OWNER)[1];
        assert_eq!(paint(&mut harness, &mut ui, faces), drawn);
        assert_eq!(ui.hud_surface_paints(OWNER)[0], steady);
        assert!(ui.hud_surface_paints(OWNER)[1] > before);
    }
}

#[test]
fn a_conditional_binding_drops_a_departed_face_and_never_draws_white() {
    let (mut harness, mut ui) = (Harness::new(), ModUi::default());
    let hud = hud(
        json!([{"a":picture("#a", true)}]),
        json!({"#a":{"player_head":7}}),
    );
    publish(&mut ui, &[(OWNER, 1, &hud)]);
    let first = face(8, 200);
    assert_eq!(paint(&mut harness, &mut ui, &[]), 0);
    assert_eq!(paint(&mut harness, &mut ui, &[(7, &first)]), 1);
    assert_eq!(paint(&mut harness, &mut ui, &[]), 0);
    assert_eq!(paint(&mut harness, &mut ui, &[(7, &first)]), 1);
    assert_eq!(paint(&mut harness, &mut ui, &[(7, &face(16, 90))]), 1);
}

#[test]
fn revoking_players_authority_at_the_same_revision_hides_only_that_mods_faces() {
    let (mut harness, mut ui) = (Harness::new(), ModUi::default());
    for conditional in [false, true] {
        let hud = hud(
            json!([{"a":picture("#a", conditional)}]),
            json!({"#a":{"player_head":7}}),
        );
        publish(&mut ui, &[]);
        publish(&mut ui, &[(OWNER, 1, &hud), (OTHER, 1, &hud)]);
        let first = face(8, 200);
        assert_eq!(paint(&mut harness, &mut ui, &[(7, &first)]), 2);
        let layers = |players| {
            [(OWNER, players), (OTHER, true)].map(|(owner, players)| PublishedHudSurface {
                owner,
                revision: 1,
                surface: &hud,
                authority: ActorAuthority {
                    players,
                    entities: false,
                },
            })
        };
        assert!(ui.set_hud_surfaces(layers(false).into_iter()));
        assert_eq!(paint(&mut harness, &mut ui, &[(7, &first)]), 1);
        assert!(!ui.set_hud_surfaces(layers(false).into_iter()));
        assert!(ui.set_hud_surfaces(layers(true).into_iter()));
        assert_eq!(paint(&mut harness, &mut ui, &[(7, &first)]), 2);
    }
}

#[test]
fn a_closed_panel_and_undrawn_controls_take_no_atlas_page() {
    let (mut harness, mut ui) = (Harness::new(), ModUi::default());
    let mut panel = crate::test_support::sample_panel();
    panel.controls.clear();
    panel.surface = (*hud(
        json!([{"a":picture("#a", false)}]),
        json!({"#a":{"player_head":7}}),
    ))
    .clone();
    ui.set_mod_panel(OWNER, Some(&panel)).unwrap();
    ui.set_mod_panel_actor_authority(ActorAuthority {
        players: true,
        entities: false,
    });
    let first = face(64, 200);
    let pages = |harness: &Harness| harness.engine.textures.lock().images().len();
    assert_eq!(paint(&mut harness, &mut ui, &[(7, &first)]), 0);
    assert_eq!(pages(&harness), 0);
    ui.set_mod_panel_open(true);
    ui.set_player_heads(|_| Some(&first));
    ui.prepare_player_heads(&harness.engine);
    assert_eq!(pages(&harness), 0, "only a paint takes pages");
    harness.paint(&mut ui, true);
    assert_eq!(pages(&harness), 1);
    ui.set_mod_panel_open(false);
    assert!(ui.set_player_heads(|_| Some(&first)));
}

#[test]
fn hidden_pages_reserve_no_portraits_until_they_draw() {
    let (mut harness, mut ui) = (Harness::new(), ModUi::default());
    let pages = |show| {
        hud(
            json!([
                {"page":{"type":"panel","size":[32,32],"visible":false,
                    "bindings":[{"binding_name":"#show","binding_name_override":"#visible"}],
                    "controls":[{"portrait":picture("#a", false)}]}},
                {"other":picture("#b", false)}
            ]),
            json!({"#a":{"player_head":7},"#b":{"player_head":8},"#show":show}),
        )
    };
    // Each portrait needs a whole page, so a hidden reservation is observable even on a cache hit.
    let (a, b) = (face(256, 200), face(256, 50));
    let faces = [(7, &a), (8, &b)];
    publish(&mut ui, &[(OWNER, 1, &pages(false))]);
    for _ in 0..2 {
        assert_eq!(paint(&mut harness, &mut ui, &faces), 1);
        assert_eq!(harness.engine.textures.lock().images().len(), 1);
    }
    publish(&mut ui, &[(OWNER, 2, &pages(true))]);
    assert_eq!(paint(&mut harness, &mut ui, &faces), 2);
    assert_eq!(harness.engine.textures.lock().images().len(), 2);
}

#[test]
fn a_reopened_prepared_panel_cannot_show_a_face_after_players_is_revoked() {
    let (mut harness, mut ui) = (Harness::new(), ModUi::default());
    let surface = hud(
        json!([{"a":picture("#a", true)}]),
        json!({"#a":{"player_head":7}}),
    );
    // Another owner keeps the same portrait resident throughout the permission change.
    publish(&mut ui, &[(OTHER, 1, &surface)]);
    let first = face(8, 200);
    let mut panel = crate::test_support::sample_panel();
    panel.controls.clear();
    panel.surface = (*surface).clone();
    let bundle = ui::mod_panel::PanelBundle {
        panel: panel.clone(),
        surfaces: Default::default(),
        control_schemas: Default::default(),
    }
    .validated()
    .unwrap();
    let prepared = crate::PreparedPanelUi::prepare(Arc::new(bundle)).unwrap();
    for players in [true, false, true] {
        ui.set_prepared_mod_panel(OWNER, Arc::clone(&prepared), &panel)
            .unwrap();
        ui.set_mod_panel_actor_authority(ActorAuthority {
            players,
            entities: false,
        });
        ui.set_mod_panel_open(true);
        ui.set_player_heads(|_| Some(&first));
        ui.prepare_player_heads(&harness.engine);
        harness.paint(&mut ui, true);
        assert_eq!(!harness.painted().is_empty(), players);
        assert!(!ui.set_mod_panel(OTHER, None).unwrap());
        assert!(ui.set_mod_panel(OWNER, None).unwrap());
    }
}

use super::*;

/// Whether a HUD screen holding `controls`, beside `definitions` of namespace `extra`, has a
/// player model of its own.
fn found(globals: &str, controls: &str, definitions: &str) -> bool {
    let mut catalog = Catalog::default();
    catalog.overlay_globals_text(globals);
    catalog.overlay_text(
        "ui/hud_screen.json",
        &format!(
            r#"{{"namespace":"hud","hud_screen":{{"type":"screen","controls":[{controls}]}}}}"#
        ),
    );
    catalog.overlay_text(
        "ui/extra.json",
        &format!(r#"{{"namespace":"extra",{definitions}}}"#),
    );
    has_player_model(&catalog, &HUD_SCREENS)
}

/// A definition of namespace `extra` drawing a live player.
const LIVE: &str = r#""doll":{"type":"custom","renderer":"live_player_renderer"}"#;

/// Vanilla's paper doll shows only when its binding says so, which capture already knows.
#[test]
fn the_vanilla_paper_doll_is_no_model_of_its_own() {
    let doll = |bindings: &str| {
        format!(r##"{{"doll":{{"type":"custom","renderer":"hud_player_renderer"{bindings}}}}}"##)
    };
    let bound = r##","bindings":[{"binding_name":"#paper_doll_visible","binding_name_override":"#visible"}]"##;
    let other =
        r##","bindings":[{"binding_name":"#hud_title","binding_name_override":"#visible"}]"##;
    assert!(!found("{}", &doll(bound), LIVE));
    assert!(found("{}", &doll(""), LIVE), "always shown");
    assert!(found("{}", &doll(other), LIVE), "shown by another binding");
}

/// A pack may name its model as a base, in a factory, or through a local or global variable;
/// one no HUD control names, as a container screen's, is not the HUD's.
#[test]
fn a_model_is_found_however_the_hud_names_it() {
    assert!(!found("{}", r#"{"label":{"type":"label"}}"#, LIVE));
    for (globals, controls) in [
        (
            "{}",
            r#"{"own":{"type":"custom","renderer":"paper_doll_renderer","visible":false}}"#,
        ),
        ("{}", r#"{"own@extra.doll":{}}"#),
        (
            "{}",
            r#"{"own":{"type":"panel","controls":[{"nested@extra.doll":{}}]}}"#,
        ),
        (
            "{}",
            r#"{"own":{"type":"factory","control_ids":{"title":"@extra.doll"}}}"#,
        ),
        ("{}", r#"{"own@$doll":{"$doll":"extra.doll"}}"#),
        (
            "{}",
            r#"{"own":{"type":"panel","$list":[{"nested@extra.doll":{}}],"controls":"$list"}}"#,
        ),
        (r#"{"$doll":"extra.doll"}"#, r#"{"own@$doll":{}}"#),
    ] {
        assert!(found(globals, controls, LIVE), "{globals} {controls}");
    }
}

/// Definitions that name each other are searched once.
#[test]
fn a_cycle_of_definitions_ends() {
    assert!(!found(
        "{}",
        r#"{"own@extra.first":{}}"#,
        r#""first@extra.second":{},"second@extra.first":{}"#,
    ));
}

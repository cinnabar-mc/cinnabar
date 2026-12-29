use super::*;
use client_ui::ui_runtime::gameplay_hud::HudEffect;

#[test]
fn hidden_visuals_clear_fading_light_and_sky_but_keep_portal_progress() {
    let effects = [
        EFFECT_ID_NAUSEA,
        EFFECT_ID_BLINDNESS,
        EFFECT_ID_DARKNESS,
        EFFECT_ID_NIGHT_VISION,
    ]
    .map(|effect_id| HudEffect {
        effect_id,
        amplifier: 0,
        ambient: false,
        particles: true,
        expires_at_tick: None,
    });
    let mut portal = PortalProgress::default();
    let mut vision = VisionEffects::default();
    let hidden = HiddenEffects {
        nausea: true,
        blindness: true,
        darkness: true,
        night_vision: true,
    };
    update_vision(
        &effects,
        None,
        Default::default(),
        false,
        1.0,
        &mut portal,
        &mut vision,
    );
    assert!(vision.sky_hidden && vision.nausea > 0.0);
    assert_eq!(
        (vision.blindness, vision.darkness, vision.night_vision),
        (1.0, 1.0, 1.0)
    );
    update_vision(&effects, None, hidden, false, 0.0, &mut portal, &mut vision);
    assert_eq!(vision, VisionEffects::default());
    let mut native = PortalProgress::default();
    native.advance(true, 1.0);
    update_vision(&effects, None, hidden, true, 1.0, &mut portal, &mut vision);
    assert!(!portal.confusion_shown());
    assert!(vision.nausea > 0.0);
    assert_eq!(vision.nausea, native.value());
    update_vision(
        &effects,
        None,
        HiddenEffects {
            darkness: false,
            ..hidden
        },
        true,
        1.0,
        &mut portal,
        &mut vision,
    );
    assert!(vision.sky_hidden);
    assert_eq!(
        (vision.blindness, vision.darkness, vision.night_vision),
        (0.0, 1.0, 0.0)
    );
}

/// Nausea that built up before a portal is not part of the portal's own look.
#[test]
fn hiding_nausea_on_portal_entry_leaves_only_the_portals_progress() {
    let nausea = [HudEffect {
        effect_id: EFFECT_ID_NAUSEA,
        amplifier: 0,
        ambient: false,
        particles: true,
        expires_at_tick: None,
    }];
    let hidden = HiddenEffects {
        nausea: true,
        ..Default::default()
    };
    let mut portal = PortalProgress::default();
    let mut vision = VisionEffects::default();
    let mut without_nausea = PortalProgress::default();
    let mut never_hidden = PortalProgress::default();
    for (hide, in_portal) in [(false, false), (true, true), (true, true), (true, false)] {
        let hide = if hide { hidden } else { Default::default() };
        update_vision(
            &nausea,
            None,
            hide,
            in_portal,
            1.0,
            &mut portal,
            &mut vision,
        );
        without_nausea.advance(in_portal, 1.0);
        never_hidden.advance_with_confusion(in_portal, Some(-1), 1.0);
        if hide.nausea {
            assert_eq!(vision.nausea, without_nausea.value());
        } else {
            assert!(vision.nausea > 0.0);
            assert_eq!(vision.nausea, never_hidden.value());
        }
    }
    let shown = Default::default();
    update_vision(&nausea, None, shown, false, 0.0, &mut portal, &mut vision);
    assert_eq!(vision.nausea, never_hidden.value());
}

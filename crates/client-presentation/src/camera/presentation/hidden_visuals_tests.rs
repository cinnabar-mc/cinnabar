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
    assert!(!portal.confusion_active);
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

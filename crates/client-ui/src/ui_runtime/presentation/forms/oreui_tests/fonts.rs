//! The shipped OreUI faces installed into the presentation's font.

use std::path::Path;

use super::super::super::UiPresentationRuntime;
use ui::oreui_theme::OreUiFont;

#[test]
fn installed_shipped_carriers_fit_the_real_ui_and_keep_unicode_glyphs() {
    let directory = std::env::var_os("CINNABAR_FONT_CARRIER_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local/assets/compiled")
        });
    if OreUiFont::ALL
        .iter()
        .any(|face| !directory.join(face.carrier().output).is_file())
    {
        eprintln!(
            "skipping installed_shipped_carriers_fit_the_real_ui_and_keep_unicode_glyphs: missing shipped semantic font carrier fixtures; make assets"
        );
        return;
    }
    let base = super::super::pack_harness::font();
    for face in OreUiFont::ALL {
        assert!(base.named_fonts().contains_key(face.name()));
        let selected = base.font_named(face.name());
        for character in [
            'A', 'a', 'é', 'Ω', 'Я', '中', '日', '→', '⭐', '𝑩', '𝗦', '𝟭', '\u{fffd}',
        ] {
            assert!(
                selected.glyph_source(character).is_some(),
                "{} lacks {character}",
                face.name()
            );
        }
    }
    UiPresentationRuntime::new(std::sync::Arc::clone(&base)).unwrap();
    let smooth_carrier = &assets::carriers::FONT_SMOOTH;
    if !directory.join(smooth_carrier.output).is_file() {
        eprintln!(
            "skipping the smooth face checks: missing optional {} fixture; make {}-assets",
            smooth_carrier.output, smooth_carrier.name
        );
        return;
    }
    let smooth_profile = smooth_carrier.font_face.unwrap();
    let smooth_alias = smooth_profile.json_ui_alias.unwrap();
    assert!(base.named_fonts().contains_key(smooth_profile.name));
    let smooth = base.font_named(smooth_alias);
    assert_eq!(
        smooth.identity(),
        base.font_named(smooth_profile.name).identity()
    );
    for character in ['A', 'a', 'é', 'Ω', 'Я', '中', '\u{fffd}'] {
        assert!(
            smooth.glyph_source(character).is_some(),
            "smooth face lacks {character}"
        );
    }
    // A list sorted by the smooth face's widths stays sorted: these two names
    // order by advance, not by character count.
    let advance = |text: &str| {
        text.chars()
            .map(|character| smooth.glyph(character).unwrap().advance_64 as i64)
            .sum::<i64>()
    };
    assert!(advance("AutoReconnect") > advance("ProjectilePath"));
    assert!(advance("Java") < advance("ProjectilePath"));
}

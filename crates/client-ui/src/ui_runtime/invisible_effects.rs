//! Status effects a server's packs hide by blanking both what names and what pictures them.
use super::{UiRuntime, presentation::UiPresentationRuntime};

/// Longer server names count as visible, so no frame copies or scans one.
const MAX_BLANK_NAME_BYTES: usize = 1024;

impl UiRuntime {
    /// Effects with no visible name in the current language tables and no visible icon in the
    /// session's packs, by ID. A name shows if the default font `presentation` has installed, or
    /// any named font of the server's packs, draws part of it.
    pub fn invisible_effects<'a>(
        &'a self,
        presentation: &'a UiPresentationRuntime,
    ) -> impl Iterator<Item = i32> + 'a {
        assets::EFFECT_DESCRIPTORS
            .iter()
            .filter(|effect| {
                effect.icon_path.is_none()
                    || self
                        .server_ui()
                        .is_some_and(|pack| pack.blank_effect_icons.contains(&effect.id))
            })
            .filter(|effect| {
                self.session
                    .server_lang
                    .as_ref()
                    .and_then(|lang| lang.lookup(effect.name_key))
                    .is_none_or(|name| name.len() <= MAX_BLANK_NAME_BYTES)
            })
            .filter(|effect| {
                self.translation(effect.name_key).is_some_and(|name| {
                    !ui::has_visible_text(&name, |character| {
                        presentation.installed_font_draws(character)
                    })
                })
            })
            .map(|effect| effect.id)
    }
}

#[cfg(test)]
mod tests {
    use super::super::presentation::SessionGlyphSheets;
    use super::*;
    use std::sync::Arc;

    const NIGHT_VISION: i32 = 16;

    fn runtime(entries: &str, blank_icons: &[i32]) -> UiRuntime {
        let mut runtime = UiRuntime::new(1);
        let input = entries.as_bytes();
        runtime.set_server_lang(assets::ServerLangOverlay::read(input.len(), |target| {
            target.copy_from_slice(input);
            true
        }));
        runtime.set_server_ui(Some(Arc::new(super::super::presentation::ServerUiPack {
            blank_effect_icons: blank_icons.iter().copied().collect(),
            ..Default::default()
        })));
        runtime
    }

    fn presentation() -> UiPresentationRuntime {
        UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap()
    }

    /// The list once a UI frame has installed the fonts that are ready.
    fn read(presentation: &mut UiPresentationRuntime, runtime: &UiRuntime) -> Vec<i32> {
        presentation.prepare_nametag_layout(runtime);
        runtime.invisible_effects(presentation).collect()
    }

    fn invisible(runtime: &UiRuntime) -> Vec<i32> {
        read(&mut presentation(), runtime)
    }

    /// An en space drawn `side` texels wide, or blank at zero.
    fn en_space(side: u32) -> assets::CellGlyph {
        cell('\u{2002}', side)
    }

    /// A bitmap cell drawn `side` texels wide, or blank at zero.
    fn cell(codepoint: char, side: u32) -> assets::CellGlyph {
        assets::CellGlyph {
            authored: false,
            codepoint,
            size: [side; 2],
            rgba8: vec![255; (side * side * 4) as usize].into(),
            bearing: [0, 0],
            advance_64: 64,
            draw_size_64: [side * 64; 2],
        }
    }

    /// Night Vision without an icon, named by an en space.
    fn named_by_a_space() -> UiRuntime {
        runtime("potion.nightVision=§r\u{2002}\n", &[NIGHT_VISION])
    }

    /// A server hides an effect by blanking its name and its icon; either one still shows it.
    #[test]
    fn effects_are_invisible_only_without_a_name_and_an_icon() {
        let hidden = runtime("potion.nightVision=§r\n", &[NIGHT_VISION]);
        assert_eq!(invisible(&hidden), [NIGHT_VISION]);
        assert!(invisible(&runtime("potion.nightVision=§r\n", &[])).is_empty());
        assert!(invisible(&runtime("potion.nightVision=Sight\n", &[NIGHT_VISION])).is_empty());
        assert!(invisible(&runtime("other=text\n", &[NIGHT_VISION])).is_empty());
    }

    /// A pack font can draw a Unicode space, whichever of its fonts the label selects, and the
    /// default font draws the replacement box for one no font has.
    #[test]
    fn effects_named_with_a_drawn_space_are_visible() {
        let mut runtime = named_by_a_space();
        assert!(invisible(&runtime).is_empty());
        for (default, caption, hidden) in [(4, 0, false), (0, 4, false), (0, 0, true)] {
            let named = [("caption".to_owned(), vec![en_space(caption)])].into();
            let sheets = SessionGlyphSheets::with_named(vec![en_space(default)], named);
            runtime.set_session_glyphs(Some(Arc::new(sheets)));
            assert_eq!(invisible(&runtime).is_empty(), !hidden);
        }
    }

    /// A pack font can give any character no ink, as a blank sheet cell or an outline font's empty
    /// glyph, and can draw the plain space.
    #[test]
    fn effect_names_are_judged_by_the_ink_of_the_installed_font() {
        for (character, side, hidden) in [
            ('\u{2800}', 0, true),
            ('\u{2800}', 4, false),
            ('\u{e100}', 0, true),
            (' ', 0, true),
            (' ', 4, false),
        ] {
            let name = format!("potion.nightVision=§r{character}§r\n");
            for authored in [false, true] {
                let mut runtime = runtime(&name, &[NIGHT_VISION]);
                let glyph = assets::CellGlyph {
                    authored,
                    ..cell(character, side)
                };
                let sheets = SessionGlyphSheets::new(vec![glyph]);
                runtime.set_session_glyphs(Some(Arc::new(sheets)));
                assert_eq!(
                    !invisible(&runtime).is_empty(),
                    hidden,
                    "{character:?} {side} {authored}"
                );
            }
        }
        let undeclared = runtime("potion.nightVision=\u{2800}\n", &[NIGHT_VISION]);
        assert!(invisible(&undeclared).is_empty());
    }

    /// The client draws its own font in place of a pack font of the same name.
    #[test]
    fn effects_ignore_a_pack_font_the_client_replaces() {
        let mut runtime = named_by_a_space();
        let named = [("caption".to_owned(), vec![en_space(4)])].into();
        let sheets = SessionGlyphSheets::with_named(vec![en_space(0)], named);
        runtime.set_session_glyphs(Some(Arc::new(sheets)));
        assert!(invisible(&runtime).is_empty());
        let font = ui_engine::test_support::fixture_font();
        let installed = [("caption".to_owned(), (*font).clone())].into();
        let font = (*font).clone().with_named_fonts(installed);
        let mut presentation = UiPresentationRuntime::new(Arc::new(font)).unwrap();
        assert_eq!(read(&mut presentation, &runtime), [NIGHT_VISION]);
    }

    /// A reload keeps drawing the installed font until its own is decoded.
    #[test]
    fn effects_follow_the_installed_font_until_its_replacement_draws() {
        for (old, new, before, after) in [
            (0, 4, vec![NIGHT_VISION], vec![]),
            (4, 0, vec![], vec![NIGHT_VISION]),
        ] {
            let mut runtime = named_by_a_space();
            let mut presentation = presentation();
            let installed = SessionGlyphSheets::new(vec![en_space(old)]);
            runtime.set_session_glyphs(Some(Arc::new(installed)));
            assert_eq!(read(&mut presentation, &runtime), before);
            let (pending, publication) = SessionGlyphSheets::pending();
            runtime.set_session_glyphs(Some(pending));
            assert_eq!(read(&mut presentation, &runtime), before);
            publication.publish(vec![en_space(new)], Default::default());
            assert_eq!(read(&mut presentation, &runtime), after);
        }
    }

    /// No server names an effect at this length, and scanning it every frame would be slow.
    #[test]
    fn effects_with_an_overlong_blank_name_are_visible() {
        let fits = MAX_BLANK_NAME_BYTES / "§r".len();
        for (codes, hidden) in [(fits, true), (fits + 1, false)] {
            let name = format!("potion.nightVision={}\n", "§r".repeat(codes));
            assert_eq!(
                !invisible(&runtime(&name, &[NIGHT_VISION])).is_empty(),
                hidden
            );
        }
    }

    /// Dropping the server's packs shows the effect again.
    #[test]
    fn effects_return_without_the_packs_that_hid_them() {
        let mut runtime = runtime("potion.nightVision=§r\n", &[NIGHT_VISION]);
        runtime.set_server_ui(None);
        assert!(invisible(&runtime).is_empty());
    }

    /// Saturation has no HUD icon, so only its name can show it.
    #[test]
    fn effects_without_an_icon_need_only_a_blank_name() {
        assert_eq!(invisible(&runtime("potion.saturation=§r\n", &[])), [23]);
    }
}

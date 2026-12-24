//! Status effects a server's packs hide by blanking both what names and what pictures them.
use super::UiRuntime;

impl UiRuntime {
    /// Effects with no visible name in the current language tables and session font, and no
    /// visible icon in the session's packs, by ID.
    pub fn invisible_effects(&self) -> impl Iterator<Item = i32> + '_ {
        assets::EFFECT_DESCRIPTORS
            .iter()
            .filter(|effect| {
                effect.icon_path.is_none()
                    || self
                        .server_ui()
                        .is_some_and(|pack| pack.blank_effect_icons.contains(&effect.id))
            })
            .filter(|effect| {
                self.translation(effect.name_key).is_some_and(|name| {
                    !ui::has_visible_text(&name, |space| self.session_glyphs().draws(space))
                })
            })
            .map(|effect| effect.id)
    }
}

#[cfg(test)]
mod tests {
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

    fn invisible(runtime: &UiRuntime) -> Vec<i32> {
        runtime.invisible_effects().collect()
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

    /// A pack font can draw a Unicode space, so it hides nothing until its glyphs are known blank.
    #[test]
    fn effects_named_with_a_drawn_space_are_visible() {
        use super::super::presentation::SessionGlyphSheets;
        let glyphs = |side: u32| assets::CellGlyph {
            authored: false,
            codepoint: '\u{2002}',
            size: [side; 2],
            rgba8: vec![255; (side * side * 4) as usize].into(),
            bearing: [0, 0],
            advance_64: 64,
            draw_size_64: [side * 64; 2],
        };
        let mut runtime = runtime("potion.nightVision=§r\u{2002}\n", &[NIGHT_VISION]);
        assert_eq!(invisible(&runtime), [NIGHT_VISION]);
        let (pending, publication) = SessionGlyphSheets::pending();
        runtime.set_session_glyphs(Some(pending));
        assert!(invisible(&runtime).is_empty());
        publication.publish(vec![glyphs(4)], Default::default());
        assert!(invisible(&runtime).is_empty());
        runtime.set_session_glyphs(Some(Arc::new(SessionGlyphSheets::new(vec![glyphs(0)]))));
        assert_eq!(invisible(&runtime), [NIGHT_VISION]);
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

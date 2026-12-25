//! The menus' code-drawn gamerpic and the brand overlays beneath server packs.

use serde_json::Value;
use ui::{IconRef, UiVisual};

use ui_engine::engine::{
    Canvas,
    screen::{CustomDraw, CustomRenderer, PaintError},
};

/// Title panels shaped to the aspect of `assets/branding/title.png` rather than the pack's
/// title, so it draws unstretched.
const TITLE_PANEL_OVERLAY: &[u8] = br#"{
  "namespace": "common_art",
  "title_panel_win10": { "size": ["55%", "19.62%x"] },
  "title_panel_osx": { "size": ["55%", "19.62%x"] },
  "title_panel_pocket": { "size": ["55%", "19.62%x"] },
  "pause_logo_panel": { "variables": [
    { "requires": "($win10_edition or $osx_edition or $pocket_edition or $console_edition)",
      "$title_panel": "common_art.title_image",
      "$logo_max_size": [275, "19.62%x"], "$logo_size": ["90%", "19.62%x"] }
  ] }
}"#;

/// Drops the "©Mojang AB" footer from the start and play screens; Cinnabar is not a Mojang product.
const NO_COPYRIGHT_OVERLAYS: [(&str, &[u8]); 2] = [
    (
        "ui/start_screen.json",
        br#"{ "namespace": "start", "copyright": { "ignored": true } }"#,
    ),
    (
        "ui/play_screen.json",
        br#"{ "namespace": "play", "copyright": { "ignored": true } }"#,
    ),
];

/// Shapes title panels to Cinnabar's logo and drops the Mojang footer, beneath server packs.
pub fn install_brand_overlays(catalog: &mut json_ui::Catalog) {
    catalog.apply_pack(
        [("ui/ui_art_assets_common.json", TITLE_PANEL_OVERLAY)]
            .into_iter()
            .chain(NO_COPYRIGHT_OVERLAYS),
    );
}

/// The player's own gamerpic on menu screens.
pub struct MenuRenderer {
    pub portrait: Option<IconRef>,
}

impl CustomRenderer for MenuRenderer {
    fn paint(
        &mut self,
        node: &CustomDraw<'_>,
        canvas: &mut Canvas<'_>,
    ) -> Result<bool, PaintError> {
        match node.renderer {
            // A friend row names its own gamerpic, which the engine draws.
            "profile_image_renderer"
                if !matches!(
                    node.data.get("#profile_image_options"),
                    Some(Value::String(_))
                ) =>
            {
                if let Some(portrait) = self.portrait {
                    let visual = UiVisual::Sprite {
                        texture_page: portrait.page,
                        uv: portrait.uv,
                        color: node.alpha([255; 4]),
                    };
                    canvas.push(visual, node.dest)?;
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    // The vanilla footer shape (a panel embedding `start.copyright`) resolves without it.
    #[test]
    fn the_mojang_copyright_footer_is_dropped() {
        let screen = br#"{
          "namespace": "start",
          "copyright": { "type": "label", "text": "menu.copyright" },
          "text_panel": { "type": "panel", "controls": [ { "copyright@start.copyright": {} } ] }
        }"#;
        let mut catalog = json_ui::Catalog::from_files([
            ("ui/_global_variables.json", b"{}".as_slice()),
            (
                "ui/_ui_defs.json",
                br#"{"ui_defs":["ui/start_screen.json"]}"#.as_slice(),
            ),
            ("ui/start_screen.json", screen.as_slice()),
        ])
        .unwrap();
        let context = json_ui::Context::default();
        let before = json_ui::resolve(&catalog, "start.text_panel", &context);
        assert_eq!(before.control.unwrap().children.len(), 1);
        catalog.apply_pack(super::NO_COPYRIGHT_OVERLAYS);
        let after = json_ui::resolve(&catalog, "start.text_panel", &context);
        assert!(after.control.unwrap().children.is_empty());
    }

    // The overlay's title aspect matches the logo it frames.
    #[test]
    fn the_title_panel_matches_the_logo_aspect() {
        let logo =
            image::load_from_memory(include_bytes!("../../../assets/branding/title.png")).unwrap();
        let percent = f64::from(logo.height()) / f64::from(logo.width()) * 100.0;
        let overlay = std::str::from_utf8(super::TITLE_PANEL_OVERLAY).unwrap();
        assert!(
            overlay.contains(&format!("\"{percent:.2}%x\"")),
            "{percent:.2}"
        );
    }
}

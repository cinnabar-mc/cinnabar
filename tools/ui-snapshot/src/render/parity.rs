//! Asset-free server form and draw-order geometry for offline comparisons.

use std::sync::Arc;

use assets::{FontPixels, FontTexturePage, GlyphMetrics, RuntimeFontCatalog};
use json_ui::{ActionElement, ActionForm, DrawNode, FormButton, FormModel};
use serde_json::{Value, json};
use ui_engine::engine::{FormEngine, ScreenArt, screen::PaintFrame};

use crate::carriers::{self, Carriers, Error};
use crate::fixtures::Fixture;

const FORM: &[u8] = include_bytes!("../../fixtures/server_form_parity.json");

#[derive(Default)]
pub(crate) struct Capture {
    pub calibration_font: bool,
    pub rects: Option<Vec<Value>>,
}

impl Capture {
    /// Rejects painters that cannot expose their JSON-UI layout or swap their typeface.
    pub(super) fn validate(&self, fixture: &Fixture) -> Result<(), Error> {
        let shared = matches!(
            fixture,
            Fixture::ServerFormParity
                | Fixture::Chat { .. }
                | Fixture::Toast { .. }
                | Fixture::CreativeCatalogDelete
                | Fixture::TiledImage { .. }
        );
        if self.rects.is_some() && !shared && !matches!(fixture, Fixture::BackupFont) {
            return Err(Error::Invalid(
                "--dump-rects requires a state exposing JSON-UI draw nodes".into(),
            ));
        }
        if self.calibration_font
            && !shared
            && !matches!(
                fixture,
                Fixture::ModPanel(..)
                    | Fixture::HudSurface(_)
                    | Fixture::TabList(..)
                    | Fixture::EditSelection
            )
        {
            return Err(Error::Invalid(
                "--calibration-font requires a replaceable JSON-UI font".into(),
            ));
        }
        Ok(())
    }

    /// Keeps each emitted primitive, including pieces sharing a control and clip.
    pub(super) fn record(&mut self, nodes: &[DrawNode]) {
        if let Some(rects) = &mut self.rects {
            for node in nodes {
                rects.push(json!({
                    "index": rects.len(),
                    "control_id": if node.key.is_empty() { &node.name } else { &node.key },
                    "dest": node.dest, "clip": node.clip,
                    "layer": node.layer, "alpha": node.alpha,
                }));
            }
        }
    }
}

/// Generates an opaque square per printable character, or the fixture's small letter set.
pub(super) fn font(calibration: bool) -> Result<Arc<RuntimeFontCatalog>, Error> {
    let unit = ui::FONT_DESIGN_PIXEL_TEXELS as usize;
    let width = if calibration {
        ui::FONT_INK_TEXELS as usize
    } else {
        5 * unit
    };
    let height = ui::FONT_INK_TEXELS as usize;
    let advance = if calibration { width } else { width + unit };
    let mut pixels = Vec::new();
    let mut glyphs = Vec::new();
    for codepoint in (' '..='~').chain([char::REPLACEMENT_CHARACTER]) {
        let top = pixels.len() / width;
        let rows = letter(codepoint);
        for y in 0..height {
            for x in 0..width {
                let ink =
                    codepoint != ' ' && (calibration || rows[y / unit] & (16 >> (x / unit)) != 0);
                pixels.push(if ink { 255 } else { 0 });
            }
        }
        glyphs.push(GlyphMetrics {
            codepoint,
            page: 0,
            uv: [0, top as u16, width as u16, (top + height) as u16],
            bearing: [0, -(ui::FONT_ASCENT_TEXELS as i16)],
            advance_64: (advance * 64) as i16,
        });
    }
    let digest = assets::canonical_source_manifest_sha256(&pixels);
    let page = FontTexturePage {
        source_path: "font/snapshot.png".into(),
        source_bytes: pixels.len() as u32,
        source_sha256: digest,
        pixels_sha256: digest,
        width: width as u32,
        height: (pixels.len() / width) as u32,
        pixels: FontPixels::Coverage(pixels.into()),
    };
    let bytes =
        assets::encode_font_catalog(digest, &glyphs, &[page]).map_err(|error| error.to_string())?;
    RuntimeFontCatalog::decode(&bytes, digest)
        .map(Arc::new)
        .map_err(|error| Error::Invalid(error.to_string()))
}

/// Five-bit rows for the original form's uppercase captions.
fn letter(codepoint: char) -> [u8; 8] {
    match codepoint {
        'A' => [14, 17, 17, 31, 17, 17, 17, 0],
        'C' => [15, 16, 16, 16, 16, 16, 15, 0],
        'E' => [31, 16, 16, 30, 16, 16, 31, 0],
        'H' => [17, 17, 17, 31, 17, 17, 17, 0],
        'I' => [31, 4, 4, 4, 4, 4, 31, 0],
        'K' => [17, 18, 20, 24, 20, 18, 17, 0],
        'L' => [16, 16, 16, 16, 16, 16, 31, 0],
        'N' => [17, 25, 25, 21, 19, 19, 17, 0],
        'O' => [14, 17, 17, 17, 17, 17, 14, 0],
        'P' => [30, 17, 17, 30, 16, 16, 16, 0],
        'R' => [30, 17, 17, 30, 20, 18, 17, 0],
        'S' => [15, 16, 16, 14, 1, 1, 30, 0],
        'T' => [31, 4, 4, 4, 4, 4, 4, 0],
        'U' => [17, 17, 17, 17, 17, 17, 14, 0],
        _ => [31, 17, 17, 17, 17, 17, 31, 0],
    }
}

/// Supplies a contrasting three-by-three frame, empty language table and no base UI.
pub(super) fn assets(calibration: bool) -> Result<Carriers, Error> {
    let digest = assets::canonical_source_manifest_sha256(FORM);
    let light = [112u8, 219, 189, 255];
    let dark = [26, 84, 94, 255];
    let fill = [16, 38, 57, 255];
    let page = assets::UiAtlasPage {
        width: 3,
        height: 3,
        rgba8: [light, light, dark, light, fill, dark, dark, dark, dark]
            .concat()
            .into(),
    };
    let placement = assets::UiTexturePlacement {
        path: "textures/ui/parity_frame".into(),
        page: 0,
        x: 0,
        y: 0,
        width: page.width as u16,
        height: page.height as u16,
    };
    let bytes = assets::encode_ui_catalog(digest, &[page], &[placement], &[], &[])
        .map_err(|error| error.to_string())?;
    let ui = assets::RuntimeUiAssets::decode(&bytes).map_err(|error| error.to_string())?;
    let bytes =
        assets::encode_lang_catalog(digest, digest, &[]).map_err(|error| error.to_string())?;
    let lang = assets::RuntimeLangCatalog::decode(&bytes).map_err(|error| error.to_string())?;
    Ok(carriers::assemble(font(calibration)?, ui, lang))
}

/// Binds the action form through the server pack and captures the exact layout sent to paint.
pub(super) fn paint(
    carriers: &Carriers,
    frame: &mut PaintFrame<'_>,
    capture: &mut Capture,
) -> Result<(), Error> {
    let mut engine = FormEngine::new(
        Arc::clone(&carriers.ui),
        json_ui::Catalog::default(),
        carriers.ui_page,
        &super::REGISTRY,
        Arc::new(super::Offline),
        ui_engine::sources::ImageWork::inline(),
    );
    let path = "ui/server_form.json";
    engine.set_server_pack(&[vec![
        (
            json_ui::UI_DEFS_PATH.into(),
            json!({"ui_defs":[path]}).to_string().into_bytes(),
        ),
        (path.into(), FORM.to_vec()),
    ]]);
    let model = FormModel::Action(ActionForm {
        title: "TRAILS".into(),
        body: "PICK A ROUTE".into(),
        elements: ["NORTH", "SOUTH"]
            .map(|text| {
                ActionElement::Button(FormButton {
                    text: text.into(),
                    image: None,
                })
            })
            .into(),
    });
    engine
        .draw(ScreenArt::default(), frame, |env, size| {
            let render =
                json_ui::render_form(&model, engine.catalog(), engine.context(), size, env)?;
            capture.record(&render.nodes);
            Some(render)
        })
        .map_err(|error| error.to_string())?
        .ok_or_else(|| Error::Invalid("server form did not resolve".into()))?;
    Ok(())
}

//! Anonymous captures replay pointer gestures through the built-in touch editor.
use crate::{
    carriers::{self, Error},
    fixtures::State,
};
use client_ui::ui_runtime::{UiRuntime, presentation::UiPresentationRuntime};
use image::ImageEncoder;
use launcher::menu::{
    MenuScreen, MenuView,
    settings_options::touch_layout::{TouchLayoutPreview, TouchProfile, TouchSetup},
};
use std::{path::Path, sync::Arc};

/// Paints default, aligned, saved, resized and time-sampled editing states with real control
/// artwork.
pub(super) fn png(state: &State, dir: &Path, phase: u8, seconds: f64) -> Result<Vec<u8>, Error> {
    let carriers = carriers::load(dir, true)?;
    let mut presentation =
        UiPresentationRuntime::new(carriers.font).map_err(|error| error.to_string())?;
    presentation.enable_json_ui(carriers.ui)?;
    if let Some(images) = oreui::images::load_optional_oreui_images(dir) {
        presentation.enable_oreui_originals(images)?;
    }
    presentation.set_gui_scale_preference(Some(state.gui_scale));
    let mut runtime = UiRuntime::new(1);
    runtime.set_lang_catalog(Arc::new(carriers.lang));
    let player = player_state::PlayerState::new(1);
    let dpi = ui::DpiScale::new(1.).unwrap();
    let mut view = MenuView::new(true, "Player".into());
    view.screen = MenuScreen::Settings;
    view.touch_available = true;
    view.touch_editor_open = phase < 6;
    if phase >= 6 {
        let mut source = (*view.settings_options).clone();
        if phase == 6 {
            source.switch_touch_profile(TouchProfile::Pvp);
            view.settings_options = Arc::new(source);
            view.touch_layout.preview = Some(TouchLayoutPreview::Share);
            view.touch_layout.clipboard = true;
            presentation.set_safe_area(ui::SafeArea::new(34., 0., 24., 8.).unwrap());
        } else {
            source.switch_touch_profile(TouchProfile::Bridging);
            let code = source.touch_setup().share_code();
            let setup = TouchSetup::from_share_code(&code).map_err(|error| error.to_string())?;
            view.touch_layout.preview = Some(TouchLayoutPreview::Import(setup));
            presentation.set_safe_area(ui::SafeArea::new(0., 28., 0., 18.).unwrap());
        }
    }
    presentation.set_menu_view(Some(view.clone()));
    let draw = |p: &mut UiPresentationRuntime| {
        p.build(&player, &runtime, 1000, state.size, dpi)
            .map_err(|e| Error::Invalid(e.to_string()))
    };
    draw(&mut presentation)?;
    if (4..6).contains(&phase) {
        // Grow Jump from its top-left handle, keeping its bottom-right corner fixed.
        let index = presentation
            .touch_editor_card_index("jump")
            .ok_or_else(|| Error::Invalid("touch editor did not open".into()))?;
        let [x, y, w, h] = presentation
            .touch_editor_action_bounds(&format!("hud.resize:{index}:0"))
            .ok_or_else(|| Error::Invalid("resize handle missing".into()))?;
        let [.., jump_w, jump_h] = presentation.touch_editor_bounds("jump").unwrap();
        let start = [x + w / 2., y + h / 2.];
        let end = [start[0] - jump_w * 0.6, start[1] - jump_h * 0.6];
        presentation.touch_editor_pointer(start, true, true);
        presentation.touch_editor_pointer(end, false, true);
        presentation.touch_editor_pointer(end, false, false);
        draw(&mut presentation)?;
        if phase == 5 {
            let [x, y, w, h] = presentation.touch_editor_action_bounds("hud.save").unwrap();
            presentation.touch_editor_pointer([x + w / 2., y + h / 2.], true, true);
            presentation.touch_editor_pointer([x + w / 2., y + h / 2.], false, false);
            let layout = presentation
                .take_touch_editor_result()
                .flatten()
                .filter(|layout| layout.scale("jump") > 1.)
                .ok_or_else(|| Error::Invalid("Jump resize was not saved".into()))?;
            let mut options = (*view.settings_options).clone();
            options.set_touch_layout(layout);
            presentation.set_chat_settings_snapshot((Arc::new(options), None));
            presentation.set_menu_view(None);
            presentation.enable_touch_controls(true);
        }
    } else if (1..4).contains(&phase) {
        let [x, y, w, h] = presentation
            .touch_editor_action_bounds("hud.grid")
            .ok_or_else(|| Error::Invalid("Grid action missing".into()))?;
        presentation.touch_editor_pointer([x + w / 2., y + h / 2.], true, true);
        presentation.touch_editor_pointer([x + w / 2., y + h / 2.], false, false);
        draw(&mut presentation)?;
        let [x, y, w, h] = presentation
            .touch_editor_bounds("jump")
            .ok_or_else(|| Error::Invalid("touch editor did not open".into()))?;
        let start = [x + w / 2., y + h / 2.];
        let t = if phase == 3 {
            ((seconds - 1.5) / 2.).clamp(0., 1.) as f32
        } else {
            1.
        };
        let px = ui_engine::text_metrics::TextMetrics::for_viewport(
            state.size,
            dpi,
            Some(state.gui_scale),
        )
        .scale
        .get()
            * ui::FONT_DESIGN_PIXEL_TEXELS as f32;
        // Align Jump's left edge with the viewport center to show the shared guide.
        let end = [
            state.size[0] as f32 / 2. + w / 2.,
            state.size[1] as f32 * 0.42,
        ];
        let at = std::array::from_fn(|axis| start[axis] + (end[axis] - start[axis]) * t);
        if phase != 3 || seconds >= 1.5 {
            presentation.touch_editor_pointer(start, true, true);
            presentation.touch_editor_pointer(at, false, true);
        }
        draw(&mut presentation)?;
        if phase == 2 || phase == 3 && seconds >= 4.5 {
            presentation.touch_editor_pointer(at, false, false);
            // A second moved utility proves toolbar controls are independent.
            let [x, y, w, h] = presentation.touch_editor_bounds("chat").unwrap();
            presentation.touch_editor_pointer([x + w / 2., y + h / 2.], true, true);
            presentation.touch_editor_pointer(
                [x + w / 2. + 38. * px, y + h / 2. + 26. * px],
                false,
                true,
            );
            presentation.touch_editor_pointer(
                [x + w / 2. + 38. * px, y + h / 2. + 26. * px],
                false,
                false,
            );
            draw(&mut presentation)?;
            let [x, y, w, h] = presentation.touch_editor_action_bounds("hud.save").unwrap();
            presentation.touch_editor_pointer([x + w / 2., y + h / 2.], true, true);
            presentation.touch_editor_pointer([x + w / 2., y + h / 2.], false, false);
            let layout = presentation
                .take_touch_editor_result()
                .flatten()
                .ok_or_else(|| {
                    Error::Invalid("touch editor Save did not produce a layout".into())
                })?;
            if layout.position("chat").is_none() {
                return Err(Error::Invalid("Chat edit was not saved".into()));
            }
            let mut options = (*view.settings_options).clone();
            options.set_touch_layout(layout);
            presentation.set_chat_settings_snapshot((Arc::new(options), None));
            view.touch_editor_open = false;
            view.visible = false;
            presentation.set_menu_view(None);
            presentation.enable_touch_controls(true);
        }
    }
    let frame = draw(&mut presentation)?;
    let pixels = client_ui::test_support::rasterize(&frame);
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(
            &pixels,
            state.size[0],
            state.size[1],
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| Error::Invalid(e.to_string()))?;
    Ok(png)
}

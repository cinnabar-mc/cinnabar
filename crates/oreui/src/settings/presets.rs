//! Graphics presets reuse the existing raised segmented choices.

use super::{CAPTION, Content, TEXT_DIMMER, widgets};
use launcher::menu::{
    MenuAction,
    settings_options::video_presets::{DetectedHardware, VideoPreset},
};
use render_api::HardwareTier;
use ui_engine::engine::screen::PaintError;

/// Follows the hardware tier wherever Ultra asks more than the device is built for.
pub(super) const ULTRA_ADVICE: &str = "Ultra may run slowly on this device.";

/// Cells per row, widest first, before each preset takes a row of its own.
const COLUMNS: [usize; 3] = [VideoPreset::ALL.len(), 3, 2];

/// Draws the derived selection, all preset actions and the detected hardware above the Video controls.
pub(super) fn draw(content: &mut Content<'_, '_>) -> Result<(), PaintError> {
    let selected = content.view.settings_options.video_preset();
    let title = format!(
        "Video preset: {}",
        selected.map_or("Custom", VideoPreset::label)
    );
    let description = format!(
        "Choose a graphics preset. {} is the default. Changes to preset settings show Custom.",
        VideoPreset::Balanced.label()
    );
    let hardware = hardware_caption(
        content.view.settings_options.detected_hardware(),
        &content.word(ULTRA_ADVICE),
    );
    let [left, right] = content.inset();
    let width = (right - left).max(1.0);
    let columns = columns(content, width)?;
    let row_height = VideoPreset::ALL
        .into_iter()
        .try_fold(0.0_f32, |height, preset| {
            widgets::choice_height(content.canvas, preset.label(), width / columns as f32)
                .map(|choice| height.max(choice))
        })?;
    let control_height = row_height * VideoPreset::ALL.len().div_ceil(columns) as f32;
    let line = content.canvas.r(CAPTION.line);
    let description_height = content
        .canvas
        .measure_height(&description, width, CAPTION)?
        .max(line);
    let hardware_height = content
        .canvas
        .measure_height(&hardware, width, CAPTION)?
        .max(line);
    let hardware_gap = content.canvas.r(0.4);
    let extra = control_height
        + description_height
        + hardware_gap
        + hardware_height
        + content.canvas.r(1.2);
    let bounds = content.row(&title, "", width, None, extra)?;
    content.texts(bounds, &title, "", width, extra)?;
    let top = bounds[3] - content.canvas.r(1.2) - extra;
    for focus in [false, true] {
        for (row, presets) in VideoPreset::ALL.chunks(columns).enumerate() {
            let cell_width = width / presets.len() as f32;
            let row_top = top + row as f32 * row_height;
            for (column, &preset) in presets.iter().enumerate() {
                let bounds = [
                    left + column as f32 * cell_width - content.canvas.r(0.2),
                    row_top,
                    left + (column + 1) as f32 * cell_width,
                    row_top + row_height,
                ];
                let on = selected == Some(preset);
                let action = MenuAction::SettingsVideoPreset(preset);
                if focus {
                    widgets::choice_focus(content.canvas, content.view, bounds, on, action)?;
                } else {
                    widgets::choice(
                        content.canvas,
                        content.view,
                        bounds,
                        preset.label(),
                        on,
                        action,
                    )?;
                }
            }
        }
    }
    let description_top = top + control_height + content.canvas.r(0.8);
    for (text, y) in [
        (&description, description_top),
        (
            &hardware,
            description_top + description_height + hardware_gap,
        ),
    ] {
        content
            .canvas
            .text(text, [left, y], width, CAPTION, TEXT_DIMMER, false)?;
    }
    Ok(())
}

/// The most cells per row that keep every preset name on one line.
fn columns(content: &mut Content<'_, '_>, width: f32) -> Result<usize, PaintError> {
    let widest = VideoPreset::ALL
        .into_iter()
        .try_fold(0.0_f32, |widest, preset| {
            widgets::choice_min_width(content.canvas, preset.label()).map(|cell| widest.max(cell))
        })?;
    Ok(COLUMNS
        .into_iter()
        .find(|columns| widest * *columns as f32 <= width)
        .unwrap_or(1))
}

/// Names the tier that sizes Quality and Ultra. Only a named adapter counts as detected.
///
/// The advice about Ultra shows whatever is selected: dragging a slider below can end the Ultra
/// preset, and a line that came and went with it would move that slider.
fn hardware_caption(hardware: &DetectedHardware, ultra_advice: &str) -> String {
    let tier = match hardware.tier {
        HardwareTier::Low => "Low",
        HardwareTier::Mid => "Mid",
        HardwareTier::High => "High",
    };
    let detected = match &hardware.adapter {
        Some(adapter) => format!("Detected hardware: {tier} tier — {adapter}"),
        None => format!("Hardware tier: {tier}"),
    };
    if hardware.tier == HardwareTier::High {
        detected
    } else {
        format!("{detected}. {ultra_advice}")
    }
}

#[cfg(test)]
mod tests;

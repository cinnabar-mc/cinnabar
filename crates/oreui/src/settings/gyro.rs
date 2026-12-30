//! Live motion diagnostics and tuning share the controls settings scroll surface.
use super::{Content, MenuAction, SettingId, services, theme, widgets};
use launcher::menu::settings_options::{SettingsGroup, gyro::PRESETS, layout::SettingPanel};
use ui_engine::engine::screen::PaintError;

/// Presents the sensor without hiding tuning on devices that lack one.
pub(super) fn draw(content: &mut Content<'_, '_>) -> Result<(), PaintError> {
    let live = content.view.settings.gyro;
    let sensor = if live.synthetic {
        "Synthetic input"
    } else if live.available {
        "Sensor available"
    } else {
        "Sensor unavailable"
    };
    content.heading(
        "Gyro Aim",
        &format!("{sensor}  \u{b7}  {:.1}\u{b0}/s", live.speed_deg_s),
    )?;
    let [left, right] = content.inset();
    let width = right - left;
    let widest = PRESETS.iter().try_fold(0_f32, |width, choice| {
        widgets::choice_min_width(content.canvas, choice.label).map(|v| v.max(width))
    })?;
    let columns = ((width / widest) as usize).clamp(1, PRESETS.len());
    let selected = content.view.settings_options.value(SettingId::GyroPreset);
    for (row, choices) in PRESETS.chunks(columns).enumerate() {
        let cell = width / choices.len() as f32;
        let height = choices.iter().try_fold(0_f32, |h, choice| {
            widgets::choice_height(content.canvas, choice.label, cell).map(|v| v.max(h))
        })?;
        for (col, choice) in choices.iter().enumerate() {
            let index = (row * columns + col) as i32;
            let x = left + cell * col as f32;
            let bounds = [x, content.y, x + cell, content.y + height];
            let action = MenuAction::SettingsOption(SettingId::GyroPreset.index() as u16, index);
            widgets::choice(
                content.canvas,
                content.view,
                bounds,
                choice.label,
                selected == index,
                action,
            )?;
            widgets::choice_focus(
                content.canvas,
                content.view,
                bounds,
                selected == index,
                action,
            )?;
        }
        content.y += height;
    }
    content.option(SettingId::GyroActivation)?;
    content.heading(
        "Live aim preview",
        "Tilt to test your settings. Tap the preview to center the dot.",
    )?;
    let top = content.y;
    let height = content.canvas.r(13.);
    let canvas = &mut content.canvas;
    canvas.fill([left, top, right, top + height], theme::NEUTRAL80.fill)?;
    let cx = (left + right) * 0.5;
    let cy = top + height * 0.5;
    let edge = canvas.r(0.12);
    canvas.fill(
        [left, cy - edge, right, cy + edge],
        theme::NEUTRAL80.hovered,
    )?;
    canvas.fill(
        [cx - edge, top, cx + edge, top + height],
        theme::NEUTRAL80.hovered,
    )?;
    let dot = reticle([cx, cy], [width, height], canvas.r(0.65), live.preview);
    canvas.fill(dot, theme::SUCCESS_TINT)?;
    let bounds = [left, top, right, top + height];
    let action = MenuAction::GyroRecenter;
    if canvas.interaction(content.view, Some(action)).focused {
        canvas.frame(bounds, theme::EDGE, theme::OUTLINE)?;
    }
    canvas.hit(action, bounds)?;
    content.y += height;
    let bar = canvas.r(0.6);
    canvas.fill(
        [left, content.y, right, content.y + bar],
        theme::NEUTRAL80.hovered,
    )?;
    if live.progress > 0. {
        canvas.fill(
            [
                left,
                content.y,
                left + width * live.progress,
                content.y + bar,
            ],
            theme::SUCCESS_TINT,
        )?;
    }
    content.y += bar;
    let status = if live.calibrating {
        format!("{}  {:.0}%", live.status, live.progress * 100.)
    } else if let Some(v) = live.recommended {
        format!("{}  Suggested tightening {:.1}\u{b0}/s", live.status, v)
    } else {
        live.status.to_owned()
    };
    services::action_row_text(
        content,
        "Neutral position",
        &status,
        "Calibrate Neutral",
        (!live.calibrating && (live.available || live.synthetic))
            .then_some(MenuAction::GyroCalibrate),
    )?;
    services::action_row_text(
        content,
        "Drift correction",
        "Clear the saved sensor bias.",
        "Reset Calibration",
        Some(MenuAction::GyroReset),
    )?;
    content.heading(
        "Aim tuning",
        "Hold the gyro button to pause while repositioning. In Hold button mode it enables aiming.",
    )?;
    for row in SettingPanel::Gyro.options() {
        if !matches!(row.id, SettingId::GyroPreset | SettingId::GyroActivation) {
            content.option(row.id)?;
        }
    }
    services::action_row_text(
        content,
        "Restore gyro defaults",
        "Turns gyro off and clears calibration.",
        "Reset",
        Some(MenuAction::SettingsResetGroup(SettingsGroup::Controls)),
    )
}

/// Keeps the moving dot inside the preview at full deflection.
fn reticle([cx, cy]: [f32; 2], [w, h]: [f32; 2], r: f32, [x, y]: [f32; 2]) -> [f32; 4] {
    let x = cx + x * (w * 0.5 - r);
    let y = cy + y * (h * 0.5 - r);
    [x - r, y - r, x + r, y + r]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn panel_exposes_each_preset_calibration_and_tuning() {
        let mut view =
            crate::test_support::settings_view(SettingPanel::Gyro.section().definition().name);
        view.touch_input = true;
        view.settings.gyro.synthetic = true;
        view.settings.gyro.preview = [1., -1.];
        let (_, hits, _) = crate::review_tests::paint(Default::default(), |canvas| {
            let mut content = Content {
                canvas,
                view: &view,
                span: [100., 900.],
                column_width: 800.,
                y: 100.,
                translate: &|_| None,
                nested: false,
            };
            draw(&mut content).unwrap();
        });
        let has = |a| hits.iter().any(|(action, _)| *action == a);
        assert!(
            has(MenuAction::GyroCalibrate)
                && has(MenuAction::GyroReset)
                && has(MenuAction::GyroRecenter)
        );
        for i in 0..PRESETS.len() {
            assert!(has(MenuAction::SettingsOption(
                SettingId::GyroPreset.index() as u16,
                i as i32
            )))
        }
        assert!(has(MenuAction::SettingsFavorite(
            SettingId::GyroSensitivity
        )));
        let sensitivity = SettingId::GyroSensitivity.definition();
        for stop in [sensitivity.min, sensitivity.default, sensitivity.max] {
            assert!(has(MenuAction::SettingsOption(
                sensitivity.id.index() as u16,
                stop
            )));
        }
        assert_eq!(
            reticle([50., 25.], [100., 50.], 2., view.settings.gyro.preview),
            [96., 0., 100., 4.]
        );
    }
}

//! Converts screen-owned physical motion into a single turn for the camera authority.
use crate::{platform_devices::ingress, shell_adapters::gyro::GyroPanel};
use bevy::{prelude::*, window::PrimaryWindow};
use client_state::{GyroTurn, RuntimeSettings, ScreenFocus, SemanticInputSnapshot};
use launcher::menu::settings_options::gyro::GyroView;
use semantic_input::{
    Action, GyroActivation, GyroCalibrator, GyroProcessor, GyroSample, GyroSettings, touch,
};

#[derive(Resource, Default)]
pub(crate) struct GyroRuntime {
    samples: Vec<GyroSample>,
    processor: GyroProcessor,
    calibration: Option<(u64, GyroCalibrator)>,
    previewing: bool,
    pub(crate) synthetic: bool,
}
impl session_scope::ProcessScoped for GyroRuntime {}

impl GyroRuntime {
    /// Filters a batch for one destination. Menu or ratchet history must not leak into gameplay.
    fn process(
        &mut self,
        settings: &GyroSettings,
        mut live: Option<&mut GyroView>,
        play: bool,
    ) -> ([f32; 2], Option<[f32; 3]>) {
        let mut turn = [0_f32; 2];
        let mut bias = None;
        let preview = live.is_some();
        if preview != self.previewing || (!play && !preview) {
            self.processor = Default::default();
            self.previewing = preview;
        }
        if let Some(view) = live.as_deref_mut()
            && std::mem::take(&mut view.recenter)
        {
            self.processor.recenter();
            view.preview = [0.; 2];
        }
        if !live.as_ref().is_some_and(|v| v.calibrating) {
            self.calibration = None;
        }
        if !play && !preview {
            return (turn, None);
        }
        for &sample in &self.samples {
            let output = self.processor.process(sample, settings);
            if let Some(view) = live.as_deref_mut() {
                view.speed_deg_s = output.speed_deg_s;
                view.preview = output.preview;
                if view.calibrating {
                    if self
                        .calibration
                        .as_ref()
                        .is_none_or(|(revision, _)| *revision != view.revision)
                    {
                        self.calibration = Some((view.revision, GyroCalibrator::default()));
                    }
                    let Some((_, calibrator)) = &mut self.calibration else {
                        continue;
                    };
                    let result = calibrator.push(sample);
                    view.progress = calibrator.progress();
                    view.speed_deg_s = calibrator.speed_deg_s;
                    match result {
                        Ok(None) => continue,
                        Ok(Some(measured)) => {
                            bias = Some(measured.bias_rad_s);
                            view.status = "Calibrated";
                            view.recommended = Some(measured.recommended_tightening());
                            self.processor = Default::default();
                        }
                        Err(message) => view.status = message,
                    }
                    view.calibrating = false;
                    self.calibration = None;
                }
            } else if play {
                for (v, delta) in turn.iter_mut().zip(output.turn_deg) {
                    *v += delta;
                }
            }
        }
        (turn.map(|v| v.clamp(-180., 180.)), bias)
    }
}

/// A gameplay frame must retain focus and scene ownership through UI dispatch.
fn gameplay_allowed(focused: bool, gameplay: bool, focus: &ScreenFocus) -> bool {
    focused && gameplay && !focus.menu_visible && !focus.ui_focused && !focus.absorbs_input
}

/// Calibration and preview share the panel lifetime. Closing it cancels both immediately.
fn sensor_requested(
    focused: bool,
    panel_open: bool,
    enabled: bool,
    gameplay: impl FnOnce() -> bool,
) -> bool {
    focused && (panel_open || (enabled && gameplay()))
}

/// Drains even on a blocked frame so discarded motion cannot replay after a screen closes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sample_gyro(
    mut gyro: ResMut<GyroRuntime>,
    mut turn: ResMut<GyroTurn>,
    settings: Res<RuntimeSettings>,
    mut panel: GyroPanel,
    focus: Res<ScreenFocus>,
    window: Option<Single<&Window, With<PrimaryWindow>>>,
    cursor: Option<Res<client_state::CursorFocus>>,
    driven: Option<Res<client_state::DrivenInput>>,
    input: Res<SemanticInputSnapshot>,
    physical: Res<super::SemanticInputRuntime>,
    fov: Option<Res<client_presentation::camera::CameraFovInputs>>,
) {
    let config = settings.user_settings_update().1.gyro;
    let open = panel.open();
    let focused = driven.is_some() || window.is_some_and(|w| w.focused);
    let enabled = config.activation != GyroActivation::Off;
    let active = sensor_requested(focused, open, enabled, || {
        input.snapshot().is_some()
            && !physical.previous.window_focus_lost
            && gameplay_allowed(
                driven.is_some() || cursor.is_none_or(|c| c.available()),
                panel.gameplay(),
                &focus,
            )
    });
    ingress::set_platform_gyro_active(active);
    turn.0 = [0.; 2];
    ingress::drain_platform_gyro_samples(&mut gyro.samples);
    if !open || !focused {
        if gyro.previewing {
            let live = panel.view();
            if live.calibrating {
                live.status = "Calibration cancelled";
                live.calibrating = false;
                live.progress = 0.;
            }
            live.speed_deg_s = 0.;
            live.preview = [0.; 2];
        }
        if !active && !gyro.previewing {
            gyro.processor = Default::default();
            return;
        }
    }
    let contacts = &physical.previous.touches;
    let touching = contacts
        .iter()
        .any(|t| t.hit_id == Some(touch::LOOK_SURFACE));
    let dragging = contacts
        .iter()
        .any(|t| t.hit_id.is_some_and(touch::is_look_source) && t.delta != [0.; 2]);
    let aiming = input.phase(Action::Use).held
        || fov.is_some_and(|v| v.spyglass_scoping || v.bow_draw_seconds.is_some());
    let engaged = active
        && !open
        && config.engaged(
            aiming,
            touching,
            dragging,
            input.phase(Action::GyroPause).held,
        );
    let live = if open && focused {
        let view = panel.view();
        view.available = ingress::platform_gyro_available();
        view.synthetic = gyro.synthetic;
        Some(view)
    } else {
        None
    };
    let (delta, bias) = gyro.process(&config, live, engaged);
    turn.0 = delta;
    if let Some(bias) = bias {
        panel.save(bias);
    }
}

#[cfg(test)]
mod tests;

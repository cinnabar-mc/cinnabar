use std::sync::Arc;

use bevy::{ecs::system::SystemParam, prelude::*, window::PrimaryWindow};
use client_presentation::camera::FlyCamera;
use client_shell::{
    menu::MenuRuntime,
    ui_resources::{UiPresentationResource, UiRuntimeResource},
};
use client_state::RuntimeSettings;
use launcher::menu::{
    boost::{Action, Goal, Profile, ResultSummary, Status},
    settings_options::SettingsOptions,
};

use crate::{
    present_mode::{DisplayRefresh, PresentModeRuntime},
    runtime::world::ClientWorld,
};

mod trials;
use trials::{Pass, Reading, profiles, recommendation};

#[derive(Clone, Copy)]
struct Scene {
    session: u64,
    dimension: i32,
    window: Entity,
    pixels: [u32; 2],
    camera: Entity,
    transform: Transform,
}

impl Scene {
    fn matches(self, next: Self) -> bool {
        self.session == next.session
            && self.dimension == next.dimension
            && self.window == next.window
            && self.pixels == next.pixels
            && self.camera == next.camera
            && self
                .transform
                .translation
                .distance_squared(next.transform.translation)
                < 1.0
            && self.transform.rotation.dot(next.transform.rotation).abs() > 0.999
    }
}

#[derive(SystemParam)]
pub(crate) struct Environment<'w, 's> {
    world: Res<'w, ClientWorld>,
    ui: Res<'w, UiRuntimeResource>,
    presentation: Res<'w, UiPresentationResource>,
    player: Res<'w, client_state::PlayerRuntime>,
    pacing: Res<'w, crate::frame_pacing::FramePacingRuntime>,
    windows: Query<'w, 's, (Entity, &'static Window), With<PrimaryWindow>>,
    cameras: Query<'w, 's, (Entity, &'static Camera, &'static Transform), With<FlyCamera>>,
    display: Res<'w, DisplayRefresh>,
    present_mode: Res<'w, PresentModeRuntime>,
}

impl Environment<'_, '_> {
    fn scene(&self, menu: &MenuRuntime) -> Result<Scene, &'static str> {
        if self.pacing.window_occluded() {
            return Err("Keep the game window visible and focused to run Boost.");
        }
        let stream = self
            .world
            .stream
            .as_ref()
            .filter(|_| {
                self.presentation.loading_stage().is_none()
                    && !self.world.dimension_transfer.active()
            })
            .ok_or("Open Video settings from a loaded world to run Boost.")?;
        let (window, surface) = self
            .windows
            .single()
            .ok()
            .filter(|(_, window)| {
                window.focused
                    && window.visible
                    && window.physical_width() > 0
                    && window.physical_height() > 0
            })
            .ok_or("Keep the game window visible and focused to run Boost.")?;
        let (camera, _, transform) = self
            .cameras
            .single()
            .ok()
            .filter(|(_, camera, _)| camera.is_active && camera.viewport.is_none())
            .ok_or("Boost needs a single full-window game view.")?;
        if !self
            .presentation
            .renders_game_behind(&self.player, &self.ui, Some(menu))
        {
            return Err("Boost needs the game view to keep rendering behind settings.");
        }
        Ok(Scene {
            session: self.ui.session_id(),
            dimension: stream.current_dimension(),
            window,
            pixels: [surface.physical_width(), surface.physical_height()],
            camera,
            transform: *transform,
        })
    }
}

struct Run {
    goal: Goal,
    scene: Scene,
    settings: Arc<SettingsOptions>,
    video: ui::VideoSettings,
    profiles: Vec<Profile>,
    readings: Vec<Reading>,
    pass: Pass,
}

#[derive(Default)]
pub(crate) struct Boost {
    run: Option<Run>,
    result: Option<(ResultSummary, Arc<SettingsOptions>)>,
    notice: Option<&'static str>,
}

pub(crate) fn drive_boost(
    mut boost: Local<Boost>,
    mut menu: ResMut<MenuRuntime>,
    clock: Res<Time<Real>>,
    settings: Res<RuntimeSettings>,
    environment: Environment,
    mut scale_locked: Local<Option<bool>>,
) {
    if !menu.boost_page() && boost.run.is_none() {
        menu.bypass_change_detection().close_boost();
        return;
    }
    let video = &settings.user_settings_update().1.video;
    let scale_locked = *scale_locked
        .get_or_insert_with(|| crate::camera::render_scale::configured_override().is_some());
    let scene = environment.scene(&menu).and_then(|scene| {
        if scale_locked
            || environment.present_mode.launch_cap_set()
            || menu.boost_settings_overridden()
        {
            return Err(
                "Boost is unavailable while render resolution or FPS is forced for this session.",
            );
        }
        if video.render_mode != ui::RenderMode::Vanilla {
            return Err("Boost is available with the built-in renderer.");
        }
        Ok(scene)
    });
    let action = menu.bypass_change_detection().take_boost_action();
    let (options, _) = menu.settings_snapshot();
    let now = clock.elapsed();
    if let Some(run) = boost.run.take() {
        boost.advance(
            run,
            &mut menu,
            action,
            scene,
            &options,
            video,
            now,
            clock.delta(),
            &environment,
        );
    } else if let Some(action) = action {
        boost.notice = None;
        match action {
            Action::Start(goal) => match scene {
                Ok(scene) => {
                    let baseline = Profile::from_video(video);
                    boost.result = None;
                    boost.run = Some(Run {
                        goal,
                        scene,
                        settings: options,
                        video: video.clone(),
                        profiles: profiles(goal, baseline),
                        readings: Vec::new(),
                        pass: Pass::new(baseline, now),
                    });
                }
                Err(reason) => boost.notice = Some(reason),
            },
            Action::Apply => {
                if scene.is_ok()
                    && let Some((result, measured_settings)) = boost.result.as_mut()
                    && result.can_apply
                    && Arc::ptr_eq(&options, measured_settings)
                {
                    menu.apply_boost(result.before.profile, result.after.profile);
                    result.can_apply = false;
                    boost.notice = Some("Boost settings applied.");
                }
            }
            Action::Undo => {
                if menu.undo_boost() {
                    boost.result = None;
                    boost.notice = Some("Previous graphics settings restored.");
                }
            }
            Action::Share => {
                if let Some((result, _)) = boost.result.as_ref() {
                    boost.notice = Some(share(result.report()));
                }
            }
            _ => {}
        }
    }
    if let Some((result, measured_settings)) = boost.result.as_mut()
        && !Arc::ptr_eq(&menu.settings_snapshot().0, measured_settings)
    {
        result.can_apply = false;
    }
    let status = if let Some(run) = &boost.run {
        Status::Sampling {
            goal: run.goal,
            pass: run.readings.len() + 1,
            total: run.profiles.len(),
        }
    } else {
        boost
            .result
            .as_ref()
            .map_or(Status::Idle, |(result, _)| Status::Result(*result))
    };
    if menu
        .bypass_change_detection()
        .publish_boost(status, scene.err(), boost.notice)
    {
        menu.set_changed();
    }
}

impl Boost {
    #[allow(clippy::too_many_arguments)]
    fn advance(
        &mut self,
        mut run: Run,
        menu: &mut MenuRuntime,
        action: Option<Action>,
        scene: Result<Scene, &'static str>,
        options: &Arc<SettingsOptions>,
        video: &ui::VideoSettings,
        now: std::time::Duration,
        delta: std::time::Duration,
        environment: &Environment,
    ) {
        let mut observed = video.clone();
        Profile::from_video(&run.video).apply(&mut observed);
        let invalid = !scene.is_ok_and(|scene| run.scene.matches(scene))
            || !Arc::ptr_eq(options, &run.settings)
            || observed != run.video;
        if action == Some(Action::Cancel) || !menu.boost_open() || invalid {
            menu.preview_boost(None);
            self.notice = Some(if invalid {
                "Boost stopped because the scene or settings changed."
            } else {
                "Boost cancelled."
            });
            return;
        }
        let applied = Profile::from_video(video) == run.pass.profile
            && environment.present_mode.limit() == run.pass.profile.cap;
        let refresh = environment.display.0.refresh.map(|rate| rate.millihertz());
        match run.pass.update(now, delta, applied, refresh) {
            Ok(None) => self.run = Some(run),
            Ok(Some(reading)) => {
                run.readings.push(reading);
                if let Some(&profile) = run.profiles.get(run.readings.len()) {
                    menu.preview_boost(Some(profile));
                    run.pass = Pass::new(profile, now);
                    self.run = Some(run);
                } else {
                    menu.preview_boost(None);
                    self.result = Some((recommendation(run.goal, &run.readings), run.settings));
                }
            }
            Err(reason) => {
                menu.preview_boost(None);
                self.notice = Some(reason);
            }
        }
    }
}

fn share(report: String) -> &'static str {
    #[cfg(target_os = "android")]
    {
        if client_shell::platform_text::share_text(&report) {
            "Android sharing requested."
        } else {
            "Sharing is unavailable. You can take a screenshot of the result."
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        if client_ui::ui_runtime::PlatformClipboard
            .write_text(report)
            .is_ok()
        {
            "Result copied."
        } else {
            "Clipboard unavailable. You can take a screenshot of the result."
        }
    }
}

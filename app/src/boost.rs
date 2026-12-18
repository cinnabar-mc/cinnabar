use std::sync::Arc;

use bevy::{
    ecs::system::{NonSendMarker, SystemParam},
    prelude::*,
    window::PrimaryWindow,
};
use client_presentation::camera::FlyCamera;
use client_shell::{
    menu::MenuRuntime,
    ui_resources::{FrameInputOwner, UiPresentationResource, UiRuntimeResource},
};
use client_state::RuntimeSettings;
use launcher::menu::{
    MenuScreen,
    boost::{Action, Goal, Profile, ResultSummary, Status},
    settings_options::{SettingsGroup, SettingsOptions},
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
    display_timing: Option<render_model::DisplayTiming>,
    camera: Entity,
    transform: Transform,
}

impl Scene {
    fn matches(self, next: Self) -> bool {
        self.session == next.session
            && self.dimension == next.dimension
            && self.window == next.window
            && self.pixels == next.pixels
            && self.display_timing == next.display_timing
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
pub(crate) struct Frame<'w, 's> {
    boost: Local<'s, Boost>,
    scale_locked: Local<'s, Option<bool>>,
    clock: Option<Res<'w, Time<Real>>>,
    presentation: Option<Res<'w, UiPresentationResource>>,
    input_owner: Option<Res<'w, FrameInputOwner>>,
    pacing: Option<Res<'w, crate::frame_pacing::FramePacingRuntime>>,
    windows: Query<'w, 's, (Entity, &'static Window), With<PrimaryWindow>>,
    cameras: Query<'w, 's, (Entity, &'static Camera, &'static Transform), With<FlyCamera>>,
    display: Option<Res<'w, DisplayRefresh>>,
    present_mode: Option<Res<'w, PresentModeRuntime>>,
    _main_thread: NonSendMarker,
}

impl Frame<'_, '_> {
    fn scene(
        &self,
        world: &ClientWorld,
        ui: &UiRuntimeResource,
        applying: bool,
    ) -> Result<Scene, &'static str> {
        if self
            .pacing
            .as_ref()
            .is_some_and(|pacing| pacing.window_occluded())
        {
            return Err("Keep the game window visible and focused to run Boost.");
        }
        let session = ui.session_id();
        let stream = world
            .stream
            .as_ref()
            .filter(|_| {
                self.presentation.as_ref().is_some_and(|presentation| {
                    presentation.loading_stage().is_none()
                        && presentation.startup().is_released_for(session)
                }) && !world.dimension_transfer.active()
            })
            .ok_or("Open Video settings from a loaded world to run Boost.")?;
        if !self.input_owner.as_ref().is_some_and(|owner| {
            owner.0 == client_ui::ui_runtime::scene_stack::Scene::Menu(MenuScreen::Settings)
        }) {
            return Err("Boost needs Video settings in front of the game view.");
        }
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
        let display_timing = if cfg!(target_os = "android") {
            None
        } else if applying {
            crate::frame_pacing::read_display_timing(window)
                .or_else(|| self.display.as_ref().map(|display| display.0))
        } else {
            self.display.as_ref().map(|display| display.0)
        };
        Ok(Scene {
            session,
            dimension: stream.current_dimension(),
            window,
            pixels: [surface.physical_width(), surface.physical_height()],
            display_timing,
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

struct Completed {
    summary: ResultSummary,
    scene: Scene,
    settings: Arc<SettingsOptions>,
    video: ui::VideoSettings,
}

#[derive(Default)]
struct Boost {
    run: Option<Run>,
    result: Option<Completed>,
    notice: Option<&'static str>,
}

impl Frame<'_, '_> {
    pub(crate) fn drive(
        &mut self,
        menu: &mut ResMut<MenuRuntime>,
        world: &ClientWorld,
        ui: &UiRuntimeResource,
        player: &client_state::PlayerRuntime,
        settings: &RuntimeSettings,
    ) {
        if !menu.boost_open() && self.boost.run.is_none() {
            menu.bypass_change_detection().close_boost();
            return;
        }
        let (Some(clock), Some(present_mode)) = (self.clock.as_ref(), self.present_mode.as_ref())
        else {
            return;
        };
        let video = &settings.user_settings_update().1.video;
        let scale_locked = *self
            .scale_locked
            .get_or_insert_with(|| crate::camera::render_scale::configured_override().is_some());
        let action = menu.bypass_change_detection().take_boost_action();
        let scene = self.scene(world, ui, action == Some(Action::Apply)).and_then(|scene| {
            if scale_locked || present_mode.launch_cap_set() || menu.boost_settings_overridden() {
                return Err("Boost is unavailable while render resolution or FPS is forced for this session.");
            }
            if video.render_mode != ui::RenderMode::Vanilla {
                return Err("Boost is available with the built-in renderer.");
            }
            if !self.presentation.as_ref().is_some_and(|presentation| {
                presentation.renders_game_behind(player, ui, Some(&**menu))
            }) {
                return Err("Boost needs the game view to keep rendering behind settings.");
            }
            Ok(scene)
        });
        let (options, _) = menu.settings_snapshot();
        let now = clock.elapsed();
        let boost = &mut *self.boost;
        if action.is_some() {
            boost.notice = None;
        }
        if let Some(result) = boost.result.as_mut()
            && result.summary.can_apply
            && (scene.is_ok_and(|current| !result.scene.matches(current))
                || video != &result.video
                || !same_video_options(&options, &result.settings))
        {
            result.summary.can_apply = false;
            boost.notice =
                Some("The scene or settings changed. Run Boost again to apply a profile.");
        }
        if let Some(run) = boost.run.take() {
            boost.advance(
                run,
                menu,
                action,
                scene,
                &options,
                video,
                now,
                clock.delta(),
                present_mode.limit(),
                self.display
                    .as_ref()
                    .and_then(|display| display.0.refresh)
                    .map(|rate| rate.millihertz()),
            );
        } else if let Some(action) = action {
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
                        && let Some(result) = boost.result.as_mut()
                        && result.summary.can_apply
                    {
                        menu.apply_boost(
                            result.summary.before.profile,
                            result.summary.after.profile,
                        );
                        result.summary.can_apply = false;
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
                    if let Some(result) = boost.result.as_ref() {
                        boost.notice = Some(share(result.summary.report()));
                    }
                }
                _ => {}
            }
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
                .map_or(Status::Idle, |result| Status::Result(result.summary))
        };
        if menu
            .bypass_change_detection()
            .publish_boost(status, scene.err(), boost.notice)
        {
            menu.set_changed();
        }
    }
}

fn same_video_options(left: &Arc<SettingsOptions>, right: &Arc<SettingsOptions>) -> bool {
    Arc::ptr_eq(left, right)
        || SettingsGroup::Video
            .options()
            .all(|option| left.value(option.id) == right.value(option.id))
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
        effective_cap: render_api::FrameRateLimit,
        refresh_millihertz: Option<u32>,
    ) {
        let mut observed = video.clone();
        Profile::from_video(&run.video).apply(&mut observed);
        let invalid = !scene.is_ok_and(|scene| run.scene.matches(scene))
            || !same_video_options(options, &run.settings)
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
        let applied =
            Profile::from_video(video) == run.pass.profile && effective_cap == run.pass.profile.cap;
        match run.pass.update(now, delta, applied, refresh_millihertz) {
            Ok(None) => self.run = Some(run),
            Ok(Some(reading)) => {
                run.readings.push(reading);
                if let Some(&profile) = run.profiles.get(run.readings.len()) {
                    menu.preview_boost(Some(profile));
                    run.pass = Pass::new(profile, now);
                    self.run = Some(run);
                } else {
                    menu.preview_boost(None);
                    self.result = Some(Completed {
                        summary: recommendation(run.goal, &run.readings),
                        scene: run.scene,
                        settings: run.settings,
                        video: run.video,
                    });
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

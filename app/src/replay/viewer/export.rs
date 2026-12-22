mod encoder;

use super::{
    Playback, ReplayCamera, SPEEDS, TerrainUpload, players::ReplayPlayers, update_playback,
    upload_terrain,
};
use bevy::{
    camera::{NormalizedRenderTarget, RenderTarget},
    ecs::system::SystemParam,
    prelude::{
        App, AppExit, Assets, ButtonInput, Commands, DetectChangesMut, Entity, Handle, Image,
        IntoScheduleConfigs, KeyCode, MessageReader, MessageWriter, On, Projection, Query, Res,
        ResMut, Resource, Single, Time, Update, With,
    },
    render::{
        Extract, ExtractSchedule, Render, RenderApp, RenderSystems,
        camera::ExtractedCamera,
        render_resource::{PipelineCache, TextureUsages},
        view::{
            ViewTarget,
            screenshot::{Screenshot, ScreenshotCaptured},
        },
    },
    time::Real,
    window::WindowCloseRequested,
};
use encoder::{Encoder, Progress};
use launcher::replays::VideoFormat;
use render_scene::{
    ChunkRenderQueue, PipelineWarmupReadiness, SCENE_COLOR_FORMAT, shaderpack::ShaderPackStatus,
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const FPS: u32 = 30;
const LANDSCAPE: [u32; 2] = [1280, 720];
const TIMEOUT: Duration = Duration::from_secs(30);
const CANCELLED: &str = "Video export cancelled";

type ExportView<'w, 's> =
    Single<'w, 's, (&'static mut RenderTarget, &'static mut Projection), With<ReplayCamera>>;

/// What the clip draws, which a video waits for before its first frame.
#[derive(SystemParam)]
struct ExportScene<'w> {
    terrain: Res<'w, TerrainUpload>,
    players: Option<Res<'w, ReplayPlayers>>,
}

impl ExportScene<'_> {
    fn ready(&self) -> bool {
        self.terrain.complete
            && self
                .players
                .as_ref()
                .is_none_or(|players| players.settled())
    }
}

#[derive(Resource)]
struct VideoExport {
    directory: PathBuf,
    automatic: bool,
    /// The window has drawn the exporting panel it keeps while its camera renders the video.
    announced: bool,
    run: Option<ExportRun>,
}

struct ExportRun {
    encoder: Encoder,
    target: Handle<Image>,
    /// Set once the current moment has rendered with all its terrain sorted and uploaded and its
    /// players in their own skins, armour and items.
    rendered: Arc<AtomicBool>,
    previous: RenderTarget,
    saved_playhead: Duration,
    saved_playing: bool,
    step: f64,
    count: u32,
    captured: u32,
    capture: Option<Entity>,
    last_progress: Duration,
}

#[derive(Resource)]
struct ExportWarmup {
    target: Handle<Image>,
    rendered: Arc<AtomicBool>,
}

pub(super) fn install(app: &mut App, directory: PathBuf, automatic: bool) {
    app.insert_resource(VideoExport {
        directory,
        automatic,
        announced: false,
        run: None,
    })
    .add_systems(
        Update,
        advance.after(upload_terrain).before(update_playback),
    );
}

pub(super) fn prepare_rendering(app: &mut App) {
    app.sub_app_mut(RenderApp)
        .add_systems(ExtractSchedule, extract_export_warmup)
        .add_systems(
            Render,
            finish_export_warmup
                .in_set(RenderSystems::Cleanup)
                .run_if(render::terrain_uploads_complete)
                .run_if(render::actor_uploads_complete),
        );
}

fn extract_export_warmup(mut commands: Commands, export: Extract<Res<VideoExport>>) {
    if let Some(run) = export.run.as_ref()
        && !run.rendered.load(Ordering::Acquire)
    {
        commands.insert_resource(ExportWarmup {
            target: run.target.clone(),
            rendered: Arc::clone(&run.rendered),
        });
    } else {
        commands.remove_resource::<ExportWarmup>();
    }
}

fn finish_export_warmup(
    warmup: Option<Res<ExportWarmup>>,
    pipelines: Res<PipelineCache>,
    views: Query<&ExtractedCamera, With<ViewTarget>>,
) {
    if let Some(warmup) = warmup
        && pipelines.waiting_pipelines().next().is_none()
        && views.iter().any(|camera| {
            matches!(&camera.target, Some(NormalizedRenderTarget::Image(image))
                if image.handle == warmup.target)
        })
    {
        warmup.rendered.store(true, Ordering::Release);
    }
}

fn advance(
    mut commands: Commands,
    mut export: ResMut<VideoExport>,
    mut playback: ResMut<Playback>,
    (camera, mut images): (ExportView<'_, '_>, ResMut<Assets<Image>>),
    (input, time): (Res<ButtonInput<KeyCode>>, Res<Time<Real>>),
    (scene, queue, pipelines, shader): (
        ExportScene,
        Res<ChunkRenderQueue>,
        Res<PipelineWarmupReadiness>,
        Option<Res<ShaderPackStatus>>,
    ),
    (mut closing, mut exit): (MessageReader<WindowCloseRequested>, MessageWriter<AppExit>),
) {
    let (mut target, mut projection) = camera.into_inner();
    let now = time.elapsed();
    let closed = closing.read().count() > 0;
    let cancelled = input.just_pressed(KeyCode::Escape) || (export.automatic && closed);
    let failure = match shader.as_deref() {
        Some(ShaderPackStatus::Failed { reason, .. }) if !playback.shader_disabled => Some(reason),
        _ => None,
    };
    if let Some(run) = export.run.as_mut() {
        let result = if let Some(reason) = failure {
            Some(Err(reason.clone()))
        } else if cancelled {
            Some(Err(CANCELLED.into()))
        } else {
            run.advance(&mut commands, &mut playback, now, scene.ready())
        };
        let Some(result) = result else { return };
        let run = export.run.take().expect("export in progress");
        if let Some(entity) = run.capture {
            commands.entity(entity).try_despawn();
        }
        *target = run.previous;
        // Bevy does not notice a new target; a changed projection makes it read the size again.
        projection.set_changed();
        images.remove(run.target.id());
        playback.exporting = false;
        playback.at = run.saved_playhead;
        playback.playing = run.saved_playing;
        report(result, &mut playback, export.automatic, &mut exit);
        return;
    }
    let Some(format) = playback.export_request else {
        return;
    };
    let stopped = failure
        .cloned()
        .or_else(|| cancelled.then(|| CANCELLED.to_owned()));
    if let Some(reason) = stopped {
        playback.export_request = None;
        export.announced = false;
        report(Err(reason), &mut playback, export.automatic, &mut exit);
        return;
    }
    if !scene.ready()
        || queue.pending_len() != 0
        || !pipelines.is_ready()
        || shader.as_deref().is_some_and(|status| {
            matches!(
                status,
                ShaderPackStatus::Idle | ShaderPackStatus::Loading(_)
            )
        })
    {
        playback.message = Some("Preparing replay video".into());
        return;
    }
    if !std::mem::replace(&mut export.announced, true) {
        return;
    }
    export.announced = false;
    playback.export_request = None;
    let size = match format {
        VideoFormat::Landscape => LANDSCAPE,
        VideoFormat::Portrait => [LANDSCAPE[1], LANDSCAPE[0]],
    };
    let speed = SPEEDS[playback.speed];
    let step = f64::from(speed) / f64::from(FPS);
    let count = frame_count(playback.clip.duration(), speed);
    let encoder = match Encoder::start(&export.directory, size, count) {
        Ok(encoder) => encoder,
        Err(error) => {
            report(Err(error), &mut playback, export.automatic, &mut exit);
            return;
        }
    };
    let mut image = Image::new_target_texture(size[0], size[1], SCENE_COLOR_FORMAT, None);
    image.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    let image = images.add(image);
    let previous = std::mem::replace(&mut *target, RenderTarget::Image(image.clone().into()));
    export.run = Some(ExportRun {
        encoder,
        target: image,
        rendered: Arc::default(),
        previous,
        saved_playhead: playback.at,
        saved_playing: playback.playing,
        step,
        count,
        captured: 0,
        capture: None,
        last_progress: now,
    });
    playback.exporting = true;
    playback.at = Duration::ZERO;
    playback.message = Some(format!("Exporting video 0/{count}"));
}

impl ExportRun {
    fn advance(
        &mut self,
        commands: &mut Commands,
        playback: &mut Playback,
        now: Duration,
        scene_ready: bool,
    ) -> Option<Result<PathBuf, String>> {
        match self.encoder.progress.try_recv() {
            Ok(Progress::Finished(result)) => {
                return Some(result.and_then(|()| self.encoder.publish()));
            }
            Ok(Progress::Written) => {
                self.capture = None;
                self.captured += 1;
                playback.at = Duration::from_secs_f64(f64::from(self.captured) * self.step);
                // A frame already rendering for the last pose keeps reporting to the old flag.
                self.rendered = Arc::default();
                self.last_progress = now;
                playback.message =
                    Some(format!("Exporting video {}/{}", self.captured, self.count));
            }
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                return Some(Err("The video encoder stopped unexpectedly".into()));
            }
            Err(crossbeam_channel::TryRecvError::Empty) => {}
        }
        if now.saturating_sub(self.last_progress) > TIMEOUT {
            return Some(Err("The video export stopped making progress".into()));
        }
        if !scene_ready {
            self.rendered = Arc::default();
        }
        if self.capture.is_none()
            && self.captured < self.count
            && self.rendered.load(Ordering::Acquire)
        {
            let send = self.encoder.frames.clone();
            let entity = commands
                .spawn(Screenshot::image(self.target.clone()))
                .observe(move |capture: On<ScreenshotCaptured>| {
                    let image = &capture.image;
                    let data = if image.texture_descriptor.format == SCENE_COLOR_FORMAT {
                        image
                            .data
                            .clone()
                            .ok_or_else(|| "The replay frame was empty".into())
                    } else {
                        Err("The replay frame had an unsupported format".into())
                    };
                    let _ = send.try_send(data);
                })
                .id();
            self.capture = Some(entity);
        }
        None
    }
}

fn frame_count(duration: Duration, speed: f32) -> u32 {
    let ticks = duration.as_nanos() * u128::from(FPS);
    let ticks_per_frame = Duration::from_secs(1).mul_f32(speed).as_nanos();
    ticks.div_ceil(ticks_per_frame).max(1) as u32
}

fn report(
    result: Result<PathBuf, String>,
    playback: &mut Playback,
    automatic: bool,
    exit: &mut MessageWriter<AppExit>,
) {
    let status = match result {
        Ok(path) => {
            bevy::log::info!("Exported replay video to {}", path.display());
            playback.message = Some(format!("Video saved to {}", path.display()));
            AppExit::Success
        }
        Err(error) => {
            bevy::log::error!("Replay video: {error}");
            playback.message = Some(error);
            AppExit::error()
        }
    };
    if automatic {
        exit.write(status);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{
        prelude::{AssetEvent, Camera, Mut, PostUpdate, UVec2},
        render::{camera::camera_system, texture::ManualTextureViews},
        window::{PrimaryWindow, Window, WindowCreated, WindowResized, WindowScaleFactorChanged},
    };

    const WINDOW: UVec2 = UVec2::new(1600, 900);

    fn export_app(directory: &std::path::Path, request: Option<VideoFormat>) -> (App, Entity) {
        let mut app = App::new();
        app.insert_resource(Playback {
            export_request: request,
            ..super::super::tests::playback()
        })
        .add_message::<WindowCloseRequested>()
        .add_message::<WindowCreated>()
        .add_message::<WindowResized>()
        .add_message::<WindowScaleFactorChanged>()
        .add_message::<AssetEvent<Image>>()
        .init_resource::<Assets<Image>>()
        .init_resource::<ManualTextureViews>()
        .add_systems(PostUpdate, camera_system)
        .init_resource::<Time<Real>>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ChunkRenderQueue>()
        .init_resource::<PipelineWarmupReadiness>()
        .insert_resource(ShaderPackStatus::Idle)
        .insert_resource(TerrainUpload {
            pending: None,
            meshes: crossbeam_channel::never(),
            complete: true,
        });
        app.world()
            .resource::<PipelineWarmupReadiness>()
            .set_ready(true);
        let camera = app
            .world_mut()
            .spawn((
                ReplayCamera,
                Camera::default(),
                RenderTarget::default(),
                Projection::default(),
            ))
            .id();
        app.world_mut().spawn((
            PrimaryWindow,
            Window {
                resolution: WINDOW.into(),
                ..Default::default()
            },
        ));
        install(&mut app, directory.to_owned(), request.is_some());
        (app, camera)
    }

    #[test]
    fn escape_cancels_an_export_that_is_still_preparing() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _) = export_app(directory.path(), None);
        for (key, pending) in [
            (KeyCode::KeyA, true),
            (KeyCode::Escape, false),
            (KeyCode::KeyA, true),
        ] {
            let mut input = ButtonInput::default();
            input.press(key);
            app.insert_resource(input);
            app.world_mut().resource_mut::<Playback>().export_request =
                Some(VideoFormat::Landscape);
            app.update();
            assert!(app.world().resource::<VideoExport>().run.is_none());
            let playback = app.world().resource::<Playback>();
            assert_eq!(playback.export_request.is_some(), pending);
        }
    }

    #[test]
    fn closing_the_window_fails_an_unfinished_automatic_export() {
        let directory = tempfile::tempdir().unwrap();
        for (request, fails) in [(Some(VideoFormat::Landscape), true), (None, false)] {
            let (mut app, camera) = export_app(directory.path(), request);
            app.update();
            assert!(app.should_exit().is_none());
            app.world_mut()
                .write_message(WindowCloseRequested { window: camera });
            app.update();
            assert_eq!(app.should_exit().is_some_and(|exit| exit.is_error()), fails);
        }
    }

    #[test]
    fn output_shader_failure_stops_export_and_restores_the_preview() {
        if video_encode::find_ffmpeg().is_err() {
            eprintln!("missing fixture: FFmpeg");
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let (mut app, camera) = export_app(directory.path(), Some(VideoFormat::Portrait));
        let saved_at = app.world().resource::<Playback>().at;
        app.insert_resource(ShaderPackStatus::Ready("pack".into()));
        app.update();
        assert!(!app.world().resource::<Playback>().exporting);
        app.update();
        let run = app.world().resource::<VideoExport>().run.as_ref().unwrap();
        let id = run.target.id();
        app.world_mut().write_message(AssetEvent::Added { id });
        app.update();
        assert!(app.world().resource::<Playback>().exporting);
        let view_size = |app: &App| {
            let camera = app.world().get::<Camera>(camera).unwrap();
            camera.physical_target_size()
        };
        assert_eq!(
            view_size(&app),
            Some(UVec2::new(LANDSCAPE[1], LANDSCAPE[0]))
        );
        app.insert_resource(ShaderPackStatus::Failed {
            pack: "pack".into(),
            reason: "output allocation failed".into(),
        });
        app.update();
        let playback = app.world().resource::<Playback>();
        assert!(!playback.exporting);
        assert_eq!(playback.at, saved_at);
        assert_eq!(
            playback.message.as_deref(),
            Some("output allocation failed")
        );
        assert!(matches!(
            app.world().get::<RenderTarget>(camera),
            Some(RenderTarget::Window(_))
        ));
        assert_eq!(view_size(&app), Some(WINDOW));
        assert!(app.should_exit().unwrap().is_error());
        assert_eq!(directory.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn every_exported_frame_waits_for_its_own_pose_to_finish_rendering() {
        if video_encode::find_ffmpeg().is_err() {
            eprintln!("missing fixture: FFmpeg");
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _) = export_app(directory.path(), Some(VideoFormat::Landscape));
        app.insert_resource(ShaderPackStatus::Ready("pack".into()));
        app.update();
        for frame in 0..3 {
            app.update();
            let at = Duration::from_secs(1).mul_f64(f64::from(frame) / f64::from(FPS));
            assert_eq!(app.world().resource::<Playback>().at, at);
            let export = app.world().resource::<VideoExport>();
            let run = export.run.as_ref().unwrap();
            assert!(run.capture.is_none());
            run.rendered.store(true, Ordering::Release);

            app.update();
            assert_eq!(app.world().resource::<Playback>().at, at);
            let export = app.world().resource::<VideoExport>();
            let encoder = &export.run.as_ref().unwrap().encoder;
            assert!(export.run.as_ref().unwrap().capture.is_some());
            let pixels = vec![0; LANDSCAPE.into_iter().product::<u32>() as usize * 4];
            encoder.frames.send(Ok(pixels)).unwrap();
            test_time::eventually("encoded frame", || !encoder.progress.is_empty());
        }
    }

    #[test]
    fn an_exported_frame_waits_for_the_skins_its_players_wear() {
        if video_encode::find_ffmpeg().is_err() {
            eprintln!("missing fixture: FFmpeg");
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _) = export_app(directory.path(), Some(VideoFormat::Landscape));
        app.insert_resource(ShaderPackStatus::Ready("pack".into()));
        app.update();
        app.update();
        let unsettled = ReplayPlayers::new(
            &app.world().resource::<Playback>().clip,
            Arc::new(assets::RuntimeAssets::diagnostic()),
            crate::tests::player_animation::entities(),
            client_shell::player_skin::LocalPlayerSkin::generated_default("").standard_skin(),
        )
        .unwrap();
        assert!(!unsettled.settled());
        app.insert_resource(unsettled);
        let captures = |app: &mut App, rendered: bool| {
            let export = app.world().resource::<VideoExport>();
            let run = export.run.as_ref().unwrap();
            run.rendered.fetch_or(rendered, Ordering::AcqRel);
            app.update();
            let export = app.world().resource::<VideoExport>();
            export.run.as_ref().unwrap().capture.is_some()
        };
        assert!(!captures(&mut app, true));
        app.world_mut()
            .resource_scope(|world, mut players: Mut<ReplayPlayers>| {
                let clip = &world.resource::<Playback>().clip;
                test_time::eventually("the players' skins", || {
                    players.seek(clip, Duration::ZERO);
                    players.settled()
                });
            });
        assert!(!captures(&mut app, false));
        assert!(captures(&mut app, true));
    }

    #[test]
    fn export_uses_a_frame_for_each_constant_rate_sample_before_the_end() {
        assert_eq!(frame_count(Duration::ZERO, 1.0), 1);
        assert_eq!(frame_count(Duration::from_millis(101), 1.0), 4);
        assert_eq!(frame_count(Duration::from_millis(8300), 1.0), 249);
        assert_eq!(frame_count(Duration::from_secs(30), 0.25), 3600);
    }
}

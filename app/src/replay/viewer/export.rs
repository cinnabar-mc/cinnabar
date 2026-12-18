mod encoder;

use super::{Playback, ReplayCamera, SPEEDS, TerrainUpload, update_playback, upload_terrain};
use crate::args::ReplayVideoFormat;
use bevy::{
    camera::{NormalizedRenderTarget, RenderTarget},
    prelude::{
        App, AppExit, Assets, ButtonInput, Commands, Entity, Handle, Image, IntoScheduleConfigs,
        KeyCode, MessageWriter, On, Query, Res, ResMut, Resource, Single, Time, Update, With,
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
};
use encoder::{Encoder, Progress};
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

#[derive(Resource)]
struct VideoExport {
    directory: PathBuf,
    automatic: bool,
    request: Option<ReplayVideoFormat>,
    run: Option<ExportRun>,
}

struct ExportRun {
    encoder: Encoder,
    target: Handle<Image>,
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

pub(super) fn install(app: &mut App, directory: PathBuf, request: Option<ReplayVideoFormat>) {
    app.insert_resource(VideoExport {
        directory,
        automatic: request.is_some(),
        request,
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
        .add_systems(Render, finish_export_warmup.in_set(RenderSystems::Cleanup));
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
    mut target: Single<&mut RenderTarget, With<ReplayCamera>>,
    mut images: ResMut<Assets<Image>>,
    input: Res<ButtonInput<KeyCode>>,
    time: Res<Time<Real>>,
    (terrain, queue, pipelines, shader): (
        Res<TerrainUpload>,
        Res<ChunkRenderQueue>,
        Res<PipelineWarmupReadiness>,
        Option<Res<ShaderPackStatus>>,
    ),
    mut exit: MessageWriter<AppExit>,
) {
    let now = time.elapsed();
    if let Some(run) = export.run.as_mut() {
        let result = if input.just_pressed(KeyCode::Escape) && run.captured < run.count {
            Some(Err("Video export cancelled".into()))
        } else {
            run.advance(&mut commands, &mut playback, now)
        };
        let Some(result) = result else { return };
        let run = export.run.take().expect("export in progress");
        if let Some(entity) = run.capture {
            commands.entity(entity).try_despawn();
        }
        **target = run.previous;
        images.remove(run.target.id());
        playback.exporting = false;
        playback.at = run.saved_playhead;
        playback.playing = run.saved_playing;
        report(result, &mut playback, export.automatic, &mut exit);
        return;
    }
    if !export.automatic && input.just_pressed(KeyCode::KeyV) {
        let portrait = input.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
        export.request = Some(if portrait {
            ReplayVideoFormat::Portrait
        } else {
            ReplayVideoFormat::Landscape
        });
    }
    let Some(format) = export.request else { return };
    if !terrain.complete
        || queue.pending_len() != 0
        || !pipelines.is_ready()
        || shader.as_deref().is_some_and(|status| {
            matches!(
                status,
                ShaderPackStatus::Idle | ShaderPackStatus::Loading(_)
            )
        })
    {
        playback.export_status = Some("Preparing replay video".into());
        return;
    }
    export.request = None;
    if export.automatic
        && let Some(ShaderPackStatus::Failed { reason, .. }) = shader.as_deref()
    {
        report(Err(reason.clone()), &mut playback, true, &mut exit);
        return;
    }
    let size = match format {
        ReplayVideoFormat::Landscape => LANDSCAPE,
        ReplayVideoFormat::Portrait => [LANDSCAPE[1], LANDSCAPE[0]],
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
    let previous = std::mem::replace(&mut **target, RenderTarget::Image(image.clone().into()));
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
    playback.export_status = Some(format!("Exporting video 0/{count}"));
}

impl ExportRun {
    fn advance(
        &mut self,
        commands: &mut Commands,
        playback: &mut Playback,
        now: Duration,
    ) -> Option<Result<PathBuf, String>> {
        match self.encoder.progress.try_recv() {
            Ok(Progress::Finished(result)) => return Some(result),
            Ok(Progress::Written) => {
                self.capture = None;
                self.captured += 1;
                self.last_progress = now;
                playback.export_status =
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
        if self.capture.is_none()
            && self.captured < self.count
            && self.rendered.load(Ordering::Acquire)
        {
            playback.at = Duration::from_secs_f64(f64::from(self.captured) * self.step);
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
            playback.export_status = Some(format!("Video saved to {}", path.display()));
            AppExit::Success
        }
        Err(error) => {
            bevy::log::error!("Replay video: {error}");
            playback.export_status = Some(error);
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

    #[test]
    fn export_uses_a_frame_for_each_constant_rate_sample_before_the_end() {
        assert_eq!(frame_count(Duration::ZERO, 1.0), 1);
        assert_eq!(frame_count(Duration::from_millis(101), 1.0), 4);
        assert_eq!(frame_count(Duration::from_millis(8300), 1.0), 249);
        assert_eq!(frame_count(Duration::from_secs(30), 0.25), 3600);
    }
}

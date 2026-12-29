//! A requested recording, until its encoder is chosen and the window renders at its size.

use std::time::{Duration, Instant};

use bevy::{prelude::*, window::PrimaryWindow};
use client_presentation::camera::FlyCamera;
use developer_control::{protocol::RecordSettings, server::Reply};
use video_encode::{Encoder, EncoderChoice, EncoderProbe};

use super::{Quitting, Recording, begin, finalizing};

/// How long the encoder probe and the resize may take together.
const TIMEOUT: Duration = Duration::from_secs(10);
/// Updates the camera must hold the new size, so the interface is laid out for it too.
const SETTLED_UPDATES: u32 = 3;

#[derive(Resource)]
pub(super) struct PendingRecording {
    settings: RecordSettings,
    reply: Reply,
    /// Giving up or quitting drops it, which stops its test encode.
    probe: EncoderProbe,
    chosen: Option<Encoder>,
    /// The size asked for; without one the recording follows the window.
    size: Option<UVec2>,
    /// Consecutive updates rendered at `size`, up to [`SETTLED_UPDATES`].
    settled: u32,
    restore_size: Option<UVec2>,
    since: Instant,
}

impl session_scope::ProcessScoped for PendingRecording {}

/// Starts a recording and replies once its first frame is being captured. Software without a
/// size begins at once; otherwise the probe and the resize finish first.
pub(crate) fn request(world: &mut World, settings: RecordSettings, reply: Reply) {
    if world.contains_resource::<Quitting>() {
        reply.send(Err("the client is quitting".to_owned()));
        return;
    }
    if world.contains_resource::<Recording>() || world.contains_resource::<PendingRecording>() {
        reply.send(Err(
            "a recording is already running; stop it first".to_owned()
        ));
        return;
    }
    if finalizing(world) {
        reply.send(Err(
            "the last recording is still being written; wait for record_stop to reply".to_owned(),
        ));
        return;
    }
    let prepared = settings
        .validate()
        .and_then(|()| video_encode::find_ffmpeg())
        .and_then(|ffmpeg| Ok((ffmpeg, window_size(world).ok_or("no primary window")?)));
    let (ffmpeg, current) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            reply.send(Err(error));
            return;
        }
    };
    let size = settings.size.map(UVec2::from_array);
    if settings.encoder == EncoderChoice::Libx264 && size.is_none() {
        reply.send(begin(world, &settings, Encoder::Software, current, None));
        return;
    }
    let resized = size.filter(|size| *size != current);
    if let Some(size) = resized {
        set_window_size(world, size);
    }
    let probe = EncoderProbe::start(
        ffmpeg,
        settings.encoder,
        settings.codec,
        settings.fps,
        size.unwrap_or(current).to_array(),
    );
    world.insert_resource(PendingRecording {
        settings,
        reply,
        probe,
        chosen: None,
        size,
        settled: 0,
        restore_size: resized.map(|_| current),
        since: Instant::now(),
    });
}

/// Gives up on a pending recording, telling its controller `reason`.
pub(super) fn cancel(world: &mut World, reason: &str) {
    if let Some(pending) = world.remove_resource::<PendingRecording>() {
        pending.reply.send(Err(reason.to_owned()));
    }
}

/// Begins the pending recording once it is ready, or gives up and restores the window.
pub(super) fn advance(world: &mut World) {
    let Some(mut pending) = world.remove_resource::<PendingRecording>() else {
        return;
    };
    if pending.chosen.is_none() {
        pending.chosen = pending.probe.poll();
    }
    // Checked until the start, since the window can change again while the probe runs.
    let window = window_size(world);
    let rendered = window.is_some() && rendered_size(world) == window;
    pending.settled = if rendered && pending.size.is_none_or(|size| window == Some(size)) {
        (pending.settled + 1).min(SETTLED_UPDATES)
    } else {
        0
    };
    let expired = pending.since.elapsed() >= TIMEOUT;
    let outcome = match (pending.chosen, window) {
        // Late readiness does not count: the controller may have given up on the reply.
        (Some(encoder), Some(size)) if !expired && pending.settled == SETTLED_UPDATES => {
            if encoder == Encoder::Software && pending.settings.encoder != EncoderChoice::Libx264 {
                warn!(
                    "developer recording: no working {:?} encoder; using software",
                    pending.settings.encoder
                );
            }
            begin(
                world,
                &pending.settings,
                encoder,
                size,
                pending.restore_size,
            )
        }
        _ if !expired => {
            world.insert_resource(pending);
            return;
        }
        (None, _) => Err("the encoder probe did not finish".to_owned()),
        (Some(_), _) => Err(format!(
            "the window did not settle at {:?} in time and renders at {:?}; launch the client headless",
            pending.size.or(window).map(|size| size.to_array()),
            rendered_size(world).map(|size| size.to_array()),
        )),
    };
    if outcome.is_err()
        && let Some(size) = pending.restore_size
    {
        set_window_size(world, size);
    }
    pending.reply.send(outcome);
}

fn window_size(world: &mut World) -> Option<UVec2> {
    let mut windows = world.query_filtered::<&Window, With<PrimaryWindow>>();
    windows.single(world).ok().map(Window::physical_size)
}

/// The size the gameplay camera draws at, which the captures share.
fn rendered_size(world: &mut World) -> Option<UVec2> {
    let mut cameras = world.query_filtered::<&Camera, With<FlyCamera>>();
    cameras.iter(world).next()?.physical_target_size()
}

pub(super) fn set_window_size(world: &mut World, size: UVec2) {
    let mut windows = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
    if let Ok(mut window) = windows.single_mut(world) {
        window.resolution.set_physical_resolution(size.x, size.y);
    }
}

#[cfg(test)]
mod tests;

use std::time::{Duration, Instant};

use bevy::{diagnostic::FrameCount, prelude::*, render::render_resource::TextureFormat};
use client_interaction::movement::MovementTicker;
use crossbeam_channel::{Receiver, Sender};
use developer_control::{protocol::InputCommand, server::Reply};
use serde::Serialize;
use serde_json::{Value, json};

use crate::hud_tools::FrameCapture;

const MAX_TICKS: u32 = 120;
const MAX_FRAMES: usize = 2048;
const MAX_PENDING: usize = 16;
const TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Resource)]
pub(super) struct ScreenSamples {
    reply: Reply,
    started: Instant,
    session: u64,
    start_tick: u64,
    end_tick: u64,
    rect: [u8; 4],
    min_delta: u8,
    sender: Sender<Readback>,
    receiver: Receiver<Readback>,
    frames: Vec<Sample>,
    pending: usize,
}

#[derive(Serialize)]
struct Sample {
    frame_count: u32,
    client_tick: u64,
    dominant_rgb: Option<[usize; 3]>,
}

type Readback = (usize, Result<[usize; 3], String>);

pub(super) fn start(
    world: &mut World,
    rect: [u8; 4],
    min_delta: u8,
    ticks: u32,
    input: Option<&InputCommand>,
    reply: Reply,
) {
    match prepare(world, rect, min_delta, ticks, input, reply) {
        Ok(samples) => world.insert_resource(samples),
        Err((reply, error)) => reply.send(Err(error)),
    }
}

fn prepare(
    world: &mut World,
    rect: [u8; 4],
    min_delta: u8,
    ticks: u32,
    input: Option<&InputCommand>,
    reply: Reply,
) -> Result<ScreenSamples, (Reply, String)> {
    let [x1, y1, x2, y2] = rect;
    let movement = world.resource::<MovementTicker>();
    let start_tick = movement.completed_tick();
    let session = movement.session_generation();
    let error = if world.contains_resource::<ScreenSamples>() {
        Some("screen samples are already being collected")
    } else if x1 >= x2 || y1 >= y2 || x2 > 100 || y2 > 100 || min_delta == 0 {
        Some("sample_screen needs a nonempty percentage rectangle and a positive min_delta")
    } else if !(1..=MAX_TICKS).contains(&ticks) {
        Some("sample_screen ticks must be in 1..=120")
    } else if !movement.is_session_active() {
        Some("sample_screen needs an active movement session")
    } else if !crate::hud_tools::has_offscreen_target(world) {
        Some("sample_screen needs a hidden render target")
    } else {
        None
    };
    if let Some(error) = error {
        return Err((reply, error.into()));
    }
    let Some(end_tick) = start_tick.checked_add(u64::from(ticks)) else {
        return Err((reply, "sample_screen end tick overflowed".into()));
    };
    if let Some(command) = input
        && let Err(error) = super::input::apply(world, command)
    {
        return Err((reply, error));
    }
    let (sender, receiver) = crossbeam_channel::bounded(MAX_PENDING);
    Ok(ScreenSamples {
        reply,
        started: Instant::now(),
        session,
        start_tick,
        end_tick,
        rect,
        min_delta,
        sender,
        receiver,
        frames: Vec::new(),
        pending: 0,
    })
}

pub(super) fn sample_frame(world: &mut World) {
    let Some(mut samples) = world.remove_resource::<ScreenSamples>() else {
        return;
    };
    let movement = world.resource::<MovementTicker>();
    if !movement.is_session_active() || movement.session_generation() != samples.session {
        samples
            .reply
            .send(Err("movement session changed during screen sampling".into()));
        return;
    }
    let tick = movement.completed_tick();
    let frame = world.resource::<FrameCount>().0;
    match samples.advance(tick, frame, world) {
        Ok(None) => world.insert_resource(samples),
        Ok(Some(result)) => samples.reply.send(Ok(result)),
        Err(error) => samples.reply.send(Err(error)),
    }
}

impl ScreenSamples {
    fn advance(
        &mut self,
        tick: u64,
        frame_count: u32,
        world: &mut World,
    ) -> Result<Option<Value>, String> {
        if tick < self.start_tick {
            return Err("movement session changed during screen sampling".into());
        }
        for (index, result) in self.receiver.try_iter() {
            self.frames[index].dominant_rgb = Some(result?);
            self.pending -= 1;
        }
        let capture_frame = self.frames.last().is_none_or(|last| {
            last.client_tick <= self.end_tick
                && tick <= self.end_tick
                && last.frame_count.wrapping_add(1) == frame_count
        });
        if !capture_frame && self.pending == 0 {
            return Ok(Some(json!({
                "start_tick": self.start_tick,
                "end_tick": self.end_tick,
                "frames": self.frames,
            })));
        }
        if self.started.elapsed() >= TIMEOUT {
            return Err(format!(
                "screen sampling timed out at tick {tick} (end {}, {} readbacks pending)",
                self.end_tick, self.pending,
            ));
        }
        if capture_frame {
            if self
                .frames
                .last()
                .is_some_and(|last| tick < last.client_tick)
            {
                return Err("movement tick went backwards during screen sampling".into());
            }
            if !crate::hud_tools::has_offscreen_target(world) {
                return Err("hidden render target disappeared during screen sampling".into());
            }
            if self.frames.len() == MAX_FRAMES || self.pending == MAX_PENDING {
                return Err("screen sampling exceeded its frame or readback limit".into());
            }
            let index = self.frames.len();
            self.frames.push(Sample {
                frame_count,
                client_tick: tick,
                dominant_rgb: None,
            });
            self.pending += 1;
            let sender = self.sender.clone();
            let rect = self.rect;
            let min_delta = self.min_delta;
            world
                .resource_mut::<FrameCapture>()
                .request_captured(move |captured| {
                    let result = if captured.frame_count == frame_count {
                        count_dominant(&captured.image, rect, min_delta)
                    } else {
                        Err(format!(
                            "missed screen sample for frame {frame_count}; readback shows frame {}",
                            captured.frame_count
                        ))
                    };
                    let _ = sender.try_send((index, result));
                });
        }
        Ok(None)
    }
}

fn count_dominant(image: &Image, rect: [u8; 4], min_delta: u8) -> Result<[usize; 3], String> {
    let format = image.texture_descriptor.format;
    let layout = match format {
        TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb => [0, 1, 2],
        TextureFormat::Bgra8Unorm | TextureFormat::Bgra8UnormSrgb => [2, 1, 0],
        _ => return Err(format!("cannot sample a {format:?} surface")),
    };
    let (width, height) = (image.width() as usize, image.height() as usize);
    let stride = width
        .checked_mul(4)
        .ok_or("screen sample width overflowed")?;
    let len = stride
        .checked_mul(height)
        .ok_or("screen sample size overflowed")?;
    let data = image
        .data
        .as_deref()
        .filter(|bytes| bytes.len() == len)
        .ok_or("screen sample does not have tightly packed pixels")?;
    let [x1, y1, x2, y2] = rect.map(usize::from);
    let (left, top, right, bottom) = (
        width * x1 / 100,
        height * y1 / 100,
        width * x2 / 100,
        height * y2 / 100,
    );
    if left == right || top == bottom {
        return Err("screen sampling rectangle contains no pixels".into());
    }
    let mut counts = [0; 3];
    for row in data.chunks_exact(stride).skip(top).take(bottom - top) {
        for pixel in row[left * 4..right * 4].as_chunks::<4>().0 {
            let [r, g, b] = layout.map(|index| pixel[index]);
            counts[0] += usize::from(r.saturating_sub(g.max(b)) >= min_delta);
            counts[1] += usize::from(g.saturating_sub(r.max(b)) >= min_delta);
            counts[2] += usize::from(b.saturating_sub(r.max(g)) >= min_delta);
        }
    }
    Ok(counts)
}

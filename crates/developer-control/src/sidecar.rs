//! The JSON written beside every recording: `<stem>.capture.json` describes how it was made
//! and `<stem>.events.json` what happened in it. Neither has a field that could hold a server
//! address, an account or an actor's name.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::Serialize;
use uuid::Uuid;
use video_encode::{Codec, Encoder};

mod trackers;
pub use trackers::{ActorTarget, ChunkMilestones, CombatCredit, FrameTimes};

/// Raised when a reader of the previous version would misread a file.
pub const SCHEMA: u32 = 1;

/// Where the recorded session's server runs; ordered so the furthest one seen wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerType {
    #[default]
    None,
    Local,
    Remote,
}

impl ServerType {
    /// Keeps only whether `address` names this machine.
    pub fn of_address(address: &str) -> Self {
        if crate::is_loopback(address) {
            Self::Local
        } else {
            Self::Remote
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Build {
    pub version: String,
    /// `unknown` unless the build set `CINNABAR_BUILD_COMMIT`.
    pub commit: String,
    pub profile: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PackSource {
    Server,
    Global,
}

/// An active resource pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResourcePack {
    source: PackSource,
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

impl ResourcePack {
    /// A pack the server chose, so its name is left out and only a numeric version is kept.
    pub fn server(id: Uuid, version: &str) -> Self {
        Self {
            source: PackSource::Server,
            id: id.to_string(),
            version: numeric_version(version),
            name: None,
        }
    }

    /// A pack this player installed; `name` must already be safe to share.
    pub fn global(id: Uuid, name: Option<String>) -> Self {
        Self {
            source: PackSource::Global,
            id: id.to_string(),
            version: None,
            name,
        }
    }
}

/// The `major.minor.patch` of a semantic version. A label after it can say anything, and four
/// numbers are an address, so those are dropped and refused.
fn numeric_version(version: &str) -> Option<String> {
    let core = version.split(['-', '+']).next()?;
    let numbers = core
        .split('.')
        .map(|part| part.parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    let [major, minor, patch] = numbers[..] else {
        return None;
    };
    Some(format!("{major}.{minor}.{patch}"))
}

/// What was drawn when the recording began; events report later changes.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Scene {
    pub shader_pack: Option<String>,
    pub resource_packs: Vec<ResourcePack>,
    /// The render distance setting, in chunks.
    pub render_distance: Option<u32>,
    /// How far simplified terrain was drawn, in chunks; `None` while it was not.
    pub horizon_lod_chunks: Option<u32>,
}

/// How the finished recording turned out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// The encoder that wrote the video, which can differ from the one requested.
    pub encoder: Encoder,
    /// Captured size, before the encoder crops odd sides.
    pub size: [u32; 2],
    pub frames: u64,
    pub dropped_frames: u64,
    pub filled_frames: u64,
    /// The video, its audio and every capture finished without an error.
    pub complete: bool,
}

/// Facts fixed before the first frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setup {
    pub build: Build,
    pub os: String,
    pub gpu: Option<String>,
    pub fixed_clock: bool,
    pub fps: u32,
    pub codec: Codec,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Resolution {
    width: u32,
    height: u32,
}

/// The `<stem>.capture.json` document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Manifest {
    schema: u32,
    video: String,
    build: Build,
    os: String,
    gpu: Option<String>,
    server_type: ServerType,
    fixed_clock: bool,
    resolution: Resolution,
    fps: u32,
    codec: Codec,
    encoder: &'static str,
    frames: u64,
    dropped_frames: u64,
    filled_frames: u64,
    #[serde(flatten)]
    scene: Scene,
    complete: bool,
    verified_realtime: bool,
}

impl Manifest {
    pub fn new(
        video: &Path,
        setup: Setup,
        server_type: ServerType,
        scene: Scene,
        outcome: Outcome,
    ) -> Self {
        let [width, height] = video_encode::encoded_size(outcome.size);
        Self {
            schema: SCHEMA,
            video: file_name(video),
            build: setup.build,
            os: setup.os,
            gpu: setup.gpu,
            server_type,
            fixed_clock: setup.fixed_clock,
            resolution: Resolution { width, height },
            fps: setup.fps,
            codec: setup.codec,
            encoder: outcome.encoder.ffmpeg_name(setup.codec),
            frames: outcome.frames,
            dropped_frames: outcome.dropped_frames,
            filled_frames: outcome.filled_frames,
            scene,
            complete: outcome.complete,
            verified_realtime: verified_realtime(setup.fixed_clock, outcome),
        }
    }

    pub fn verified_realtime(&self) -> bool {
        self.verified_realtime
    }
}

/// Whether the video is an unaltered wall-clock capture: no stepped clock and no frame missing.
fn verified_realtime(fixed_clock: bool, outcome: Outcome) -> bool {
    !fixed_clock
        && outcome.complete
        && outcome.frames > 0
        && outcome.dropped_frames == 0
        && outcome.filled_frames == 0
}

/// Something worth cutting to, flattened into its row beside `kind`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventKind {
    /// The scripted camera reached a keyframe.
    CameraKeyframe {
        index: usize,
        position: [f32; 3],
        yaw: f32,
        pitch: f32,
    },
    PackChanged {
        resource_packs: Vec<ResourcePack>,
    },
    /// The shader pack being drawn changed; without one, Vanilla rendering took over.
    ShaderToggled {
        shader_pack: Option<String>,
    },
    /// The server hurt an actor this player had just attacked.
    CombatHit {
        target: ActorTarget,
    },
    /// An actor this player had recently attacked died.
    Kill {
        target: ActorTarget,
    },
    /// The loaded column count first reached a round number.
    ChunkMilestone {
        milestone: usize,
        loaded_columns: usize,
    },
    /// Every frame rendered over about a second of real time, captured or not.
    FrameTimeSample {
        fps: f64,
        mean_ms: f64,
        p99_ms: f64,
        max_ms: f64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Event {
    /// The last movement tick simulated before the frame, as in screenshot replies.
    pub tick: u64,
    /// The video frame, from zero, that first shows the event.
    pub frame_index: u64,
    /// That frame's position in the video.
    pub timestamp_ms: u64,
    #[serde(flatten)]
    pub kind: EventKind,
}

/// The `<stem>.events.json` document, in frame order.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EventLog {
    schema: u32,
    video: String,
    fps: u32,
    fixed_clock: bool,
    events: Vec<Event>,
}

impl EventLog {
    pub fn new(video: &Path, fps: u32, fixed_clock: bool) -> Self {
        Self {
            schema: SCHEMA,
            video: file_name(video),
            fps,
            fixed_clock,
            events: Vec::new(),
        }
    }

    pub fn push(&mut self, tick: u64, frame_index: u64, kind: EventKind) {
        self.events.push(Event {
            tick,
            frame_index,
            timestamp_ms: frame_index * 1000 / u64::from(self.fps.max(1)),
            kind,
        });
    }

    pub fn events(&self) -> &[Event] {
        &self.events
    }
}

/// The name alone: a full path holds the user's home folder. A Windows path can be given on
/// another platform, even joined onto a folder there, so either separator then ends a folder;
/// otherwise a backslash is an ordinary character.
fn file_name(video: &Path) -> String {
    let path = video.to_string_lossy();
    let windows = path.starts_with("//") || path.split('/').any(starts_windows_path);
    if windows {
        path.rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_owned()
    } else {
        let name = video.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }
}

/// Whether `part` begins with a drive such as `C:` or a `\\server` share.
fn starts_windows_path(part: &str) -> bool {
    matches!(
        part.as_bytes(),
        [b'\\', b'\\', ..] | [_, b':'] | [_, b':', b'\\', ..]
    )
}

/// Where `video`'s sidecars go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarPaths {
    pub manifest: PathBuf,
    pub events: PathBuf,
}

impl SidecarPaths {
    pub fn of(video: &Path) -> Self {
        Self {
            manifest: video.with_extension("capture.json"),
            events: video.with_extension("events.json"),
        }
    }

    /// Removes an earlier `video` and its files, so a failure never leaves them to pass for
    /// this recording. The video goes last and stays if its files cannot be removed.
    pub fn clear(&self, video: &Path) -> io::Result<()> {
        for path in [&self.manifest, &self.events, video] {
            match fs::remove_file(path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        Ok(())
    }

    /// Replaces each file in one step, so a reader never sees part of one.
    pub fn write(&self, manifest: &Manifest, events: &EventLog) -> io::Result<()> {
        write_atomic(&self.events, events)?;
        write_atomic(&self.manifest, manifest)
    }
}

fn write_atomic(path: &Path, document: &impl Serialize) -> io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(document)?;
    bytes.push(b'\n');
    let staged = path.with_file_name(format!("{}.tmp", uuid::Uuid::new_v4()));
    fs::write(&staged, bytes)
        .and_then(|()| fs::rename(&staged, path))
        .inspect_err(|_| {
            let _ = fs::remove_file(&staged);
        })
}

#[cfg(test)]
mod tests;

//! The wire: one JSON request per line carrying the token, an id and a `cmd`.

use std::path::{Component, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{camera::CameraPath, sidecar::SidecarPaths};
use video_encode::{Codec, EncoderChoice};

/// Bedrock view angles in degrees: yaw 0 faces +Z (south), yaw 90 faces -X (west) and positive
/// pitch looks down. The picture tilt in `state.view_tilt` has the opposite pitch sign.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Look {
    pub yaw: f32,
    pub pitch: f32,
    /// Added to the current view instead of replacing it.
    #[serde(default)]
    pub relative: bool,
    /// Frames to turn over; zero snaps.
    #[serde(default)]
    pub frames: u32,
}

/// A target to aim at, so callers never supply a pitch sign. Exactly one selector is set.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct LookAt {
    /// Unique id of a tracked actor reported by the state snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unique_id: Option<i64>,
    /// Absolute world target `[x, y, z]`, used when no actor id is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<[f32; 3]>,
    /// Frames to turn over; zero snaps.
    #[serde(default)]
    pub frames: u32,
}

impl<'de> Deserialize<'de> for LookAt {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            #[serde(default)]
            unique_id: Option<i64>,
            #[serde(default)]
            position: Option<[f32; 3]>,
            #[serde(default)]
            frames: u32,
        }
        let wire = Wire::deserialize(deserializer)?;
        if wire.unique_id.is_some() == wire.position.is_some() {
            return Err(serde::de::Error::custom(
                "look_at needs exactly one of unique_id or position",
            ));
        }
        if wire
            .position
            .is_some_and(|point| !point.into_iter().all(f32::is_finite))
        {
            return Err(serde::de::Error::custom("look_at position must be finite"));
        }
        Ok(Self {
            unique_id: wire.unique_id,
            position: wire.position,
            frames: wire.frames,
        })
    }
}

/// Held movement: each axis in -1..=1 holds the bound key for that direction.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Move {
    #[serde(default)]
    pub forward: f32,
    #[serde(default)]
    pub strafe: f32,
}

/// A wheel delta uses lines unless `pixels` selects window-logical pixels.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scroll {
    #[serde(default)]
    pub x: f32,
    pub y: f32,
    #[serde(default)]
    pub pixels: bool,
}

/// Absolute pointer position in logical window pixels, measured from its top-left corner.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Pointer {
    pub x: f32,
    pub y: f32,
}

impl<'de> Deserialize<'de> for Pointer {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Coordinates {
            x: f32,
            y: f32,
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            Object(Coordinates),
            Pair([f32; 2]),
        }
        Ok(match Wire::deserialize(deserializer)? {
            Wire::Object(Coordinates { x, y }) | Wire::Pair([x, y]) => Self { x, y },
        })
    }
}

/// Scroll distance follows Bevy's wheel sign: positive Y scrolls up.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wheel {
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
    #[serde(default)]
    pub unit: WheelUnit,
}

/// Wheel distances are lines by default, or logical pixels for precise scrolling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WheelUnit {
    #[default]
    Line,
    Pixel,
}

/// Fixed presentation states for hidden sign-in captures; no account material is accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignInFixtureState {
    Waiting,
    Opened,
    BrowserFailed,
    Success,
    Expired,
    Error,
}

/// Synthetic input. Controls are vanilla binding names (`key.jump`, `key.hotbar.1`), Bevy
/// key names as mods bind them (`Digit1`, `KeyF`, `F8`), or `MouseLeft`/`MouseRight`/...
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputCommand {
    #[serde(default)]
    pub hold: Vec<String>,
    #[serde(default)]
    pub release: Vec<String>,
    /// Pressed now and released after `press_frames` frames.
    #[serde(default)]
    pub press: Vec<String>,
    pub press_frames: Option<u32>,
    #[serde(rename = "move")]
    pub movement: Option<Move>,
    pub jump: Option<bool>,
    pub sneak: Option<bool>,
    pub sprint: Option<bool>,
    /// Selects hotbar slot 1..=9 through its binding.
    pub hotbar: Option<u8>,
    pub look: Option<Look>,
    /// Logical window coordinates; `pointer` takes precedence when both are supplied.
    pub cursor: Option<[f32; 2]>,
    /// Text delivered to the focused editor through keyboard messages.
    pub text: Option<String>,
    pub pointer: Option<Pointer>,
    pub wheel: Option<Wheel>,
    /// Compatibility wheel delta; `wheel` takes precedence.
    pub scroll: Option<Scroll>,
    #[serde(default)]
    pub release_all: bool,
    /// Releases everything and hands the window back to the real keyboard and mouse.
    #[serde(default)]
    pub release_control: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Condition {
    /// Every chunk column within `radius` columns of the player is resident.
    ChunksLoaded { radius: u32 },
    /// A screen whose name contains `name` is on top (e.g. `Gameplay`, `Chat`, `Menu`).
    Screen { name: String },
    /// An actor whose type id or name contains `matches` is within `radius` blocks.
    Entity {
        matches: String,
        #[serde(default)]
        radius: Option<f32>,
    },
    /// The local player has spawned into a world.
    InWorld,
    /// A non-looping camera path has reached its last keyframe.
    CameraFinished,
    /// An inventory screen is open and accepts clicks on its cells.
    InventoryReady,
    /// No inventory request is waiting for the server's answer.
    InventorySettled,
    /// `count` client ticks have run since the wait started.
    Ticks { count: u32 },
    /// The player's last simulated tick ended on the ground, or off it when `value` is false.
    Grounded { value: bool },
    /// The player's feet are at least `distance` blocks from where the wait started.
    Moved { distance: f64 },
    /// The player is in this dimension with no transfer in progress.
    Dimension { id: i32 },
    /// The player's health is known and inside the inclusive bounds, in half hearts.
    Health {
        #[serde(default)]
        min: Option<f32>,
        #[serde(default)]
        max: Option<f32>,
    },
    /// The player's own slots hold at least `count` items whose identifier contains `matches`.
    Item {
        matches: String,
        #[serde(default = "default_item_count")]
        count: u32,
    },
    /// A retained message numbered above `after` contains `matches`; `state.chat_received` is the
    /// number of the newest one.
    Chat {
        matches: String,
        #[serde(default)]
        after: u64,
    },
    /// The open server form's title or JSON contains `matches`.
    Form {
        #[serde(default)]
        matches: String,
    },
}

impl Condition {
    /// Whether only the renderer-free client evaluates this condition.
    #[must_use]
    pub const fn renderer_free_only(&self) -> bool {
        match self {
            Self::ChunksLoaded { .. }
            | Self::Screen { .. }
            | Self::Entity { .. }
            | Self::InWorld
            | Self::CameraFinished
            | Self::InventoryReady
            | Self::InventorySettled => false,
            Self::Ticks { .. }
            | Self::Grounded { .. }
            | Self::Moved { .. }
            | Self::Dimension { .. }
            | Self::Health { .. }
            | Self::Item { .. }
            | Self::Chat { .. }
            | Self::Form { .. } => true,
        }
    }
}

fn default_item_count() -> u32 {
    1
}

/// The cells of an open inventory screen that an [`InventoryClick`] can address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InventoryContainer {
    /// Player slots 0..=35: the hotbar is 0..=8, the main inventory 9..=35.
    Inventory,
    /// Armor slots 0..=3, head first.
    Armor,
    /// The offhand, slot 0.
    Offhand,
    /// The open chest or other storage window's cells, from 0.
    Container,
    /// The crafting grid in row-major order: 0..=3 for the inventory screen's 2x2 grid,
    /// 0..=8 for a crafting table's 3x3 grid.
    CraftingInput,
    /// The crafting result, slot 0.
    CraftingOutput,
}

/// Which mouse button a click uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClickButton {
    /// Takes, places, merges or swaps the whole stack.
    #[default]
    Left,
    /// Takes half of a stack with an empty cursor, or places one held item.
    Right,
}

/// One complete click on an open inventory screen's cell, as the player's pointer makes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InventoryClick {
    pub container: InventoryContainer,
    #[serde(default)]
    pub slot: u16,
    #[serde(default)]
    pub button: ClickButton,
    /// Shift-click: moves the stack to the other side of the screen.
    #[serde(default)]
    pub shift: bool,
}

/// How a [`Command::FormRespond`] answers a server form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FormAnswer {
    /// Clicks a menu button by its zero-based index, counting buttons only.
    Button { index: u32 },
    /// Clicks a two-button dialog's first button, or its second when `accept` is false.
    Confirm { accept: bool },
    /// Submits a custom form with one entry per element, labels included; null keeps the
    /// element's own value.
    Submit { values: Vec<Value> },
    /// Closes the form unanswered.
    Close,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordSettings {
    pub path: PathBuf,
    #[serde(default = "default_fps")]
    pub fps: u32,
    #[serde(default)]
    pub codec: Codec,
    /// Hardware that is missing or fails to start falls back to software.
    #[serde(default, skip_serializing_if = "is_default")]
    pub encoder: EncoderChoice,
    /// Even physical pixels the window renders at while recording; omitted keeps its size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<[u32; 2]>,
    /// Advance simulation exactly 1/fps per rendered frame instead of following the wall clock.
    #[serde(default = "default_true")]
    pub fixed_clock: bool,
    /// Also capture the game's mixed audio and mux it into the video.
    #[serde(default = "default_true")]
    pub audio: bool,
}

/// Fastest recording; above any display or upload rate.
pub const MAX_FPS: u32 = 240;
/// Largest requested recording, either way up: 8K, about the most H.264 allows.
pub const MAX_SIZE: [u32; 2] = [7680, 4320];

impl RecordSettings {
    /// Rejects what no encoder could honour and paths that are not a video file, before
    /// anything is changed or removed.
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=MAX_FPS).contains(&self.fps) {
            return Err(format!("`fps` must be from 1 to {MAX_FPS}"));
        }
        if let Some(size) = self.size {
            let [long, short] = MAX_SIZE;
            let fits = size[0].max(size[1]) <= long && size[0].min(size[1]) <= short;
            if !fits || !crate::valid_size(size) || size.iter().any(|side| !side.is_multiple_of(2))
            {
                return Err(format!(
                    "`size` must be [width, height] with even sides from 16 up to {long}x{short}, either way up"
                ));
            }
        }
        if self
            .path
            .components()
            .any(|part| part == Component::ParentDir)
        {
            return Err("`path` must not contain `..`".into());
        }
        if !self
            .path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("mp4"))
        {
            return Err("`path` must name an .mp4 file".into());
        }
        let sidecars = SidecarPaths::of(&self.path);
        let outputs = [self.path.clone(), sidecars.manifest, sidecars.events];
        match outputs
            .into_iter()
            .chain(self.audio_path())
            .find(|output| output.is_dir())
        {
            Some(folder) => Err(format!("{} is a directory", folder.display())),
            None => Ok(()),
        }
    }

    /// Where captured audio goes before it is muxed in; `None` for a silent recording.
    pub fn audio_path(&self) -> Option<PathBuf> {
        self.audio.then(|| self.path.with_extension("wav"))
    }
}

/// Lets a request that uses no newer field reach a client that does not know it.
fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

pub const DEFAULT_FPS: u32 = 60;

fn default_fps() -> u32 {
    DEFAULT_FPS
}

fn default_true() -> bool {
    true
}

/// A local save operation. Omit the action to list saves and inspect server status.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalWorlds {
    #[serde(default)]
    pub action: LocalWorldAction,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum LocalWorldAction {
    #[default]
    List,
    Create {
        name: String,
        #[serde(default)]
        gamemode: WorldGameMode,
        seed: Option<WorldSeed>,
        #[serde(default)]
        flat: bool,
        cheats: Option<bool>,
        #[serde(default)]
        experiments: Vec<String>,
    },
    Import {
        id: String,
        kind: WorldPackKind,
        path: PathBuf,
    },
    Inspect {
        id: String,
    },
    Open {
        id: String,
    },
    AcceptEula,
    Close,
    Delete {
        id: String,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorldGameMode {
    #[default]
    Survival,
    Creative,
    Adventure,
}

/// Text uses the launcher's seed field, including its handling of blank and numeric text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorldSeed {
    Number(i64),
    Text(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorldPackKind {
    #[serde(alias = "behavior")]
    Behaviour,
    Resource,
}

/// A Global Resources screen action; indices follow the last reported lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum GlobalPackAction {
    Activate { index: usize },
    Deactivate { index: usize },
    Apply,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Connect {
        address: String,
        /// Explicit private OAuth cache for an authorized integration test; None uses the menu account.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auth_cache: Option<PathBuf>,
    },
    Disconnect,
    /// Synthetic IMU sample in natural device axes. Rotation is clockwise display quarter-turns.
    GyroSample {
        gyro_rad_s: [f32; 3],
        #[serde(default)]
        gravity: Option<[f32; 3]>,
        dt_s: f32,
        #[serde(default)]
        rotation: i32,
    },
    Input(InputCommand),
    /// Aims at an actor id or world coordinate; the client resolves the Bedrock angles.
    LookAt(LookAt),
    /// Imports a skin image or pack through the same path as the Dressing Room file picker.
    ImportSkin {
        path: PathBuf,
    },
    /// Imports a PNG cape through the same path as the Dressing Room file picker.
    ImportCape {
        path: PathBuf,
    },
    /// A chat line, or a command when it starts with `/`.
    Chat {
        text: String,
    },
    CameraPath(CameraPath),
    /// Samples a resident-render route on real time, independent of game-time clamping.
    CameraPathRealTime(CameraPath),
    CameraRelease,
    /// Installs or removes an original local cape for animation captures.
    TestCape {
        enabled: bool,
    },
    /// Changes a placeholder sign-in fixture enabled at hidden-client startup.
    SignInFixture {
        state: SignInFixtureState,
    },
    /// Presents a signed-in launcher with placeholder accounts; nothing signs in or is saved.
    TestAccounts {
        enabled: bool,
    },
    /// Stages or applies global resource packs as the settings screen does, then reports the
    /// lists and worker status; without an action it only reports.
    GlobalPacks {
        action: Option<GlobalPackAction>,
    },
    LocalWorlds(LocalWorlds),
    /// Replaces the runtime log filter spec layered over the defaults and `RUST_LOG`; the reply
    /// is the resulting `{spec, effective}` filter, or the error when `spec` does not parse.
    LogFilterSet {
        spec: String,
    },
    /// Reports the active log filter as `{spec, effective}`.
    LogFilterGet,
    /// Crashes the client on purpose, so crash capture and the crash window can be exercised.
    Crash {
        kind: CrashKind,
    },
    State,
    /// Opens the player's inventory as the inventory key does. The reply waits until the
    /// screen accepts clicks, but never for the server's answer to anything.
    InventoryOpen,
    /// Closes the open inventory or container screen as the player does, which returns held
    /// and crafting-grid items.
    InventoryClose,
    /// Clicks a cell of the open screen. The reply comes once the client has predicted the
    /// result and queued its request, without waiting for the server.
    InventoryClick(InventoryClick),
    /// Reports the client's own view of the cursor, inventory and crafting grid.
    Inventory,
    /// Answers or closes the open server form. `form_id` must be the one `state.form` reports, so
    /// an answer meant for an earlier form is refused. Only the renderer-free client takes this;
    /// the graphical client answers through its own pointer and keyboard input.
    FormRespond {
        form_id: u32,
        answer: FormAnswer,
    },
    /// Read-only timing and effective-setting observations for a diagnostic benchmark.
    BenchmarkState,
    WaitFor {
        condition: Condition,
        timeout_ms: Option<u64>,
        /// Gives up after this many client ticks instead; only the renderer-free client counts
        /// them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_ticks: Option<u32>,
    },
    Screenshot {
        path: PathBuf,
    },
    SampleScreen {
        rect: [u8; 4],
        min_delta: u8,
        ticks: u32,
        input: Option<InputCommand>,
    },
    RecordStart(RecordSettings),
    RecordStop,
    Quit,
}

/// How [`Command::Crash`] ends the client.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CrashKind {
    Panic,
    AccessViolation,
    StackOverflow,
    Abort,
}

/// A request line split into its envelope and still-unparsed command.
#[derive(Debug)]
pub struct Request {
    pub id: Value,
    pub token: String,
    body: Value,
}

#[derive(Debug)]
pub struct RequestError {
    pub id: Value,
    pub message: String,
    /// Garbage that never presented a token closes the connection.
    pub unauthenticated: bool,
}

impl Request {
    pub fn parse(line: &str) -> Result<Self, RequestError> {
        let mut body: Value = serde_json::from_str(line).map_err(|error| RequestError {
            id: Value::Null,
            message: format!("malformed request: {error}"),
            unauthenticated: true,
        })?;
        let object = body.as_object_mut().ok_or_else(|| RequestError {
            id: Value::Null,
            message: "request must be a JSON object".into(),
            unauthenticated: true,
        })?;
        let id = object.remove("id").unwrap_or(Value::Null);
        let token = match object.remove("token") {
            Some(Value::String(token)) => token,
            _ => {
                return Err(RequestError {
                    id,
                    message: "unauthorized".into(),
                    unauthenticated: true,
                });
            }
        };
        Ok(Self { id, token, body })
    }

    /// Parsed only after the token checks out.
    pub fn command(self) -> Result<Command, String> {
        serde_json::from_value(self.body).map_err(|error| format!("bad command: {error}"))
    }
}

/// The line a controller sends for `command`.
pub fn request_line(id: u64, token: &str, command: &Command) -> String {
    let mut value = serde_json::to_value(command).unwrap_or(Value::Null);
    if let Some(object) = value.as_object_mut() {
        object.insert("id".into(), id.into());
        object.insert("token".into(), token.into());
    }
    value.to_string()
}

/// A reply line: `{"id", "ok", "result" | "error"}`.
pub fn parse_reply(line: &str) -> Result<(Value, Result<Value, String>), String> {
    let mut reply: Value = serde_json::from_str(line).map_err(|error| error.to_string())?;
    let id = reply.get("id").cloned().unwrap_or(Value::Null);
    let outcome = if reply.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(reply
            .get_mut("result")
            .map(Value::take)
            .unwrap_or(Value::Null))
    } else {
        Err(reply
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("client returned no error message")
            .to_owned())
    };
    Ok((id, outcome))
}

#[cfg(test)]
mod tests;

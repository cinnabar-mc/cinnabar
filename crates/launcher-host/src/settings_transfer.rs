//! Moves the player's settings through one readable JSON file, off the input thread.

use crate::{
    desktop::{
        self,
        picker::{self, Filter, PickedFile},
    },
    video_settings::{self, SavedVideoSettings},
};
use anyhow::Context;
use crossbeam_channel::{Receiver, TryRecvError, bounded};
use launcher::{PRODUCT_NAME, menu::settings_options::SettingsOptions};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    fmt, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

/// Identifies this kind of file, whatever its name.
const FORMAT: &str = "cinnabar-settings";
/// Envelope version; the settings inside carry their own schema.
const VERSION: u64 = 1;
/// Name of an export before any number that keeps it from replacing another.
const FILE_STEM: &str = "cinnabar-settings";
const FILE_EXTENSION: &str = "json";
/// Largest file read. The biggest profile that can be saved fits even with full indentation.
const MAX_FILE_BYTES: u64 = 512 * 1024;
/// Mark some text editors put before UTF-8 text.
const BYTE_ORDER_MARK: &[u8] = b"\xef\xbb\xbf";

const FILTER: Filter = Filter {
    title: "Import settings",
    name: "Settings",
    extensions: &[FILE_EXTENSION],
    unavailable_hint: "Install zenity or kdialog and try again.",
    max_bytes: Some(MAX_FILE_BYTES),
};

/// Settings moved through one file.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub settings: SettingsOptions,
    pub video: SavedVideoSettings,
}

impl Profile {
    /// Keeps local choices and publishes both files. A failed profile restores video.
    pub fn save_import(
        &mut self,
        current: &SettingsOptions,
        path: &Path,
        config_root: &Path,
    ) -> anyhow::Result<()> {
        self.settings.prepare_import(current)?;
        let video_path = config_root.join(video_settings::FILE_NAME);
        let previous = if video_path.try_exists()? {
            Some(video_settings::load(config_root)?)
        } else {
            None
        };
        video_settings::save(config_root, self.video).context("save video settings")?;
        if let Err(error) = self.settings.save_import(path) {
            let restored = match previous {
                Some(video) => video_settings::save(config_root, video),
                None => fs::remove_file(video_path).map_err(anyhow::Error::from),
            };
            restored.with_context(|| {
                format!("save settings failed ({error}), then restore video failed")
            })?;
            return Err(error).context("save settings");
        }
        Ok(())
    }
}

/// A checked file awaiting the player's confirmation.
#[derive(Clone, Debug, PartialEq)]
pub struct Checked {
    pub file_name: String,
    pub profile: Profile,
}

/// A finished operation; errors are ready to show.
#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "one outcome exists at a time and is consumed at once"
)]
pub enum Outcome {
    /// The new file's name.
    Exported(Result<String, String>),
    /// The chosen file, or `None` when the player cancelled the picker.
    Checked(Result<Option<Checked>, String>),
}

/// Platform windows this feature opens; tests supply their own.
#[derive(Clone)]
pub struct Desktop {
    pub pick: Arc<dyn Fn() -> Result<Option<PickedFile>, String> + Send + Sync>,
    pub open_folder: Arc<dyn Fn(PathBuf) + Send + Sync>,
}

impl Default for Desktop {
    /// Uses the operating system's file picker and file manager.
    fn default() -> Self {
        Self {
            pick: Arc::new(|| picker::pick(&FILTER)),
            open_folder: Arc::new(desktop::open_folder),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Export,
    Import,
}

impl Kind {
    /// The outcome for an operation whose worker could not start or stopped early.
    fn failure(self) -> Outcome {
        match self {
            Self::Export => Outcome::Exported(Err(self.failure_message())),
            Self::Import => Outcome::Checked(Err(self.failure_message())),
        }
    }

    fn failure_message(self) -> String {
        match self {
            Self::Export => "Could not export settings. Try again.",
            Self::Import => "Could not import settings. Try again.",
        }
        .to_owned()
    }
}

/// Runs one export or import at a time. Dropping it never waits for an open picker.
#[derive(Default)]
pub struct Transfer {
    desktop: Desktop,
    pending: Option<(Kind, Receiver<Outcome>)>,
}

impl fmt::Debug for Transfer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Transfer")
            .field("pending", &self.pending)
            .finish_non_exhaustive()
    }
}

impl Transfer {
    /// Uses `desktop` for every window opened later.
    pub fn new(desktop: Desktop) -> Self {
        Self {
            desktop,
            pending: None,
        }
    }

    /// Whether an operation still has a result to collect.
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Exports portable settings using the source window's scale to resolve legacy offsets.
    /// Before a window is known, a legacy offset resolves against the minimum desktop scale.
    pub fn export(
        &mut self,
        directory: PathBuf,
        mut profile: Profile,
        desktop: Option<ui::DesktopGuiScale>,
    ) -> Result<(), String> {
        let open_folder = Arc::clone(&self.desktop.open_folder);
        self.start(Kind::Export, move || {
            let desktop = desktop.unwrap_or_else(|| ui::DesktopGuiScale::for_window([0, 0]));
            profile.video.gui_scale =
                ui::GuiScaleModifier::Percent(desktop.percent(profile.video.gui_scale));
            let written = write_new(&directory, &profile)
                .map_err(|error| format!("Could not export settings: {error}."));
            if written.is_ok() {
                open_folder(directory);
            }
            Outcome::Exported(written)
        })
    }

    /// Asks for a file and checks it without applying anything. Does nothing while busy.
    pub fn import(&mut self) -> Result<(), String> {
        let pick = Arc::clone(&self.desktop.pick);
        self.start(Kind::Import, move || {
            Outcome::Checked(pick().and_then(|picked| picked.as_ref().map(check).transpose()))
        })
    }

    /// The finished operation, clearing busy. A worker that stopped early reports a failure.
    pub fn poll(&mut self) -> Option<Outcome> {
        let (kind, finished) = self.pending.as_ref()?;
        let outcome = match finished.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => kind.failure(),
        };
        self.pending = None;
        Some(outcome)
    }

    /// Runs `work` on its own thread unless another operation is pending.
    fn start(
        &mut self,
        kind: Kind,
        work: impl FnOnce() -> Outcome + Send + 'static,
    ) -> Result<(), String> {
        if self.busy() {
            return Ok(());
        }
        let (finish, finished) = bounded(1);
        std::thread::Builder::new()
            .name("settings-transfer".into())
            .spawn(move || {
                let _ = finish.send(work());
            })
            .map_err(|error| {
                tracing::warn!("could not start the settings transfer worker: {error}");
                kind.failure_message()
            })?;
        self.pending = Some((kind, finished));
        Ok(())
    }
}

/// Fields in the order a reader sees them.
#[derive(Serialize)]
struct Envelope<'a> {
    format: &'static str,
    version: u64,
    settings: Value,
    video: &'a SavedVideoSettings,
}

/// Publishes a complete export under the first free name and returns that name.
fn write_new(directory: &Path, profile: &Profile) -> io::Result<String> {
    let mut bytes = serde_json::to_vec_pretty(&Envelope {
        format: FORMAT,
        version: VERSION,
        settings: profile.settings.encode_transfer()?,
        video: &profile.video,
    })?;
    bytes.push(b'\n');
    fs::create_dir_all(directory)?;
    // Dropping the temporary file on any error removes it.
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    let mut number = 1_u64;
    loop {
        let name = file_name(number);
        match file.persist_noclobber(directory.join(&name)) {
            Ok(_) => return Ok(name),
            Err(failed) if failed.error.kind() == io::ErrorKind::AlreadyExists => {
                file = failed.file;
                number += 1;
            }
            Err(failed) => return Err(failed.error),
        }
    }
}

/// Names the `number`th export in a folder, counting from one.
fn file_name(number: u64) -> String {
    if number == 1 {
        format!("{FILE_STEM}.{FILE_EXTENSION}")
    } else {
        format!("{FILE_STEM}-{number}.{FILE_EXTENSION}")
    }
}

/// Reads a chosen file while its picker copy, if any, is still alive.
fn check(picked: &PickedFile) -> Result<Checked, String> {
    let path = picked.as_ref();
    Ok(Checked {
        file_name: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        profile: decode(&read(path)?)?,
    })
}

/// Reads at most [`MAX_FILE_BYTES`], rejecting anything longer.
fn read(path: &Path) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("Could not read this file: {error}."))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("This file is too large to be a settings file.".to_owned());
    }
    Ok(bytes)
}

/// Checks a whole file, naming the first problem instead of substituting defaults.
fn decode(bytes: &[u8]) -> Result<Profile, String> {
    let bytes = bytes.strip_prefix(BYTE_ORDER_MARK).unwrap_or(bytes);
    let file: Value = serde_json::from_slice(bytes).map_err(|error| {
        format!(
            "This file isn't valid JSON. Check line {}, column {}.",
            error.line(),
            error.column()
        )
    })?;
    if file.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return Err(format!("This isn't a {PRODUCT_NAME} settings file."));
    }
    match file.get("version").and_then(Value::as_u64) {
        Some(VERSION) => {}
        Some(version) if version > VERSION => {
            return Err(format!(
                "This file was made by a newer version of {PRODUCT_NAME}."
            ));
        }
        _ => return Err("This settings file has no valid version.".to_owned()),
    }
    let settings = file
        .get("settings")
        .filter(|settings| !settings.is_null())
        .ok_or("This file has no settings in it.")?;
    Ok(Profile {
        settings: SettingsOptions::decode_transfer(settings).map_err(|error| error.to_string())?,
        video: file
            .get("video")
            .and_then(complete)
            .ok_or("The video settings in this file are missing or damaged.")?,
    })
}

/// Decodes a value only if it supplies every serialized field, with no null standing in for a value.
fn complete<T: Serialize + DeserializeOwned>(value: &Value) -> Option<T> {
    let decoded = T::deserialize(value).ok()?;
    let expected = serde_json::to_value(&decoded).ok()?;
    let present = value.as_object()?;
    expected
        .as_object()?
        .keys()
        .all(|name| present.get(name).is_some_and(|value| !value.is_null()))
        .then_some(decoded)
}

#[cfg(test)]
mod tests;

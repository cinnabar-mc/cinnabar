//! Durable desktop GUI modifier and fullscreen preferences. The saved modifier
//! is independent of the current viewport and any temporary CLI capture scale.

use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub mod writer;

/// Persisted video preference file within the user configuration directory.
pub const FILE_NAME: &str = "video-settings.json";
/// Largest video preference file accepted by the reader.
pub const MAX_FILE_BYTES: u64 = 4096;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Wire", into = "Wire")]
pub struct SavedVideoSettings {
    pub fullscreen: bool,
    pub gui_scale: ui::GuiScaleModifier,
}

#[derive(Serialize, Deserialize)]
struct Wire {
    #[serde(default)]
    fullscreen: bool,
    #[serde(
        default,
        deserialize_with = "ui::GuiScaleModifier::deserialize_saved_key",
        skip_serializing_if = "Option::is_none"
    )]
    gui_scale_percent: Option<u16>,
    #[serde(
        default,
        deserialize_with = "ui::GuiScaleModifier::deserialize_saved_key",
        skip_serializing_if = "Option::is_none"
    )]
    gui_scale_offset: Option<i8>,
}

impl TryFrom<Wire> for SavedVideoSettings {
    type Error = &'static str;

    fn try_from(wire: Wire) -> Result<Self, Self::Error> {
        Ok(Self {
            fullscreen: wire.fullscreen,
            gui_scale: ui::GuiScaleModifier::from_saved(
                wire.gui_scale_percent,
                wire.gui_scale_offset,
            )?
            .unwrap_or_default(),
        })
    }
}

impl From<SavedVideoSettings> for Wire {
    fn from(settings: SavedVideoSettings) -> Self {
        let (gui_scale_percent, gui_scale_offset) = settings.gui_scale.saved();
        Self {
            fullscreen: settings.fullscreen,
            gui_scale_percent,
            gui_scale_offset,
        }
    }
}

/// Reads saved menu and setup geometry without changing the persisted preference.
pub fn load(config_root: &Path) -> Result<SavedVideoSettings> {
    let path = config_root.join(FILE_NAME);
    let file = match fs::File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SavedVideoSettings::default());
        }
        Err(error) => return Err(error).with_context(|| format!("open {}", path.display())),
    };
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("read {}", path.display()))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        bail!("{} exceeds the video settings size limit", path.display());
    }
    serde_json::from_slice(&bytes).with_context(|| format!("decode {}", path.display()))
}

/// Atomically publishes the applied video preferences in the user configuration directory.
pub fn save(config_root: &Path, settings: SavedVideoSettings) -> Result<()> {
    fs::create_dir_all(config_root).with_context(|| format!("create {}", config_root.display()))?;
    let path = config_root.join(FILE_NAME);
    let temp = config_root.join(format!("{FILE_NAME}.tmp-{}", std::process::id()));
    let bytes = serde_json::to_vec_pretty(&settings).context("encode video settings")?;
    let _ = fs::remove_file(&temp);
    let result = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temp)
            .with_context(|| format!("create {}", temp.display()))?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .with_context(|| format!("write {}", temp.display()))?;
        fs::rename(&temp, &path).with_context(|| format!("publish {}", path.display()))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use ui::{GuiScaleModifier, GuiScalePercent};

    #[test]
    fn video_settings_accept_missing_scale_and_preserve_the_saved_format() {
        assert_eq!(
            serde_json::from_str::<SavedVideoSettings>(r#"{"fullscreen":true}"#).unwrap(),
            SavedVideoSettings {
                fullscreen: true,
                ..Default::default()
            },
        );
        for value in 1..=200 {
            let saved = SavedVideoSettings {
                fullscreen: false,
                gui_scale: GuiScaleModifier::Percent(GuiScalePercent::new(value).unwrap()),
            };
            let json = serde_json::to_value(saved).unwrap();
            assert_eq!(
                json,
                json!({"fullscreen": false, "gui_scale_percent": value})
            );
            assert_eq!(
                serde_json::from_value::<SavedVideoSettings>(json).unwrap(),
                saved
            );
        }
        for offset in [0, -1] {
            let json = json!({"fullscreen": false, "gui_scale_offset": offset});
            let saved: SavedVideoSettings = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(saved.gui_scale, GuiScaleModifier::LegacyOffset(offset));
            assert_eq!(serde_json::to_value(saved).unwrap(), json);
        }
        let both = json!({"gui_scale_percent": 135, "gui_scale_offset": -1});
        let saved: SavedVideoSettings = serde_json::from_value(both).unwrap();
        assert_eq!(
            saved.gui_scale,
            GuiScaleModifier::Percent(GuiScalePercent::new(135).unwrap())
        );
        for invalid in [0, 201, 65_536] {
            let json = json!({"gui_scale_percent": invalid, "gui_scale_offset": 0});
            assert!(serde_json::from_value::<SavedVideoSettings>(json).is_err());
        }
    }
}

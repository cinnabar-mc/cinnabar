//! The small `graphics.json` settings file holding the renderer and shader-pack choices.

use std::{fs, io::Read as _, path::Path};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use ui::RenderMode;

const MAX_GRAPHICS_FILE_BYTES: u64 = 4096;

#[derive(Serialize, Deserialize)]
struct GraphicsFile {
    render_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shader_pack: Option<String>,
}

/// The graphics extension choices saved in `graphics.json`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct GraphicsSettings {
    pub(crate) mode: RenderMode,
    /// Selected pack name inside the shader-pack directory.
    pub(crate) shader_pack: Option<String>,
}

impl GraphicsSettings {
    /// The choices currently applied in `video`.
    pub(crate) fn of(video: &ui::VideoSettings) -> Self {
        Self {
            mode: video.render_mode,
            shader_pack: video.shader_pack.clone(),
        }
    }
}

/// Saved choices, or `None` when the file is absent, oversized, or unreadable. A mode this build
/// does not have draws Vanilla and keeps the selected pack; a missing pack selects none.
pub(crate) fn load_graphics_settings(path: &Path) -> Option<GraphicsSettings> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_GRAPHICS_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_GRAPHICS_FILE_BYTES {
        return None;
    }
    let file = serde_json::from_slice::<GraphicsFile>(&bytes).ok()?;
    Some(GraphicsSettings {
        mode: RenderMode::parse(&file.render_mode).unwrap_or_default(),
        shader_pack: file.shader_pack.filter(|name| !name.is_empty()),
    })
}

/// Atomically replace the small graphics extension settings file.
pub(crate) fn save_graphics_settings(path: &Path, graphics: &GraphicsSettings) -> Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        Context::with_context(fs::create_dir_all(parent), || {
            format!("create {}", parent.display())
        })?;
    }
    let bytes = serde_json::to_vec_pretty(&GraphicsFile {
        render_mode: graphics.mode.as_str().to_owned(),
        shader_pack: graphics.shader_pack.clone(),
    })?;
    let temp = path.with_extension("json.tmp");
    Context::with_context(fs::write(&temp, bytes), || {
        format!("write {}", temp.display())
    })?;
    Context::with_context(fs::rename(&temp, path), || {
        format!("replace {}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load_render_mode(path: &Path) -> Option<RenderMode> {
        load_graphics_settings(path).map(|saved| saved.mode)
    }

    fn save_render_mode(path: &Path, mode: RenderMode) -> Result<()> {
        let saved = load_graphics_settings(path).unwrap_or_default();
        save_graphics_settings(path, &GraphicsSettings { mode, ..saved })
    }

    #[test]
    fn saved_render_mode_round_trips_and_rejects_malformed_files() {
        let directory = std::env::temp_dir().join(format!(
            "cinnabar-render-mode-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let path = directory.join("nested/graphics.json");
        assert_eq!(load_render_mode(&path), None);
        save_render_mode(&path, RenderMode::ShaderPack).expect("save");
        assert_eq!(load_render_mode(&path), Some(RenderMode::ShaderPack));
        save_render_mode(&path, RenderMode::Vanilla).expect("save");
        assert_eq!(load_render_mode(&path), Some(RenderMode::Vanilla));
        fs::write(&path, br#"{"render_mode":7}"#).expect("write");
        assert_eq!(load_render_mode(&path), None);
        fs::write(&path, vec![b' '; MAX_GRAPHICS_FILE_BYTES as usize + 1]).expect("write");
        assert_eq!(load_render_mode(&path), None);
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn saved_shader_pack_round_trips_and_older_files_still_load() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("graphics.json");
        fs::write(&path, br#"{"render_mode":"vanilla"}"#).unwrap();
        assert_eq!(
            load_graphics_settings(&path),
            Some(GraphicsSettings::default())
        );
        // Files that saved the removed Enhanced renderer keep their pack.
        fs::write(
            &path,
            br#"{"render_mode":"enhanced","shader_pack":"Dusk.zip"}"#,
        )
        .unwrap();
        assert_eq!(
            load_graphics_settings(&path),
            Some(GraphicsSettings {
                mode: RenderMode::Vanilla,
                shader_pack: Some("Dusk.zip".to_owned()),
            })
        );
        let saved = GraphicsSettings {
            mode: RenderMode::ShaderPack,
            shader_pack: Some("Dusk.zip".to_owned()),
        };
        save_graphics_settings(&path, &saved).unwrap();
        assert_eq!(load_graphics_settings(&path), Some(saved));
        save_render_mode(&path, RenderMode::Vanilla).unwrap();
        assert_eq!(
            load_graphics_settings(&path).and_then(|saved| saved.shader_pack),
            Some("Dusk.zip".to_owned()),
            "switching renderer keeps the selected pack"
        );
    }
}

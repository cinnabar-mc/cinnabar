//! Saved gameplay clips and the offline editor as the menus show them.

use crate::menu::{MenuAction, MenuList, civil_date};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    /// Opens a listed clip in the offline viewer.
    Open(usize),
    /// Asks before deleting a listed clip.
    Delete(usize),
    ConfirmDelete(usize),
    /// Saves the last seconds of the world being played.
    SaveRecent,
    Editor(EditorAction),
}

/// Where the replay camera comes from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Camera {
    Recorded,
    Free,
    Path,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VideoFormat {
    Landscape,
    Portrait,
}

/// Size and rate of an exported replay video.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VideoOutput {
    pub size: [u32; 2],
    pub fps: u32,
}

impl VideoOutput {
    const DEFAULT_FPS: u32 = 30;
    const MAX_FPS: u32 = 60;
    const MIN_SIDE: u32 = 16;
    const MAX_SHORT_SIDE: u32 = 1080;
    const MAX_LONG_SIDE: u32 = 1920;
}

impl From<VideoFormat> for VideoOutput {
    fn from(format: VideoFormat) -> Self {
        Self {
            size: match format {
                VideoFormat::Landscape => [1280, 720],
                VideoFormat::Portrait => [720, 1280],
            },
            fps: Self::DEFAULT_FPS,
        }
    }
}

/// Parses `landscape`, `portrait` or `WIDTHxHEIGHT`, each with an optional `@FPS`. Sides are
/// even, as the encoder needs, and at most 1920 by 1080 either way up.
impl std::str::FromStr for VideoOutput {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, ()> {
        let (shape, fps) = match value.split_once('@') {
            Some((shape, fps)) => (shape, fps.parse().map_err(|_| ())?),
            None => (value, Self::DEFAULT_FPS),
        };
        let size = match shape {
            "landscape" => Self::from(VideoFormat::Landscape).size,
            "portrait" => Self::from(VideoFormat::Portrait).size,
            _ => {
                let (width, height) = shape.split_once('x').ok_or(())?;
                [
                    width.parse().map_err(|_| ())?,
                    height.parse().map_err(|_| ())?,
                ]
            }
        };
        let [short, long] = [size[0].min(size[1]), size[0].max(size[1])];
        let valid = (1..=Self::MAX_FPS).contains(&fps)
            && size.iter().all(|side| side.is_multiple_of(2))
            && (Self::MIN_SIDE..=Self::MAX_SHORT_SIDE).contains(&short)
            && long <= Self::MAX_LONG_SIDE;
        valid.then_some(Self { size, fps }).ok_or(())
    }
}

/// A drawer over the scene; opening one closes the other.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Panel {
    Scene,
    Export,
}

/// A position dragged along a track rather than pressed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Track {
    Timeline,
    TimeOfDay,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditorAction {
    Drag(Track),
    TogglePlay,
    JumpToStart,
    JumpToEnd,
    Slower,
    Faster,
    Camera(Camera),
    /// Adds a camera keyframe at the playhead, or removes the one there.
    ToggleKeyframe,
    Panel(Panel),
    Rain(bool),
    ToggleShader,
    Export(VideoFormat),
    ToggleInterface,
    Close,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClipCard {
    pub title: String,
    pub caption: String,
}

/// The library screen's clips, newest first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Library {
    /// This device can open the offline viewer.
    pub available: bool,
    pub clips: MenuList<ClipCard>,
    pub loading: bool,
    pub message: Option<String>,
}

/// One frame of the offline editor.
#[derive(Clone, Debug, PartialEq)]
pub struct Editor {
    pub at: Duration,
    pub length: Duration,
    pub playing: bool,
    pub speed: f32,
    pub camera: Camera,
    pub keyframes: Vec<Duration>,
    /// Fraction of a day since sunrise.
    pub time_of_day: f32,
    pub raining: bool,
    /// Whether the supplied shader pack is on; `None` without one.
    pub shader: Option<bool>,
    pub can_export: bool,
    pub exporting: bool,
    pub panel: Option<Panel>,
    pub message: Option<String>,
}

impl Editor {
    /// Whether the playhead sits on a camera keyframe.
    pub fn on_keyframe(&self) -> bool {
        self.keyframes.contains(&self.at)
    }

    /// `at` as a fraction of the clip.
    pub fn fraction(&self, at: Duration) -> f32 {
        if self.length.is_zero() {
            return 0.0;
        }
        (at.as_secs_f32() / self.length.as_secs_f32()).clamp(0.0, 1.0)
    }
}

/// `minutes:seconds.tenths`, as the editor labels the playhead.
pub fn clock(at: Duration) -> String {
    let tenths = at.as_millis() / 100;
    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

/// When a clip was saved, as its card names it: its age within a day, then its UTC date.
pub fn saved_label(saved_unix: i64, now_unix: i64) -> String {
    let minutes = now_unix.saturating_sub(saved_unix) / 60;
    let ago = |count: i64, unit: &str| {
        let plural = if count == 1 { "" } else { "s" };
        format!("{count} {unit}{plural} ago")
    };
    match minutes {
        ..1 => "Just now".to_owned(),
        1..60 => ago(minutes, "minute"),
        60..1_440 => ago(minutes / 60, "hour"),
        _ => civil_date(saved_unix),
    }
}

impl From<EditorAction> for MenuAction {
    fn from(action: EditorAction) -> Self {
        Self::Replays(Action::Editor(action))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_labels_minutes_seconds_and_tenths() {
        assert_eq!(clock(Duration::ZERO), "0:00.0");
        assert_eq!(clock(Duration::from_millis(9_999)), "0:09.9");
        assert_eq!(clock(Duration::from_millis(75_250)), "1:15.2");
    }

    #[test]
    fn video_outputs_parse_shapes_sizes_and_rates_within_bounds() {
        for (value, size, fps) in [
            ("landscape", [1280, 720], 30),
            ("portrait", [720, 1280], 30),
            ("portrait@60", [720, 1280], 60),
            ("1080x1920@60", [1080, 1920], 60),
            ("1920x1080", [1920, 1080], 30),
        ] {
            assert_eq!(value.parse(), Ok(VideoOutput { size, fps }), "{value}");
        }
        for value in [
            "",
            "square",
            "1080x1920@0",
            "1080x1920@61",
            "1080x1920@",
            "1081x1920",
            "1920x1920",
            "1080x1922",
            "8x1920",
        ] {
            assert_eq!(value.parse::<VideoOutput>(), Err(()), "{value}");
        }
    }

    #[test]
    fn recent_clips_show_their_age_and_older_ones_their_date() {
        let saved = 951_782_400;
        for (later, label) in [
            (-5, "Just now"),
            (59, "Just now"),
            (60, "1 minute ago"),
            (7_300, "2 hours ago"),
            (86_400, "2/29/2000"),
        ] {
            assert_eq!(saved_label(saved, saved + later), label);
        }
    }
}
